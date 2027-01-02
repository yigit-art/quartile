//! Reads the pages of most Parquet files directly, several times as fast as value by value.
//!
//! Most columns have a list of their different values, and then only places in it. Here every value
//! of the list is converted once, such as a text to its number, and the places become values many at
//! a time. Whatever is unusual gives `None`, and then `pq` reads it slowly, with a clear error if
//! the file is damaged.
use crate::anywhere::Anywhere;
use crate::column::{Codes, Column};
use crate::date;
use crate::parallel;
use crate::pq::Kind;
use crate::text;
use crate::types::{Base, MISSING};
use bytes::Bytes;
use parquet::basic::{Encoding, PageType, Type as Physical};
use parquet::column::page::Page;
use parquet::file::metadata::ColumnChunkMetaData;
use parquet::file::reader::{FileReader, SerializedFileReader};

/// So many places are handled at once. They are in the cache then, and all counts of bits end at a
/// whole byte.
const PIECE: usize = 1024;

/// Numbers in the order of a file, packed or as one that repeats.
enum Run<'a> {
    Same(u32, usize),
    /// So many numbers, and the bytes that hold them.
    Packed(&'a [u8], usize),
}

/// The next number of an unknown length.
fn length(bytes: &mut &[u8]) -> Option<usize> {
    let (mut all, mut shift) = (0u64, 0);
    loop {
        let (first, rest) = bytes.split_first()?;
        *bytes = rest;
        all |= ((first & 127) as u64).checked_shl(shift)?;
        shift += 7;
        if first & 128 == 0 {
            return usize::try_from(all).ok();
        }
        if shift > 35 {
            return None;
        }
    }
}

/// Calls `f` with all runs of `count` numbers of `width` bits.
fn runs(
    mut bytes: &[u8],
    width: usize,
    mut count: usize,
    mut f: impl FnMut(Run) -> Option<()>,
) -> Option<()> {
    while count > 0 {
        let head = length(&mut bytes)?;
        let run = if head & 1 == 1 {
            let long = (head / 2).checked_mul(width)?;
            let n = (head / 2).checked_mul(8)?.min(count);
            // Some writers leave out the bytes at the end that hold nothing.
            let (here, rest) = bytes.split_at(long.min(bytes.len()));
            if here.len() < (n * width).div_ceil(8) {
                return None;
            }
            bytes = rest;
            count -= n;
            (n > 0).then_some(Run::Packed(here, n))?
        } else {
            let (here, rest) = bytes.split_at_checked(width.div_ceil(8))?;
            bytes = rest;
            let value = here.iter().rev().fold(0, |v, b| v << 8 | *b as u32);
            let n = (head / 2).min(count);
            count -= n;
            (n > 0).then_some(Run::Same(value, n))?
        };
        f(run)?;
    }
    Some(())
}

/// Takes `out.len()` numbers of `WIDTH` bits apart.
#[inline(always)]
fn unpack<const WIDTH: usize>(bytes: &[u8], out: &mut [u32]) {
    let mask = ((1u64 << WIDTH) - 1) as u32;
    let one = |i: usize| {
        let bit = i * WIDTH;
        let mut word = [0; 8];
        let rest = &bytes[bit / 8..];
        let n = rest.len().min(8);
        word[..n].copy_from_slice(&rest[..n]);
        (u64::from_le_bytes(word) >> (bit % 8)) as u32 & mask
    };
    // Eight numbers begin and end at a whole byte. As many of them as fit are taken from 8 bytes at
    // once, as long as there are so many.
    let at_once = match WIDTH {
        0..=8 => 8,
        9..=15 => 4,
        _ => 2,
    };
    let fast = bytes.len().saturating_sub(8) / WIDTH * 8;
    let (many, rest) = out.split_at_mut(fast.min(out.len()) / 8 * 8);
    let fast = many.len();
    for (i, out) in many.as_chunks_mut::<8>().0.iter_mut().enumerate() {
        for (j, out) in out.chunks_exact_mut(at_once).enumerate() {
            let bit = j * at_once * WIDTH;
            let at = i * WIDTH + bit / 8;
            // SAFETY: `i` is below `(len - 8) / WIDTH`, so this ends before `len`.
            let word = unsafe { bytes.as_ptr().add(at).cast::<u64>().read_unaligned() };
            let word = u64::from_le(word) >> (bit % 8);
            for (k, out) in out.iter_mut().enumerate() {
                *out = (word >> (k * WIDTH)) as u32 & mask;
            }
        }
    }
    for (i, out) in rest.iter_mut().enumerate() {
        *out = one(fast + i);
    }
}

