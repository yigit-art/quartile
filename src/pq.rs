//! Reading and writing Parquet files.
//!
//! A file consists of row groups. They are read on all cores, and they are
//! the batches of a file that is too large for memory.
use crate::anywhere::Anywhere;
use crate::date;
use crate::files;
use crate::parallel;
use crate::skip::{Seen, Skip};
use crate::table::{Column, Table};
use crate::text;
use crate::types::*;
use bytes::Bytes;
use parquet::basic::{
    Compression, ConvertedType, Encoding, LogicalType, PageType, Repetition, TimeUnit,
    Type as Physical,
};
use parquet::column::page::Page;
use parquet::column::reader::{ColumnReader, ColumnReaderImpl};
use parquet::column::writer::{ColumnCloseResult, ColumnWriter, get_column_writer};
use parquet::data_type::{ByteArray, DataType};
use parquet::errors::ParquetError;
use parquet::file::properties::{WriterProperties, WriterPropertiesPtr};
use parquet::file::reader::{FileReader, SerializedFileReader};
use parquet::file::statistics::Statistics;
use parquet::file::writer::{SerializedFileWriter, SerializedPageWriter, TrackedWrite};
use parquet::schema::types::{ColumnDescPtr, ColumnDescriptor, Type as Node};
use std::collections::HashSet;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

/// How the values of a column are stored.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Bool,
    Int,
    Unsigned32,
    Unsigned64,
    Float,
    /// Whole numbers that are divided by a power of ten.
    Decimal(i32),
    Date,
    /// So many of these are a second.
    Time(i64),
    Text,
}

impl Kind {
    fn of(column: &ColumnDescriptor) -> Result<Kind, String> {
        let name = &column.path().parts()[0];
        let cannot = |what: &str| {
            Err(format!("column `{name}` holds {what}, which Quartile cannot read yet"))
        };
        if column.max_rep_level() > 0 || column.path().parts().len() > 1 {
            return cannot("lists or groups");
        }
        let (old, physical) = (column.converted_type(), column.physical_type());
        Ok(match (column.logical_type_ref(), old, physical) {
            (_, _, Physical::INT96) => Kind::Time(1_000_000),
            (Some(LogicalType::Time(_)), ..)
            | (_, ConvertedType::TIME_MILLIS | ConvertedType::TIME_MICROS, _) => {
                return cannot("times of day");
            }
            (Some(LogicalType::Timestamp(t)), ..) => Kind::Time(match t.unit {
                TimeUnit::MILLIS => 1000,
                TimeUnit::MICROS => 1_000_000,
                TimeUnit::NANOS => 1_000_000_000,
            }),
            (_, ConvertedType::TIMESTAMP_MILLIS, _) => Kind::Time(1000),
            (_, ConvertedType::TIMESTAMP_MICROS, _) => Kind::Time(1_000_000),
            (Some(LogicalType::Decimal(d)), ..) => Kind::Decimal(d.scale),
            (_, ConvertedType::DECIMAL, _) => Kind::Decimal(column.type_scale()),
            (Some(LogicalType::Date), ..) | (_, ConvertedType::DATE, _) => Kind::Date,
            (_, ConvertedType::UINT_64, _) => Kind::Unsigned64,
            (_, ConvertedType::UINT_32, _) => Kind::Unsigned32,
            (Some(LogicalType::Integer(i)), _, Physical::INT64) if !i.is_signed => Kind::Unsigned64,
            (Some(LogicalType::Integer(i)), _, Physical::INT32) if !i.is_signed => Kind::Unsigned32,
            (_, _, Physical::BOOLEAN) => Kind::Bool,
            (_, _, Physical::INT32 | Physical::INT64) => Kind::Int,
            (_, _, Physical::FLOAT | Physical::DOUBLE) => Kind::Float,
            (_, _, Physical::BYTE_ARRAY) => Kind::Text,
            (_, _, Physical::FIXED_LEN_BYTE_ARRAY) => return cannot("raw bytes"),
        })
    }
}

/// A column of a row group. Times are in microseconds, because only the whole
/// column shows whether they are just dates.
struct Part {
    values: Vec<i64>,
    missing: usize,
    only_dates: bool,
}

fn to_dates(times: Vec<i64>) -> Vec<i64> {
    let date = |v: i64| if v == MISSING { v } else { v.div_euclid(date::DAY) };
    times.into_iter().map(date).collect()
}

impl Part {
    fn finish(self, kind: Kind, base: Base) -> Vec<i64> {
        match (kind, base) {
            (Kind::Time(_), Base::Date) => to_dates(self.values),
            _ => self.values,
        }
    }
}

/// The values of a column that are there, and for each row whether it has one.
fn raw<T: DataType>(
    mut reader: ColumnReaderImpl<T>,
    optional: bool,
    rows: usize,
) -> Result<(Vec<T::T>, Vec<i16>), ParquetError> {
    // A damaged file can name any number of rows, so there is a limit to what is trusted.
    let room = rows.min(1 << 24);
    let mut values = Vec::with_capacity(room);
    let mut levels = Vec::with_capacity(if optional { room } else { 0 });
    let mut read = 0;
    while read < rows {
        let (n, ..) =
            reader.read_records(rows - read, optional.then_some(&mut levels), None, &mut values)?;
        if n == 0 {
            return Err(ParquetError::General("a column is shorter than its row group".into()));
        }
        read += n;
    }
    Ok((values, levels))
}

/// Puts missing values between the others.
fn spread<T>(
    (values, levels): (Vec<T>, Vec<i16>),
    base: Base,
    mut convert: impl FnMut(T) -> Result<i64, String>,
) -> Result<Vec<i64>, String> {
    let mut values = values.into_iter();
    if levels.is_empty() {
        return values.map(convert).collect();
    }
    let mut next = |level| match (level, &mut values) {
        (0, _) => Ok(base.missing()),
        (_, values) => convert(values.next().unwrap()),
    };
    levels.into_iter().map(&mut next).collect()
}

/// The same for plain numbers, and much faster, because a compiler can do several at once.
/// `convert` also says whether the number can be used. If one cannot, `spread` finds out which.
fn spread_all<T: Copy>(
    raw: (Vec<T>, Vec<i16>),
    base: Base,
    convert: impl Fn(T) -> (i64, bool),
    slow: impl FnMut(T) -> Result<i64, String>,
) -> Result<Vec<i64>, String> {
    let (values, levels) = &raw;
    let mut fine = true;
    let mut one = |v: T| {
        let (v, can) = convert(v);
        fine &= can;
        v
    };
    let out = if levels.is_empty() || levels.len() == values.len() {
        values.iter().map(|v| one(*v)).collect()
    } else {
        let mut values = values.iter();
        let mut next = |level: &i16| match level {
            0 => base.missing(),
            _ => values.next().map_or(base.missing(), |v| one(*v)),
        };
        levels.iter().map(&mut next).collect()
    };
    if fine { Ok(out) } else { spread(raw, base, slow) }
}