fn unpack_any(width: usize, bytes: &[u8], out: &mut [u32]) {
    macro_rules! each {
        ($($w:literal)*) => {
            match width {
                $($w => parallel::wide(
                    #[inline(always)]
                    || unpack::<$w>(bytes, out),
                ),)*
                _ => unreachable!(),
            }
        };
    }
    each!(1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24)
}

/// A page with values, taken apart.
struct Data {
    bytes: Bytes,
    /// Where its levels are, if the column can miss values, and where its values begin.
    levels: std::ops::Range<usize>,
    start: usize,
    rows: usize,
    in_list: bool,
}

enum Next {
    List(Bytes, usize),
    Data(Data),
}

fn in_list(e: Encoding) -> bool {
    matches!(e, Encoding::RLE_DICTIONARY | Encoding::PLAIN_DICTIONARY)
}

/// Whether all values of a part are places in a list.
fn only_list(column: &ColumnChunkMetaData) -> bool {
    match (column.page_encoding_stats(), column.page_encoding_stats_mask()) {
        (Some(pages), _) => {
            pages.iter().all(|p| p.page_type == PageType::DICTIONARY_PAGE || in_list(p.encoding))
        }
        (_, Some(mask)) => mask.encodings().all(in_list),
        _ => false,
    }
}

fn open(page: Page, optional: bool) -> Option<Next> {
    let (bytes, levels, rows, encoding) = match page {
        Page::DictionaryPage { buf, num_values, encoding, .. } => {
            let plain = matches!(encoding, Encoding::PLAIN | Encoding::PLAIN_DICTIONARY);
            return plain.then_some(Next::List(buf, num_values as usize));
        }
        Page::DataPage { buf, num_values, encoding, def_level_encoding, .. } => {
            let levels = match (optional, def_level_encoding) {
                (false, _) => 0..0,
                (true, Encoding::RLE) => {
                    4..(u32::from_le_bytes(*buf.first_chunk()?) as usize).checked_add(4)?
                }
                _ => return None,
            };
            (buf, levels, num_values, encoding)
        }
        Page::DataPageV2 {
            buf,
            num_values,
            encoding,
            def_levels_byte_len,
            rep_levels_byte_len: 0,
            ..
        } => (buf, 0..def_levels_byte_len as usize, num_values, encoding),
        _ => return None,
    };
    if levels.end > bytes.len() || !(encoding == Encoding::PLAIN || in_list(encoding)) {
        return None;
    }
    let in_list = in_list(encoding);
    Some(Next::Data(Data { start: levels.end, bytes, levels, rows: rows as usize, in_list }))
}

impl Data {
    /// How many values are there, without those that are missing.
    fn there(&self, optional: bool) -> Option<usize> {
        if !optional {
            return Some(self.rows);
        }
        let mut there = 0;
        runs(&self.bytes[self.levels.clone()], 1, self.rows, |run| {
            there += match run {
                Run::Same(level, n) => level.min(1) as usize * n,
                Run::Packed(bytes, n) => {
                    let (whole, rest) = bytes[..n.div_ceil(8)].split_at(n / 8);
                    let last = rest.first().map_or(0, |b| b & ((1 << (n % 8)) - 1));
                    whole.iter().map(|b| b.count_ones() as usize).sum::<usize>()
                        + last.count_ones() as usize
                }
            };
            Some(())
        })?;
        Some(there)
    }

    /// Adds `there` values to `out`.
    fn values<T: Copy>(&self, list: &[T], there: usize, out: &mut Vec<T>) -> Option<()> {
        let (width, bytes) = self.bytes[self.start..].split_first()?;
        let width = *width as usize;
        if width > 24 {
            return None;
        }
        let mut places = [0; PIECE];
        runs(bytes, width, there, |run| {
            match run {
                Run::Same(place, n) => {
                    out.extend(std::iter::repeat_n(*list.get(place as usize)?, n))
                }
                Run::Packed(..) if width == 0 => return None,
                Run::Packed(bytes, n) => {
                    for (i, start) in (0..n).step_by(PIECE).enumerate() {
                        let places = &mut places[..PIECE.min(n - start)];
                        unpack_any(width, &bytes[i * PIECE / 8 * width..], places);
                        if places.iter().fold(0, |m, p| m.max(*p)) as usize >= list.len() {
                            return None;
                        }
                        // SAFETY: no place is outside the list.
                        out.extend(
                            places.iter().map(|p| unsafe { *list.get_unchecked(*p as usize) }),
                        );
                    }
                }
            }
            Some(())
        })
    }

    /// Moves the last values of `out` apart, so that every row of this page has one.
    fn spread<T: Copy>(&self, there: usize, missing: T, out: &mut Vec<T>) -> Option<()> {
        let first = out.len().checked_sub(there)?;
        let values = out.split_off(first);
        let mut from = 0;
        runs(&self.bytes[self.levels.clone()], 1, self.rows, |run| {
            match run {
                Run::Same(0, n) => out.extend(std::iter::repeat_n(missing, n)),
                Run::Same(_, n) => {
                    out.extend_from_slice(values.get(from..from + n)?);
                    from += n;
                }
                Run::Packed(bytes, n) => out.extend((0..n).map(|i| {
                    let is_there = bytes[i / 8] >> (i % 8) & 1;
                    let v = if is_there == 1 { values[from] } else { missing };
                    from += is_there as usize;
                    v
                })),
            }
            Some(())
        })
    }
}

/// Converts values as they are in a file, or gives `None` if one cannot be used.
fn convert(
    bytes: &[u8],
    count: usize,
    physical: Physical,
    kind: Kind,
    out: &mut Vec<i64>,
) -> Option<()> {
    fn all<const SIZE: usize>(
        bytes: &[u8],
        count: usize,
        out: &mut Vec<i64>,
        one: impl Fn([u8; SIZE]) -> (i64, bool),
    ) -> Option<()> {
        let values = bytes.as_chunks::<SIZE>().0.get(..count)?;
        let mut fine = true;
        out.extend(values.iter().map(|v| {
            let (v, can) = one(*v);
            fine &= can;
            v
        }));
        fine.then_some(())
    }
    let bits = |v: f64| if v.is_nan() { Base::Float.missing() } else { (v + 0.0).to_bits() as i64 };
    let days = |v: i64| (v, (date::FIRST..=date::LAST).contains(&v));
    let time = |v: i64, can: bool| (v, can && date::is_time(v));
    match (physical, kind) {
        (Physical::INT32, Kind::Int) => {
            all(bytes, count, out, |v| (i32::from_le_bytes(v) as i64, true))
        }
        (Physical::INT32, Kind::Unsigned32) => {
            all(bytes, count, out, |v| (u32::from_le_bytes(v) as i64, true))
        }
        (Physical::INT32, Kind::Date) => {
            all(bytes, count, out, |v| days(i32::from_le_bytes(v) as i64))
        }
        (Physical::INT64, Kind::Int) => all(bytes, count, out, |v| {
            let v = i64::from_le_bytes(v);
            (v, v != MISSING)
        }),
        (Physical::INT64, Kind::Time(1_000_000)) => {
            all(bytes, count, out, |v| time(i64::from_le_bytes(v), true))
        }
        (Physical::INT64, Kind::Time(1000)) => all(bytes, count, out, |v| {
            let (v, over) = i64::from_le_bytes(v).overflowing_mul(1000);
            time(v, !over)
        }),
        (Physical::INT64, Kind::Time(_)) => {
            all(bytes, count, out, |v| time(i64::from_le_bytes(v).div_euclid(1000), true))
        }
        (Physical::INT32, Kind::Decimal(scale)) => {
            let by = 10f64.powi(scale);
            all(bytes, count, out, |v| (bits(i32::from_le_bytes(v) as f64 / by), true))
        }
        (Physical::INT64, Kind::Decimal(scale)) => {
            let by = 10f64.powi(scale);
            all(bytes, count, out, |v| (bits(i64::from_le_bytes(v) as f64 / by), true))
        }
        (Physical::FLOAT, Kind::Float) => {
            all(bytes, count, out, |v| (bits(f32::from_le_bytes(v) as f64), true))
        }
        (Physical::DOUBLE, Kind::Float) => {
            all(bytes, count, out, |v| (bits(f64::from_le_bytes(v)), true))
        }
        _ => None,
    }
}

/// Calls `f` with each text of a list.
fn texts<'a>(mut bytes: &'a [u8], count: usize, mut f: impl FnMut(&'a str)) -> Option<()> {
    for _ in 0..count {
        let (size, rest) = bytes.split_first_chunk()?;
        let (text, rest) = rest.split_at_checked(u32::from_le_bytes(*size) as usize)?;
        f(std::str::from_utf8(text).ok()?);
        bytes = rest;
    }
    Some(())
}

/// Whether the values of such a column can be read here.
fn can(column: &ColumnChunkMetaData, kind: Kind) -> bool {
    match (column.column_type(), kind) {
        (Physical::BYTE_ARRAY, Kind::Text) => true,
        (Physical::INT32 | Physical::INT64 | Physical::FLOAT | Physical::DOUBLE, _) => {
            kind != Kind::Unsigned64
        }
        _ => false,
    }
}