fn read_column(
    reader: &SerializedFileReader<Anywhere>,
    group: usize,
    c: usize,
    kind: Kind,
    threads: usize,
) -> Result<Part, String> {
    let descriptor = reader.metadata().file_metadata().schema_descr().column(c);
    let name = descriptor.name();
    let broken = |e: ParquetError| format!("cannot read column `{name}`: {e}");
    let group = reader.get_row_group(group).map_err(broken)?;
    let rows = group.metadata().num_rows() as usize;
    let optional = descriptor.max_def_level() > 0;
    let whole = |v: i64| match v {
        MISSING => Err(format!("column `{name}` holds the number {v}, which is too low")),
        _ => Ok(v),
    };
    let bits = |v: f64| if v.is_nan() { Base::Float.missing() } else { (v + 0.0).to_bits() as i64 };
    let float = |v: f64| Ok(bits(v));
    let number = |v: i64| match kind {
        Kind::Decimal(scale) => float(v as f64 / 10f64.powi(scale)),
        Kind::Unsigned64 if v < 0 => {
            Err(format!("column `{name}` holds the number {}, which is too large", v as u64))
        }
        Kind::Unsigned32 => Ok(v as u32 as i64),
        Kind::Date if !(date::FIRST..=date::LAST).contains(&v) => {
            Err(format!("column `{name}` holds a date outside the years 1 to 9999"))
        }
        Kind::Time(per_second) => {
            let micros = match per_second {
                1000 => v.checked_mul(1000),
                1_000_000 => Some(v),
                _ => Some(v.div_euclid(1000)),
            };
            micros
                .filter(|v| date::is_time(*v))
                .ok_or_else(|| format!("column `{name}` holds a time outside the years 1 to 9999"))
        }
        _ => whole(v),
    };
    let base = base_of(kind, false);
    let values = match group.get_column_reader(c).map_err(broken)? {
        ColumnReader::BoolColumnReader(r) => {
            spread(raw(r, optional, rows).map_err(broken)?, base, |v| Ok(v as i64))
        }
        ColumnReader::Int32ColumnReader(r) if kind == Kind::Int => {
            let raw = raw(r, optional, rows).map_err(broken)?;
            spread_all(raw, base, |v| (v as i64, true), |v| number(v as i64))
        }
        ColumnReader::Int64ColumnReader(r) if kind == Kind::Int => {
            let raw = raw(r, optional, rows).map_err(broken)?;
            spread_all(raw, base, |v| (v, v != MISSING), number)
        }
        ColumnReader::Int64ColumnReader(r) if kind == Kind::Time(1_000_000) => {
            let raw = raw(r, optional, rows).map_err(broken)?;
            spread_all(raw, base, |v| (v, date::is_time(v)), number)
        }
        ColumnReader::Int32ColumnReader(r) => {
            spread(raw(r, optional, rows).map_err(broken)?, base, |v| number(v as i64))
        }
        ColumnReader::Int64ColumnReader(r) => {
            spread(raw(r, optional, rows).map_err(broken)?, base, number)
        }
        ColumnReader::Int96ColumnReader(r) => {
            spread(raw(r, optional, rows).map_err(broken)?, base, |v| number(v.to_micros()))
        }
        ColumnReader::FloatColumnReader(r) => {
            let raw = raw(r, optional, rows).map_err(broken)?;
            spread_all(raw, base, |v| (bits(v as f64), true), |v| Ok(bits(v as f64)))
        }
        ColumnReader::DoubleColumnReader(r) => {
            let raw = raw(r, optional, rows).map_err(broken)?;
            spread_all(raw, base, |v| (bits(v), true), |v| Ok(bits(v)))
        }
        ColumnReader::ByteArrayColumnReader(r) => {
            let raw = raw(r, optional, rows).map_err(broken)?;
            if let Kind::Decimal(scale) = kind {
                spread(raw, base, |v| float(big(v.data(), scale)))
            } else {
                let (bytes, levels) = raw;
                let texts = bytes
                    .iter()
                    .map(|v| std::str::from_utf8(v.data()))
                    .collect::<Result<Vec<&str>, _>>()
                    .map_err(|_| format!("column `{name}` holds bytes that are not text"))?;
                let mut reader = text::Reader::default();
                let ids = if reader.mostly_new(texts.iter().copied().take(1 << 13)) {
                    text::intern_all(&texts, threads)
                } else {
                    texts.iter().map(|s| reader.intern(s)).collect()
                };
                spread_all((ids, levels), base, |v| (v, true), Ok)
            }
        }
        ColumnReader::FixedLenByteArrayColumnReader(r) => {
            let Kind::Decimal(scale) = kind else { unreachable!() };
            spread(raw(r, optional, rows).map_err(broken)?, base, |v| float(big(v.data(), scale)))
        }
    }?;
    if values.len() != rows {
        return Err(format!(
            "the file is damaged: column `{name}` has {} rows, not {rows}",
            values.len()
        ));
    }
    let missing = values.iter().filter(|v| base.is_missing(**v)).count();
    let only_dates = matches!(kind, Kind::Time(_))
        && values.iter().all(|v| *v == MISSING || v.rem_euclid(date::DAY) == 0);
    Ok(Part { values, missing, only_dates })
}

/// A decimal number stored as big-endian bytes.
fn big(bytes: &[u8], scale: i32) -> f64 {
    let first = bytes.first().map_or(0.0, |b| *b as i8 as f64);
    bytes.iter().skip(1).fold(first, |v, b| v * 256.0 + *b as f64) / 10f64.powi(scale)
}

/// `only_dates` matters for times.
fn base_of(kind: Kind, only_dates: bool) -> Base {
    match kind {
        Kind::Bool => Base::Bool,
        Kind::Int | Kind::Unsigned32 | Kind::Unsigned64 => Base::Int,
        Kind::Float | Kind::Decimal(_) => Base::Float,
        Kind::Date => Base::Date,
        Kind::Time(_) if only_dates => Base::Date,
        Kind::Time(_) => Base::Time,
        Kind::Text => Base::Str,
    }
}

fn reader(path: &Path) -> Result<SerializedFileReader<Anywhere>, String> {
    let file = File::open(path).and_then(Anywhere::new);
    let file = file.map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    files::survive(|| {
        SerializedFileReader::new(file).map_err(|e| format!("this is not a Parquet file: {e}"))
    })
}

/// Reads these columns of these row groups, and then does `then` with each; the result is in the
/// same order.
fn read_parts<T: Send>(
    file: &Outline,
    jobs: &[(usize, usize)],
    then: impl Fn(Part, usize) -> T + Sync,
) -> Result<Vec<T>, String> {
    if jobs.is_empty() {
        return Ok(Vec::new());
    }
    // With few jobs, a column of text can use the other cores. Neighboring jobs go to different
    // threads.
    let few = if jobs.len() < parallel::cores() * 4 { parallel::cores() } else { 1 };
    let threads = parallel::cores().min(jobs.len());
    let done = parallel::each((0..threads).collect(), |t: usize| -> Result<Vec<T>, String> {
        jobs.iter()
            .skip(t)
            .step_by(threads)
            .map(|(g, c)| {
                let part = || read_column(&file.reader, *g, *c, file.kinds[*c], few);
                Ok(then(files::survive(part)?, *c))
            })
            .collect()
    });
    let mut done: Vec<_> =
        done.into_iter().map(|p| Ok(p?.into_iter())).collect::<Result<_, String>>()?;
    Ok((0..jobs.len()).map(|i| done[i % threads].next().unwrap()).collect())
}

/// What the end of a file says about it.
struct Outline {
    reader: SerializedFileReader<Anywhere>,
    names: Vec<String>,
    kinds: Vec<Kind>,
    groups: usize,
    rows: usize,
}

fn outline(path: &Path) -> Result<Outline, String> {
    let reader = reader(path)?;
    let metadata = reader.metadata();
    let columns = metadata.file_metadata().schema_descr().columns();
    let kinds = columns.iter().map(|c| Kind::of(c)).collect::<Result<_, _>>()?;
    let names: Vec<String> = columns.iter().map(|c| c.name().to_string()).collect();
    if names.is_empty() {
        return Err("the file has no columns".into());
    }
    if let Some((_, n)) = names.iter().enumerate().find(|(i, n)| names[..*i].contains(n)) {
        return Err(format!("the file has two columns named `{n}`"));
    }
    // The counts are written twice, and everything after this trusts them.
    let groups = metadata.row_groups().iter().map(|g| g.num_rows());
    let rows = groups.clone().fold(0i64, |all, n| all.saturating_add(n));
    if groups.into_iter().any(|n| n < 0) || rows != metadata.file_metadata().num_rows() {
        return Err("the file is damaged: it does not say clearly how many rows it has".into());
    }
    let rows = rows as usize;
    let groups = metadata.num_row_groups();
    Ok(Outline { reader, names, kinds, groups, rows })
}

/// How many values a file has.
pub fn cells(path: &Path) -> Option<u64> {
    let file = outline(path).ok()?;
    Some((file.rows as u64).saturating_mul(file.names.len() as u64))
}

pub fn read(path: &Path) -> Result<Table, String> {
    let file = outline(path)?;
    let width = file.names.len();
    let jobs: Vec<_> = (0..width).flat_map(|c| (0..file.groups).map(move |g| (g, c))).collect();
    // Each part is packed while it is still in the cache.
    let pack = |part: Part, c: usize| {
        let (missing, only_dates) = (part.missing, part.only_dates);
        (Column::packed(part.values, base_of(file.kinds[c], false)), missing, only_dates)
    };
    let mut parts = read_parts(&file, &jobs, pack)?.into_iter();
    let (mut schema, mut columns) = (Vec::new(), Vec::new());
    for (name, kind) in file.names.into_iter().zip(file.kinds) {
        let parts: Vec<_> = parts.by_ref().take(file.groups).collect();
        let base = base_of(kind, parts.iter().all(|p| p.2));
        let missing = parts.iter().map(|p| p.1).sum();
        let ty = Ty::new(base, missing > 0);
        schema.push(Field { name, ty, seen: Some((missing, file.rows)), origin: None, made: 0 });
        let parts = parts.into_iter().map(|p| p.0).collect();
        let column = Column::join(parts, base_of(kind, false));
        columns.push(match (kind, base) {
            (Kind::Time(_), Base::Date) => Column::packed(to_dates(column.into_vec()), base),
            _ => column,
        });
    }
    Ok(Table { schema: Arc::new(schema), columns, rows: file.rows, large: None })
}