/// A column of a row group. Times are in microseconds.
pub struct Part {
    pub values: Column,
    pub missing: usize,
    /// Whether all times are just dates.
    pub only_dates: bool,
}

fn is_date(time: &i64) -> bool {
    *time == MISSING || time.rem_euclid(date::DAY) == 0
}

impl Part {
    pub fn new(values: Column, missing: usize, kind: Kind) -> Part {
        let only_dates = matches!(kind, Kind::Time(_)) && {
            let mut all = true;
            // The first one mostly says it.
            (0..values.len()).step_by(PIECE).all(|start| {
                let range = start..values.len().min(start + PIECE);
                values.values().each(range, |_, values| all &= values.iter().all(is_date));
                all
            })
        };
        Part { values, missing, only_dates }
    }
}

/// The places of all rows, each with the value that the list has there.
fn gather<T: Copy>(
    pages: &[(Data, usize)],
    list: &[T],
    missing: T,
    optional: bool,
    rows: usize,
) -> Option<Vec<T>> {
    let mut out = Vec::with_capacity(rows);
    for (page, there) in pages {
        if *there > 0 {
            page.values(list, *there, &mut out)?;
        }
        if optional && *there < page.rows {
            page.spread(*there, missing, &mut out)?;
        }
    }
    Some(out)
}

/// What the texts of a column that has no list are for.
#[derive(Clone, Copy)]
pub struct Texts {
    /// Whether they can get loose numbers, see `loose.rs`.
    pub loose: bool,
    /// So many threads can look for their numbers.
    pub threads: usize,
}