/// The schema of a large file. What the file says about its columns is enough for most of them; only
/// numbers that can be NaN have to be read, and only if they are among `words`.
pub fn scan(path: &Path, words: Option<&HashSet<String>>) -> Result<(Schema, usize), String> {
    let file = outline(path)?;
    let width = file.names.len();
    let mut seen = vec![(0, true); width];
    let mut jobs = Vec::new();
    let mut unread = vec![false; width];
    for (g, group) in file.reader.metadata().row_groups().iter().enumerate() {
        let rows = group.num_rows() as usize;
        for (c, seen) in seen.iter_mut().enumerate() {
            let column = group.column(c);
            // A column of type "null" never has a value.
            let nothing = column.column_descr().logical_type_ref() == Some(&LogicalType::Unknown);
            let noted = match nothing || rows == 0 {
                true => Some((rows, true)),
                false => noted(column.statistics(), file.kinds[c], rows),
            };
            match noted {
                Some((missing, only_dates)) if missing <= rows => {
                    *seen = (seen.0 + missing, seen.1 && only_dates);
                }
                _ if !matches!(file.kinds[c], Kind::Time(_))
                    && words.is_some_and(|w| !w.contains(&file.names[c])) =>
                {
                    unread[c] = true;
                }
                _ => jobs.push((g, c)),
            }
        }
    }
    let next = AtomicUsize::new(0);
    let threads = parallel::cores().min(jobs.len());
    let done = parallel::each((0..threads).collect(), |_: usize| -> Result<_, String> {
        let mut seen = vec![(0, true); width];
        while let Some((g, c)) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) {
            if file.kinds[*c] == Kind::Float
                && let Some(missing) = files::survive(|| Ok(all_numbers(&file.reader, *g, *c)))?
            {
                seen[*c].0 += missing;
                continue;
            }
            let part = files::survive(|| read_column(&file.reader, *g, *c, file.kinds[*c], 1))?;
            seen[*c] = (seen[*c].0 + part.missing, seen[*c].1 && part.only_dates);
        }
        Ok(seen)
    });
    for part in done {
        for (all, part) in seen.iter_mut().zip(part?) {
            *all = (all.0 + part.0, all.1 && part.1);
        }
    }
    let field = |(c, (missing, only_dates)): (usize, (usize, bool))| Field {
        name: file.names[c].clone(),
        ty: Ty::new(base_of(file.kinds[c], only_dates), unread[c] || missing > 0),
        seen: (!unread[c]).then_some((missing, file.rows)),
        origin: None,
        made: 0,
    };
    Ok((seen.into_iter().enumerate().map(field).collect(), file.rows))
}