/// The numbers of the texts that are written out in the pages.
fn plain_texts(pages: &[(Data, usize)], to: Texts) -> Option<Vec<i64>> {
    let plain = || pages.iter().filter(|(page, there)| !page.in_list && *there > 0);
    let mut all = Vec::with_capacity(plain().map(|p| p.1.min(p.0.bytes.len())).sum());
    for (page, there) in plain() {
        texts(&page.bytes[page.start..], *there, |s| all.push(s))?;
    }
    let mut reader = text::Reader::default();
    if !reader.mostly_new(all.iter().copied().take(1 << 13)) {
        return Some(all.iter().map(|s| reader.intern(s)).collect());
    }
    if !to.loose {
        return Some(text::intern_all(&all, to.threads));
    }
    // The pages stay in memory, and the texts where they are in them.
    plain().for_each(|(page, _)| std::mem::forget(page.bytes.clone()));
    // SAFETY: the bytes of a page never move, and now they are never freed.
    let all = unsafe { std::mem::transmute::<Vec<&str>, Vec<&'static str>>(all) };
    Some(text::add_loose(&all).collect())
}

pub fn read(
    reader: &SerializedFileReader<Anywhere>,
    group: usize,
    c: usize,
    kind: Kind,
    base: Base,
    to: Texts,
) -> Option<Part> {
    let group = reader.get_row_group(group).ok()?;
    let column = group.metadata().column(c);
    let (rows, physical) = (group.metadata().num_rows() as usize, column.column_type());
    if !can(column, kind) {
        return None;
    }
    let optional = column.column_descr().max_def_level() > 0;
    let (mut list, mut data, mut all) = (None, Vec::new(), 0);
    let mut pages = group.get_column_page_reader(c).ok()?;
    while let Some(page) = pages.get_next_page().ok()? {
        match open(page, optional)? {
            Next::List(bytes, count) => {
                let mut all = Vec::with_capacity(count.min(bytes.len()));
                match kind {
                    Kind::Text => texts(&bytes, count, |s| all.push(text::intern(s)))?,
                    _ => convert(&bytes, count, physical, kind, &mut all)?,
                }
                list = Some(all);
            }
            Next::Data(page) => {
                let there = page.there(optional)?;
                all += page.rows;
                data.push((page, there));
            }
        }
    }
    if all != rows {
        return None;
    }
    let gone = base.missing();
    let mut missing = rows - data.iter().map(|d| d.1).sum::<usize>();
    let mut unsure = kind == Kind::Float;
    let values = if data.iter().all(|(page, there)| page.in_list || *there == 0) {
        let list = list.unwrap_or_default();
        unsure &= list.contains(&gone);
        // The codes of the list are also those of the column.
        let list = Column::packed(list, base);
        match list.narrow() {
            Some(list) => {
                let codes = match &list.codes {
                    Codes::One(l) => Codes::One(gather(&data, l, u8::MAX, optional, rows)?),
                    Codes::Two(l) => Codes::Two(gather(&data, l, u16::MAX, optional, rows)?),
                    Codes::Four(l) => Codes::Four(gather(&data, l, u32::MAX, optional, rows)?),
                };
                Column::coded(codes, list.how)
            }
            None => gather(&data, &list, gone, optional, rows)?.into(),
        }
    } else {
        let mut ids = match kind {
            Kind::Text => plain_texts(&data, to)?,
            _ => Vec::new(),
        }
        .into_iter();
        let mut out = Vec::with_capacity(rows);
        for (page, there) in &data {
            if *there == 0 {
            } else if page.in_list {
                page.values(list.as_ref()?, *there, &mut out)?;
            } else if kind == Kind::Text {
                out.extend(ids.by_ref().take(*there));
            } else {
                convert(&page.bytes[page.start..], *there, physical, kind, &mut out)?;
            }
            if *there < page.rows {
                page.spread(*there, gone, &mut out)?;
            }
        }
        out.into()
    };
    if unsure {
        missing = values.iter().filter(|v| base.is_missing(**v)).count();
    }
    (values.len() == rows).then(|| Part::new(values, missing, kind))
}

/// How many values of a part are missing, and whether its times are only dates, if that is known
/// without all of its values. `unread` says that the first does not matter, and then it is not
/// right.
pub fn look(
    reader: &SerializedFileReader<Anywhere>,
    group: usize,
    c: usize,
    kind: Kind,
    unread: bool,
) -> Option<(usize, bool)> {
    let group = reader.get_row_group(group).ok()?;
    let column = group.metadata().column(c);
    let (rows, physical) = (group.metadata().num_rows() as usize, column.column_type());
    if !can(column, kind) || kind == Kind::Text && !only_list(column) {
        return None;
    }
    let optional = column.column_descr().max_def_level() > 0;
    let noted = column.statistics().and_then(|s| s.null_count_opt()).map(|n| n as usize);
    let noted = if unread { Some(0) } else { noted.filter(|n| *n <= rows) };
    let only_list = only_list(column);
    let (mut missing, mut seen) = (0, 0);
    let mut only_dates = true;
    let mut list = Vec::new();
    // Whether a time in the list is not just a date. It may not be used.
    let mut unsure = false;
    let mut values = Vec::new();
    let mut pages = group.get_column_page_reader(c).ok()?;
    while let Some(page) = pages.get_next_page().ok()? {
        match open(page, optional)? {
            Next::List(bytes, count) => {
                match kind {
                    Kind::Text => texts(&bytes, count, |_| ())?,
                    _ => convert(&bytes, count, physical, kind, &mut list)?,
                }
                if kind == Kind::Float && list.contains(&Base::Float.missing()) {
                    return None;
                }
                unsure = matches!(kind, Kind::Time(_)) && !list.iter().all(is_date);
            }
            Next::Data(data) => {
                let there = data.there(optional)?;
                missing += data.rows - there;
                seen += data.rows;
                values.clear();
                if !data.in_list && there > 0 {
                    convert(&data.bytes[data.start..], there, physical, kind, &mut values)?;
                    if kind == Kind::Float && values.contains(&Base::Float.missing()) {
                        return None;
                    }
                } else if unsure && only_dates && there > 0 {
                    data.values(&list, there, &mut values)?;
                }
                if matches!(kind, Kind::Time(_)) && only_dates {
                    only_dates = values.iter().all(is_date);
                }
            }
        }
        // The rest does not change what is known.
        if let Some(missing) = noted
            && (only_list && !unsure || !only_dates)
            && (only_list || kind != Kind::Float)
        {
            return Some((missing, only_dates));
        }
    }
    (seen == rows).then_some((missing, only_dates))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_of_any_width_are_taken_apart() {
        for width in 1..=24usize {
            let numbers: Vec<u32> = (0..1000u64)
                .map(|i| (i.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> (64 - width)) as u32)
                .collect();
            let mut bytes = vec![0u8; (numbers.len() * width).div_ceil(8)];
            for (i, number) in numbers.iter().enumerate() {
                for bit in (0..width).filter(|bit| number >> bit & 1 == 1) {
                    bytes[(i * width + bit) / 8] |= 1 << ((i * width + bit) % 8);
                }
            }
            for count in [0, 1, 7, 8, 9, 63, 64, 999, 1000] {
                let mut out = vec![0; count];
                unpack_any(width, &bytes[..(count * width).div_ceil(8)], &mut out);
                assert_eq!(out, numbers[..count], "{width} bits");
                unpack_any(width, &bytes, &mut out);
                assert_eq!(out, numbers[..count], "{width} bits");
            }
        }
    }
}