/// How many values of a part with decimal numbers are missing, if it is surely free of NaN. The
/// file does not say that, but seeing it takes much less work than reading the values.
fn all_numbers(reader: &SerializedFileReader<Anywhere>, group: usize, c: usize) -> Option<usize> {
    let group = reader.get_row_group(group).ok()?;
    let column = group.metadata().column(c);
    let missing = column.statistics()?.null_count_opt()? as usize;
    let (size, optional) = match column.column_type() {
        Physical::DOUBLE => (8, column.column_descr().max_def_level() > 0),
        Physical::FLOAT => (4, column.column_descr().max_def_level() > 0),
        _ => return None,
    };
    let fine = |bytes: &[u8]| match size {
        8 => {
            let (values, rest) = bytes.as_chunks::<8>();
            rest.is_empty()
                && !values.iter().fold(false, |n, v| n | f64::from_le_bytes(*v).is_nan())
        }
        _ => {
            let (values, rest) = bytes.as_chunks::<4>();
            rest.is_empty()
                && !values.iter().fold(false, |n, v| n | f32::from_le_bytes(*v).is_nan())
        }
    };
    let in_list = |e: Encoding| matches!(e, Encoding::RLE_DICTIONARY | Encoding::PLAIN_DICTIONARY);
    // Most files have a list of the different values of a part, and then only places in it.
    let only_list = match (column.page_encoding_stats(), column.page_encoding_stats_mask()) {
        (Some(pages), _) => {
            pages.iter().all(|p| p.page_type == PageType::DICTIONARY_PAGE || in_list(p.encoding))
        }
        (_, Some(mask)) => mask.encodings().all(in_list),
        _ => false,
    };
    let mut pages = group.get_column_page_reader(c).ok()?;
    let mut list = false;
    while let Some(page) = pages.get_next_page().ok()? {
        let (buf, encoding, levels) = match page {
            Page::DictionaryPage { buf, .. } => {
                if !fine(&buf) {
                    return None;
                }
                if only_list {
                    return Some(missing);
                }
                list = true;
                continue;
            }
            Page::DataPage { buf, encoding, def_level_encoding, .. } => {
                let levels = match (optional, def_level_encoding) {
                    (false, _) => 0,
                    (true, Encoding::RLE) => {
                        4 + u32::from_le_bytes(*buf.first_chunk::<4>()?) as usize
                    }
                    _ => return None,
                };
                (buf, encoding, levels)
            }
            Page::DataPageV2 {
                buf, encoding, def_levels_byte_len, rep_levels_byte_len, ..
            } => (buf, encoding, def_levels_byte_len as usize + rep_levels_byte_len as usize),
        };
        match encoding {
            Encoding::PLAIN if fine(buf.get(levels..)?) => {}
            e if in_list(e) && list => {}
            _ => return None,
        }
    }
    Some(missing)
}

/// How many values of a part are missing and whether its times are only dates, if the file says so.
fn noted(statistics: Option<&Statistics>, kind: Kind, rows: usize) -> Option<(usize, bool)> {
    let statistics = statistics?;
    let missing = statistics.null_count_opt()? as usize;
    match (kind, statistics) {
        // A NaN is not counted there.
        (Kind::Float, _) => (missing == rows).then_some((missing, true)),
        (Kind::Time(per_second), Statistics::Int64(s)) => {
            let day = per_second * 86_400;
            let inside = [s.min_opt(), s.max_opt()].into_iter().flatten().any(|v| v % day != 0);
            // If the first and the last one are at midnight, those between may not be.
            inside.then_some((missing, false))
        }
        (Kind::Time(_), _) => None,
        _ => Some((missing, true)),
    }
}

/// What is known about the values of a part, as they are in a table with a column of type `base`.
/// Only the order that a file has to use for its type counts, not what old writers made of it.
fn between(statistics: Option<&Statistics>, kind: Kind, base: Base, rows: usize) -> Seen {
    let Some(statistics) = statistics else { return Seen::Unknown };
    if statistics.null_count_opt() == Some(rows as u64) {
        return Seen::Nothing;
    }
    let float = |v: f64| (!v.is_nan()).then_some(v.to_bits() as i64);
    let whole = |v: i64| match kind {
        Kind::Int | Kind::Date => Some(v),
        Kind::Decimal(scale) => float(v as f64 / 10f64.powi(scale)),
        Kind::Time(per_second) => {
            let micros = match per_second {
                1000 => v.checked_mul(1000)?,
                1_000_000 => v,
                _ => v.div_euclid(1000),
            };
            Some(if base == Base::Date { micros.div_euclid(date::DAY) } else { micros })
        }
        _ => None,
    };
    let text = |v: &ByteArray| match kind {
        Kind::Text if !statistics.is_min_max_deprecated() => {
            std::str::from_utf8(v.data()).ok().map(text::intern)
        }
        _ => None,
    };
    let (low, high) = match statistics {
        Statistics::Int32(s) => {
            (s.min_opt().and_then(|v| whole(*v as i64)), s.max_opt().and_then(|v| whole(*v as i64)))
        }
        Statistics::Int64(s) => {
            (s.min_opt().and_then(|v| whole(*v)), s.max_opt().and_then(|v| whole(*v)))
        }
        Statistics::Float(s) => {
            (s.min_opt().and_then(|v| float(*v as f64)), s.max_opt().and_then(|v| float(*v as f64)))
        }
        Statistics::Double(s) => {
            (s.min_opt().and_then(|v| float(*v)), s.max_opt().and_then(|v| float(*v)))
        }
        Statistics::ByteArray(s) => (s.min_opt().and_then(text), s.max_opt().and_then(text)),
        _ => (None, None),
    };
    match (low, high) {
        (Some(low), Some(high)) => Seen::Between(low, high),
        _ => Seen::Unknown,
    }
}

/// Calls `f` with the columns and rows of every row group until it returns
/// false. Columns that are not needed are left empty.
pub fn each_group(
    path: &Path,
    schema: &Schema,
    needed: &[bool],
    skip: Skip,
    mut f: impl FnMut(Vec<Column>, usize) -> bool,
) -> Result<(), String> {
    let file = outline(path)?;
    let fits = |c: &usize| *c < file.names.len() && schema[*c].name == file.names[*c];
    if file.names.len() != schema.len() || !(0..schema.len()).all(|c| fits(&c)) {
        return Err(format!("{} changed while the script was running", path.display()));
    }
    let wanted: Vec<usize> = (0..schema.len()).filter(|c| needed[*c]).collect();
    let metadata = file.reader.metadata();
    let rows = |g: usize| metadata.row_group(g).num_rows() as usize;
    let mut groups = (0..file.groups).filter(|g| {
        let seen = |c: usize| {
            let statistics = metadata.row_group(*g).column(c).statistics();
            between(statistics, file.kinds[c], schema[c].ty.base, rows(*g))
        };
        !skip(rows(*g), &seen)
    });
    // With few columns, several groups are read at once, so that no core has to wait. The first
    // ones may be enough, so it starts with one.
    let most = parallel::cores().div_ceil(wanted.len().max(1));
    let mut at_once = 1;
    loop {
        let now: Vec<usize> = groups.by_ref().take(at_once).collect();
        if now.is_empty() {
            return Ok(());
        }
        at_once = (at_once * 2).min(most);
        let jobs: Vec<_> = now.iter().flat_map(|g| wanted.iter().map(move |c| (*g, *c))).collect();
        let mut parts = read_parts(&file, &jobs, |part, _| part)?.into_iter();
        for g in now {
            let mut columns: Vec<Column> = vec![Default::default(); schema.len()];
            for (c, part) in wanted.iter().zip(parts.by_ref()) {
                let ty = schema[*c].ty;
                let dates = ty.base == Base::Date && matches!(file.kinds[*c], Kind::Time(_));
                if part.missing > 0 && !ty.maybe || dates && !part.only_dates {
                    return Err(format!(
                        "{}: the values of column `{}` are not what the file says about them",
                        path.display(),
                        schema[*c].name
                    ));
                }
                columns[*c] = part.finish(file.kinds[*c], schema[*c].ty.base).into();
            }
            if !f(columns, rows(g)) {
                return Ok(());
            }
        }
    }
}

/// Rows in each row group of a file that is written.
const GROUP: usize = 1 << 20;

pub struct Writer {
    file: SerializedFileWriter<File>,
}

impl Writer {
    pub fn new(path: &Path, schema: &Schema) -> Result<Writer, String> {
        let column = |f: &Field| {
            let (physical, logical) = match f.ty.base {
                Base::Int => (Physical::INT64, None),
                Base::Float => (Physical::DOUBLE, None),
                Base::Bool => (Physical::BOOLEAN, None),
                Base::Str => (Physical::BYTE_ARRAY, Some(LogicalType::String)),
                Base::Date => (Physical::INT32, Some(LogicalType::Date)),
                // There is no time zone.
                Base::Time => {
                    (Physical::INT64, Some(LogicalType::timestamp(false, TimeUnit::MICROS)))
                }
            };
            let repetition = match can_miss(f.ty) {
                true => Repetition::OPTIONAL,
                false => Repetition::REQUIRED,
            };
            let node = Node::primitive_type_builder(&f.name, physical)
                .with_logical_type(logical)
                .with_repetition(repetition);
            node.build().map(Arc::new)
        };
        let make = || {
            let fields = schema.iter().map(column).collect::<Result<_, _>>()?;
            let root = Node::group_type_builder("schema").with_fields(fields).build()?;
            let properties = WriterProperties::builder()
                .set_compression(Compression::SNAPPY)
                .set_created_by(concat!("quartile version ", env!("CARGO_PKG_VERSION")).into())
                .build();
            SerializedFileWriter::new(File::create(path)?, Arc::new(root), Arc::new(properties))
        };
        Ok(Writer { file: make().map_err(|e: ParquetError| e.to_string())? })
    }

    pub fn add(&mut self, table: &Table) -> Result<(), String> {
        self.groups(table).map_err(|e| e.to_string())
    }

    /// Every column of every row group is packed for itself on any core, and then they are put into
    /// the file in order.
    fn groups(&mut self, table: &Table) -> Result<(), ParquetError> {
        let starts: Vec<usize> = (0..table.rows).step_by(GROUP).collect();
        let (width, cores) = (table.columns.len(), parallel::cores());
        let columns = self.file.schema_descr().columns().to_vec();
        let properties = self.file.properties().clone();
        // So many groups are in memory at once.
        for starts in starts.chunks((cores * 2).div_ceil(width)) {
            let done: Vec<OnceLock<Result<Packed, ParquetError>>> =
                (0..starts.len() * width).map(|_| OnceLock::new()).collect();
            parallel::queue(done.len(), cores.min(table.rows / 10_000 + 1), |job| {
                let (start, c) = (starts[job / width], job % width);
                let rows = start..table.rows.min(start + GROUP);
                let (ty, values) = (table.schema[c].ty, &table.columns[c][rows]);
                let _ = done[job].set(pack(ty, values, columns[c].clone(), properties.clone()));
            });
            let mut done = done.into_iter().map(|d| d.into_inner().unwrap());
            for _ in starts {
                let mut group = self.file.next_row_group()?;
                for packed in done.by_ref().take(width) {
                    let (bytes, close) = packed?;
                    group.append_column(&bytes, close)?;
                }
                group.close()?;
            }
        }
        Ok(())
    }

    pub fn finish(self) -> Result<(), String> {
        self.file.close().map(|_| ()).map_err(|e| e.to_string())
    }
}

/// A column of a row group as it is in the file, and what the file says about it.
type Packed = (Bytes, ColumnCloseResult);

fn pack(
    ty: Ty,
    values: &[i64],
    column: ColumnDescPtr,
    properties: WriterPropertiesPtr,
) -> Result<Packed, ParquetError> {
    let base = ty.base;
    let mut out = TrackedWrite::new(Vec::new());
    let pages = Box::new(SerializedPageWriter::new(&mut out));
    let mut writer = get_column_writer(column, properties, pages);
    // In pieces, so that the values are still in the cache when they are packed.
    for values in values.chunks(1 << 14) {
        let levels: Option<Vec<i16>> =
            can_miss(ty).then(|| values.iter().map(|v| !base.is_missing(*v) as i16).collect());
        let levels = levels.as_deref();
        let there = values.iter().copied().filter(|v| !base.is_missing(*v));
        match &mut writer {
            ColumnWriter::Int64ColumnWriter(w) => {
                let v: Vec<i64> = there.collect();
                w.write_batch(&v, levels, None)?
            }
            ColumnWriter::DoubleColumnWriter(w) => {
                let v: Vec<f64> = there.map(|v| f64::from_bits(v as u64)).collect();
                w.write_batch(&v, levels, None)?
            }
            ColumnWriter::BoolColumnWriter(w) => {
                let v: Vec<bool> = there.map(|v| v != 0).collect();
                w.write_batch(&v, levels, None)?
            }
            ColumnWriter::Int32ColumnWriter(w) => {
                let v: Vec<i32> = there.map(|v| v as i32).collect();
                w.write_batch(&v, levels, None)?
            }
            ColumnWriter::ByteArrayColumnWriter(w) => {
                // Texts stay where they are for as long as the program runs.
                let bytes = |v| Bytes::from_static(text::get(v).as_bytes()).into();
                let v: Vec<ByteArray> = there.map(bytes).collect();
                w.write_batch(&v, levels, None)?
            }
            _ => unreachable!("the schema has no other types"),
        };
    }
    let close = writer.close()?;
    Ok((out.into_inner()?.into(), close))
}

pub fn write(table: &Table, path: &Path) -> Result<(), String> {
    // A script can save to the file that it reads.
    let unfinished = unfinished(path);
    let mut out = Writer::new(&unfinished, &table.schema)?;
    out.add(table)?;
    out.finish()?;
    std::fs::rename(&unfinished, path).map_err(|e| e.to_string())
}

/// A calculation without an answer gives a missing number, whatever the type says.
fn can_miss(ty: Ty) -> bool {
    ty.maybe || ty.base == Base::Float
}

pub fn unfinished(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".unfinished");
    name.into()
}
