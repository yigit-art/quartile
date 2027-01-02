//! Reading and writing CSV and TSV files.
//!
//! A file is split between cores. Each column is read as the type its values
//! have had so far. When a later value shows that to be wrong, the column is
//! read again as the type that fits every value.
use crate::ast;
use crate::column::PIECE;
use crate::date;
use crate::encoding;
use crate::forms::Form;
use crate::host;
use crate::kept;
use crate::parallel;
use crate::table::{Column, Table};
use crate::text::{self, Reader};
use crate::typed::Wanted;
use crate::types::*;
use encoding_rs::Encoding;
use memchr::{memchr, memchr2};
use std::borrow::Cow;
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};

const MISSING_WORDS: &[&str] = &["", "NA", "N/A", "NaN", "nan", "null", "NULL"];

pub fn separator(path: &Path) -> u8 {
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("tsv")) { b'\t' } else { b',' }
}

/// Many European programs put `;` between the cells. That is so if the header has one, and no comma,
/// outside of quotes. `sep` is what the name of the file says.
pub fn separator_in(text: &[u8], sep: u8) -> u8 {
    let (mut before, mut quoted, mut found) = (b';', false, sep);
    for &b in text.strip_prefix(b"\xef\xbb\xbf").unwrap_or(text) {
        match b {
            // A space stands for a quote that closed a cell; another one right after it goes on.
            b'"' if quoted => {
                (quoted, before) = (false, b' ');
                continue;
            }
            b'"' => quoted = matches!(before, b';' | b' '),
            _ if quoted => {}
            b'\n' => break,
            b',' => return sep,
            b';' if sep == b',' => found = b';',
            _ => {}
        }
        before = if b == b' ' { 0 } else { b };
    }
    found
}

/// Splits CSV text into cells.
struct Cells<'a> {
    src: &'a str,
    pos: usize,
    sep: u8,
}

struct Cell<'a> {
    text: Cow<'a, str>,
    /// Whether this is the last cell of its row.
    last: bool,
}

impl<'a> Cells<'a> {
    /// The next cell, or `None` at the end. `Err` is an unclosed quote.
    #[inline]
    fn next(&mut self) -> Result<Option<Cell<'a>>, ()> {
        let b = self.src.as_bytes();
        if self.pos >= b.len() {
            return Ok(None);
        }
        if b[self.pos] == b'"' {
            return self.quoted().map(Some);
        }
        let start = self.pos;
        let mut i = start;
        while i < b.len() && b[i] != self.sep && b[i] != b'\n' {
            i += 1;
        }
        let last = i >= b.len() || b[i] == b'\n';
        // "a," at the very end still has an empty last cell.
        self.pos = i + 1;
        let mut end = i;
        if last && end > start && b[end - 1] == b'\r' {
            end -= 1;
        }
        Ok(Some(Cell { text: Cow::Borrowed(&self.src[start..end]), last }))
    }

    fn quoted(&mut self) -> Result<Cell<'a>, ()> {
        let b = self.src.as_bytes();
        let mut text = Cow::Borrowed("");
        let mut i = self.pos + 1;
        loop {
            let len = memchr(b'"', &b[i..]).ok_or(())?;
            text += &self.src[i..i + len];
            i += len + 1;
            if b.get(i) != Some(&b'"') {
                break;
            }
            text += "\"";
            i += 1;
        }
        let rest = i;
        while i < b.len() && b[i] != self.sep && b[i] != b'\n' {
            i += 1;
        }
        text += self.src[rest..i].trim_end_matches('\r');
        self.pos = i + 1;
        Ok(Cell { text, last: i >= b.len() || b[i] == b'\n' })
    }
}

pub fn is_missing(text: &str) -> bool {
    text.len() <= 4 && MISSING_WORDS.contains(&text)
}

/// Codes such as 007 are text: reading them as numbers would lose the zeros.
pub fn is_code(s: &str) -> bool {
    let digits = s.strip_prefix(['-', '+']).unwrap_or(s).as_bytes();
    digits.len() > 1 && digits[0] == b'0' && digits[1].is_ascii_digit()
}

pub fn to_int(s: &str) -> Option<i64> {
    if is_code(s) { None } else { s.parse().ok().filter(|v| *v != MISSING) }
}

pub fn to_float(s: &str) -> Option<f64> {
    // That is how a result that is too large for a float gets written.
    match s {
        "inf" => return Some(f64::INFINITY),
        "-inf" => return Some(f64::NEG_INFINITY),
        _ => {}
    }
    let first = s.bytes().find(|b| !matches!(b, b'-' | b'+'))?;
    if !(first.is_ascii_digit() || first == b'.') || is_code(s) {
        return None;
    }
    // Overflowing to infinity would lose the value too.
    short_float(s).or_else(|| s.parse().ok()).filter(|v: &f64| v.is_finite())
}

/// Reads plain decimals of at most 15 digits. Both sides of the division are
/// then exact, so its result is the correctly rounded value.
fn short_float(s: &str) -> Option<f64> {
    let (negative, digits) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s),
    };
    if digits.len() < 2 || digits.len() > 16 {
        return None;
    }
    let (mut value, mut decimals) = (0u64, None);
    for b in digits.bytes() {
        match b {
            b'0'..=b'9' => {
                value = value * 10 + (b - b'0') as u64;
                decimals = decimals.map(|d: usize| d + 1);
            }
            b'.' if decimals.is_none() => decimals = Some(0),
            _ => return None,
        }
    }
    const TENS: [f64; 16] =
        [1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15];
    let v = value as f64 / TENS[decimals.filter(|d| *d < digits.len() - 1)?];
    Some(if negative { -v } else { v })
}

/// Some rows of one column, read as `base`.
struct Part {
    /// `None` until a value that is not missing is seen.
    base: Option<Base>,
    values: Vec<i64>,
    missing: usize,
    /// Whether earlier values were read as another type.
    stale: bool,
    texts: Texts,
}

/// A part that is read.
struct Done {
    rows: usize,
    base: Option<Base>,
    missing: usize,
    is_loose: bool,
    /// `None` if they have to be read again.
    values: Option<Column>,
}

/// What is known about the texts of a part.
enum Texts {
    /// So many were read, and so many of them were new.
    Few(usize, usize),
    /// Most are different, so they get loose numbers, see `loose.rs`: for now `LOOSE` and their
    /// place in this list.
    Loose(Vec<&'static str>),
}

/// So many texts show whether most are different.
const LOOKS: usize = 1 << 13;

impl Part {
    fn see(&mut self, cell: &Cell, form: Option<&Form>, ids: &mut Reader) {
        if is_missing(&cell.text) {
            self.missing += 1;
            self.values.push(self.base.unwrap_or(Base::Str).missing());
            return;
        }
        if self.base == Some(Base::Str) {
            self.see_text(cell, ids);
            return;
        }
        if let Some(v) = self.base.and_then(|b| convert(b, form, cell, ids)) {
            self.values.push(v);
            return;
        }
        let (base, v) = wider(self.base, form)
            .iter()
            .find_map(|b| Some((*b, convert(*b, None, cell, ids)?)))
            .unwrap();
        self.stale = self.base.is_some();
        if self.base.is_none() {
            // Only missing values so far; they may be stored in another way.
            self.values.fill(base.missing());
        }
        self.base = Some(base);
        self.values.push(v);
    }

    fn see_text(&mut self, cell: &Cell, ids: &mut Reader) {
        let v = match (&mut self.texts, &cell.text) {
            (Texts::Loose(all), Cow::Borrowed(s)) => {
                // SAFETY: `parse` is only told to do this for bytes that stay where they are.
                all.push(unsafe { std::mem::transmute::<&str, &'static str>(s) });
                text::LOOSE + all.len() as i64 - 1
            }
            (Texts::Loose(_), Cow::Owned(s)) => ids.intern(s),
            (Texts::Few(all, new), s) => {
                let (v, is_new) = ids.intern_new(s);
                (*all, *new) = (*all + 1, *new + is_new as usize);
                if *all == LOOKS && *new * 2 > LOOKS {
                    // Those before get one too, so that all numbers are near each other.
                    let mut all = Vec::new();
                    for v in self.values.iter_mut().filter(|v| !Base::Str.is_missing(**v)) {
                        all.push(text::get(*v));
                        *v = text::LOOSE + all.len() as i64 - 1;
                    }
                    self.texts = Texts::Loose(all);
                }
                v
            }
        };
        self.values.push(v);
    }

    fn done(mut self) -> Done {
        #[cfg(not(target_arch = "wasm32"))]
        if let (Texts::Loose(all), false) = (&self.texts, self.stale) {
            let first = text::add_loose(all).start;
            let loose = self.values.iter_mut().filter(|v| **v >= text::LOOSE);
            loose.for_each(|v| *v += first - text::LOOSE);
        }
        Done {
            rows: self.values.len(),
            base: self.base,
            missing: self.missing,
            is_loose: matches!(self.texts, Texts::Loose(_)) && !self.stale,
            values: match self.base {
                Some(base) if !self.stale => Some(Column::packed(self.values, base)),
                _ => None,
            },
        }
    }
}

/// The types to try for a value that does not fit the type so far.
fn wider(base: Option<Base>, form: Option<&Form>) -> &'static [Base] {
    match base {
        // Other ways to read a value would be a guess.
        _ if form.is_some() => &[Base::Str],
        None => &[Base::Int, Base::Float, Base::Date, Base::Time, Base::Bool, Base::Str],
        Some(Base::Int) => &[Base::Float, Base::Str],
        Some(Base::Date) => &[Base::Time, Base::Str],
        Some(_) => &[Base::Str],
    }
}

fn convert(base: Base, form: Option<&Form>, cell: &Cell, ids: &mut Reader) -> Option<i64> {
    let s = &*cell.text;
    match base {
        Base::Str => Some(ids.intern(s)),
        _ if form.is_some() => form.unwrap().value(s),
        Base::Int => to_int(s),
        Base::Float => to_float(s).map(|v| v.to_bits() as i64),
        Base::Date => date::parse(s),
        Base::Time => date::parse_time(s),
        Base::Bool => match s {
            "true" | "True" | "TRUE" => Some(1),
            "false" | "False" | "FALSE" => Some(0),
            _ => None,
        },
    }
}

/// The type that holds every value of two parts of a column.
pub fn common(a: Option<Base>, b: Option<Base>) -> Option<Base> {
    match (a, b) {
        (None, x) | (x, None) => x,
        (Some(a), Some(b)) => Some(a.common(b).unwrap_or(Base::Str)),
    }
}

pub fn from_bytes(
    bytes: Vec<u8>,
    sep: u8,
    part: &ast::Part,
    types: &[Wanted],
    loose: bool,
) -> Result<Table, String> {
    let src = encoding::text(bytes, part)?;
    let (table, is_loose) = parse(&src, sep, types, loose)?;
    if is_loose {
        // The texts are where they are in it.
        std::mem::forget(src);
    }
    Ok(table)
}

/// The header of a file.
#[derive(Debug)]
pub struct Layout {
    names: Vec<String>,
    width: usize,
    sep: u8,
    /// How the values of a column are written, if the script says it.
    forms: Vec<Option<Form>>,
    /// If it is not UTF-8.
    pub encoding: Option<&'static Encoding>,
}

impl Layout {
    /// How many columns there are.
    pub fn len(&self) -> usize {
        self.names.len()
    }

    pub fn note(&self, notes: &mut kept::Notes) {
        let Layout { names, width, sep, forms, encoding } = self;
        notes.number(names.len() as i64);
        names.iter().for_each(|n| notes.text(n));
        notes.number(*width as i64);
        notes.number(*sep as i64);
        for form in forms {
            notes.text(form.as_ref().map_or("", |f| &f.text));
            notes.number(kept::number_of(form.as_ref().map_or(Base::Str, |f| f.base)));
        }
        notes.text(encoding.map_or("", Encoding::name));
    }

    pub fn from_notes(notes: &mut kept::Reading) -> Option<Layout> {
        let count = notes.size()?;
        let names = (0..count).map(|_| notes.text()).collect::<Option<_>>()?;
        let (width, sep) = (notes.size()?, notes.number()? as u8);
        let mut form = || {
            let (text, base) = (notes.text()?, notes.base()?);
            Some(if text.is_empty() { None } else { Some(Form::new(&text, base).ok()?) })
        };
        let forms = (0..width).map(|_| form()).collect::<Option<_>>()?;
        let name = notes.text()?;
        Some(Layout { names, width, sep, forms, encoding: Encoding::for_label(name.as_bytes()) })
    }

    /// Also returns where the rows start.
    pub fn read(src: &str, sep: u8) -> Result<(Layout, usize), String> {
        let mark = if src.starts_with('\u{feff}') { 3 } else { 0 };
        let sep = separator_in(src.as_bytes(), sep);
        let unclosed = |()| "a quote in the file is never closed".to_string();
        let mut cells = Cells { src, pos: mark, sep };
        let mut names: Vec<String> = Vec::new();
        while let Some(c) = cells.next().map_err(unclosed)? {
            let name = c.text.trim().to_string();
            let name = if name.is_empty() { format!("column{}", names.len() + 1) } else { name };
            if names.contains(&name) {
                return Err(format!("the file has two columns named `{name}`"));
            }
            names.push(name);
            if c.last {
                break;
            }
        }
        if names.is_empty() {
            return Err("the file is empty".into());
        }
        let width = names.len();
        let forms = vec![None; width];
        Ok((Layout { names, width, sep, forms, encoding: None }, cells.pos.min(src.len())))
    }
}

impl Layout {
    /// The types that are known from the start. Also notes how values are written.
    fn first_types(&mut self, types: &[Wanted]) -> Vec<Option<Base>> {
        let wanted = |n: &String| types.iter().find(|w| w.name == *n);
        self.forms = self.names.iter().map(|n| wanted(n)?.form.clone()).collect();
        let known = |w: &&Wanted| w.form.is_some() || w.ty.base == Base::Str;
        self.names.iter().map(|n| wanted(n).filter(known).map(|w| w.ty.base)).collect()
    }
}

/// Whether a cell with this text can have a type.
pub fn reads_as(base: Base, text: &str) -> bool {
    fits(base, None, &Cell { text: text.into(), last: true })
}

/// The line on which a row starts.
pub fn line_of_row(src: &str, sep: u8, row: usize) -> Option<usize> {
    let (layout, start) = Layout::read(src, sep).ok()?;
    let mut cells = Cells { src, pos: start, sep: layout.sep };
    let mut rows = 0;
    while cells.pos < src.len() {
        let rest = &src[cells.pos..];
        let blank = [("\n", 1), ("\r\n", 2)].iter().find(|(end, _)| rest.starts_with(end));
        if let Some((_, length)) = blank.filter(|_| layout.width > 1) {
            cells.pos += length;
            continue;
        }
        if rows == row {
            return Some(crate::diag::line_of(src, cells.pos));
        }
        rows += 1;
        while cells.next().ok()?.is_some_and(|cell| !cell.last) {}
    }
    None
}

/// Where the first row after the byte `to` begins, if one begins at `from`. An unclosed quote goes
/// on to the end.
fn next_row(b: &[u8], sep: u8, from: usize, to: usize) -> usize {
    let (mut row, mut at) = (from, from);
    while row < to {
        match memchr2(b'\n', b'"', &b[at..]) {
            None => return b.len(),
            Some(n) if b[at + n] == b'\n' => {
                at += n + 1;
                row = at;
            }
            Some(n) => {
                at += n + 1;
                // Elsewhere in a cell, a quote is like any other character.
                if at - 1 == row || b[at - 2] == sep {
                    loop {
                        let Some(n) = memchr(b'"', &b[at..]) else { return b.len() };
                        at += n + 1;
                        if b.get(at) != Some(&b'"') {
                            break;
                        }
                        at += 1;
                    }
                }
            }
        }
    }
    row
}

/// Splits rows between cores. Nobody can see at a line end whether it is in a quoted cell, so each
/// core assumes that it is not, and where the one before it ends shows whether that was right.
fn split(body: &str, sep: u8) -> Vec<&str> {
    // A part should fit in the cache, but starting threads for less than this takes too long.
    let parts = (body.len() / (4 << 20)).max(parallel::cores().min(body.len() / 200_000)).max(1);
    let b = body.as_bytes();
    let guesses: Vec<usize> = (0..=parts)
        .map(|i| match body.len() * i / parts {
            at if i == 0 || i == parts => at,
            at => memchr(b'\n', &b[at..]).map_or(b.len(), |n| at + n + 1),
        })
        .collect();
    if parts == 1 || memchr(b'"', b).is_none() {
        return guesses.windows(2).map(|w| &body[w[0]..w[1].max(w[0])]).collect();
    }
    let ends = parallel::tasks(parts, |i| next_row(b, sep, guesses[i], guesses[i + 1]));
    let mut start = 0;
    (0..parts)
        .map(|i| {
            let end = match start == guesses[i] {
                true => ends[i],
                false => next_row(b, sep, start, guesses[i + 1]),
            };
            let chunk = &body[start..end];
            start = end;
            chunk
        })
        .collect()
}

fn bad_row(line: usize, found: Option<usize>, width: usize) -> String {
    match found {
        Some(found) => format!("line {line} has {found} cells, but the header has {width}"),
        None => format!("a quote on line {line} is never closed"),
    }
}

pub fn lines(text: &str) -> usize {
    text.bytes().filter(|b| *b == b'\n').count()
}

/// How many of these bytes are rows that surely are complete.
pub fn whole_rows(bytes: &[u8], sep: u8) -> usize {
    if !bytes.contains(&b'"') {
        return bytes.iter().rposition(|b| *b == b'\n').map_or(0, |n| n + 1);
    }
    // Cells end at ASCII characters, so a character cut in half at the end,
    // which is in the last row, does not matter.
    let valid = std::str::from_utf8(bytes).map_or_else(|e| e.valid_up_to(), str::len);
    let mut cells = Cells { src: std::str::from_utf8(&bytes[..valid]).unwrap(), pos: 0, sep };
    let mut end = 0;
    while let Ok(Some(cell)) = cells.next() {
        if cell.last && cells.pos <= valid && bytes[cells.pos - 1] == b'\n' {
            end = cells.pos;
        }
    }
    end
}

/// Finds the types of the columns without keeping their values.
pub struct Scan {
    seen: Vec<(Option<Base>, usize)>,
    rows: usize,
    /// The types that are known from the start.
    first: Vec<Option<Base>>,
}

impl Scan {
    pub fn new(layout: &mut Layout, types: &[Wanted]) -> Scan {
        let first = layout.first_types(types);
        Scan { seen: first.iter().map(|base| (*base, 0)).collect(), rows: 0, first }
    }

    /// `line` is where the text starts in the file.
    pub fn add(&mut self, text: &str, line: usize, layout: &Layout) -> Result<(), String> {
        let (width, sep) = (layout.width, layout.sep);
        let chunks = split(text, sep);
        let parts = parallel::tasks(chunks.len(), |i| -> Result<_, String> {
            let chunk = chunks[i];
            let mut seen: Vec<_> = self.first.iter().map(|base| (*base, 0)).collect();
            let mut rows = 0;
            each_cell(chunk, sep, width, |c, cell| {
                rows += (c == 0) as usize;
                let (base, missing): &mut (Option<Base>, usize) = &mut seen[c];
                if is_missing(&cell.text) {
                    *missing += 1;
                } else if !base.is_some_and(|b| fits(b, layout.forms[c].as_ref(), cell)) {
                    *base = wider(*base, layout.forms[c].as_ref())
                        .iter()
                        .copied()
                        .find(|b| fits(*b, None, cell));
                }
            })
            .map_err(|(offset, found)| {
                let at = chunk.as_ptr() as usize - text.as_ptr() as usize + offset;
                bad_row(line + lines(&text[..at]), found, width)
            })?;
            Ok((seen, rows))
        });
        for part in parts {
            let (seen, rows) = part?;
            self.rows += rows;
            for (all, new) in self.seen.iter_mut().zip(seen) {
                *all = (common(all.0, new.0), all.1 + new.1);
            }
        }
        Ok(())
    }

    pub fn finish(self, layout: &Layout) -> (Schema, usize) {
        let field = |(name, (base, missing)): (&String, (Option<Base>, usize))| Field {
            name: name.clone(),
            ty: Ty::new(base.unwrap_or(Base::Str), missing > 0),
            seen: Some((missing, self.rows)),
            origin: None,
            made: 0,
        };
        (layout.names.iter().zip(self.seen).map(field).collect(), self.rows)
    }
}

fn fits(base: Base, form: Option<&Form>, cell: &Cell) -> bool {
    base == Base::Str || convert(base, form, cell, &mut Reader::none()).is_some()
}

/// Reads rows of which the types are known. `None` if a value does not fit.
pub fn read_known(
    text: &str,
    layout: &Layout,
    bases: &[Base],
    needed: &[bool],
) -> Option<(Vec<Column>, usize)> {
    let chunks = split(text, layout.sep);
    let parts = parallel::tasks(chunks.len(), |i| {
        let chunk = chunks[i];
        let mut ids = Reader::default();
        let mut columns: Vec<Vec<i64>> = vec![Vec::new(); layout.width];
        let (mut rows, mut fit) = (0, true);
        let read = each_cell(chunk, layout.sep, layout.width, |c, cell| {
            rows += (c == 0) as usize;
            if needed[c] {
                let missing = is_missing(&cell.text);
                let v = if missing {
                    None
                } else {
                    convert(bases[c], layout.forms[c].as_ref(), cell, &mut ids)
                };
                fit &= missing || v.is_some();
                columns[c].push(v.unwrap_or(bases[c].missing()));
            }
        });
        (read.is_ok() && fit).then_some((columns, rows))
    });
    let mut all: Vec<Vec<Vec<i64>>> = vec![Vec::new(); layout.width];
    let mut rows = 0;
    for part in parts {
        let (columns, n) = part?;
        rows += n;
        all.iter_mut().zip(columns).for_each(|(a, c)| a.push(c));
    }
    Some((all.into_iter().map(|c| c.concat().into()).collect(), rows))
}

/// Of `types`, only the columns that are text matter here. With `loose`, texts can have loose numbers;
/// then this also says so, and `src` has to stay in memory.
fn parse(src: &str, sep: u8, types: &[Wanted], loose: bool) -> Result<(Table, bool), String> {
    let (mut layout, start) = Layout::read(src, sep)?;
    let first = layout.first_types(types);
    let (names, width, sep, forms) = (layout.names, layout.width, layout.sep, layout.forms);
    let body = &src[start..];
    let chunks = split(body, sep);
    // Each part is packed while it is still in the cache. Of one that may have to be read again,
    // only the type matters.
    let read = parallel::tasks(chunks.len(), |i| -> Result<_, (usize, Option<usize>)> {
        let mut ids = Reader::default();
        let mut part: Vec<Part> = first
            .iter()
            .map(|base| Part {
                base: *base,
                values: Vec::new(),
                missing: 0,
                stale: false,
                // More than are ever read.
                texts: Texts::Few(if loose { 0 } else { LOOKS }, 0),
            })
            .collect();
        let see = |c: usize, cell: &Cell| part[c].see(cell, forms[c].as_ref(), &mut ids);
        each_cell(chunks[i], sep, width, see)?;
        Ok(part.into_iter().map(Part::done).collect::<Vec<Done>>())
    });
    let mut parts = Vec::new();
    for (chunk, part) in chunks.iter().zip(read) {
        parts.push(part.map_err(|(offset, found)| {
            let at = chunk.as_ptr() as usize - src.as_ptr() as usize + offset;
            let line = crate::diag::line_of(src, at);
            bad_row(line, found, width)
        })?);
    }
    let is_loose = parts.iter().flatten().any(|p| p.is_loose);
    let bases: Vec<Base> = (0..width)
        .map(|c| parts.iter().map(|p| p[c].base).fold(None, common).unwrap_or(Base::Str))
        .collect();
    let rows = parts.iter().map(|p| p[0].rows).sum();
    let missing: Vec<usize> =
        (0..width).map(|c| parts.iter().map(|p| p[c].missing).sum()).collect();

    // Read the columns again that turned out to have another type.
    let parts = parallel::tasks(chunks.len(), |i| {
        let fits = |(p, base): (&Done, &Base)| match &p.values {
            Some(values) if p.base == Some(*base) => Some(values.clone()),
            _ => None,
        };
        let fitting: Vec<Option<Column>> = parts[i].iter().zip(&bases).map(fits).collect();
        let mut again = vec![Vec::new(); width];
        if fitting.iter().any(Option::is_none) {
            let mut ids = Reader::default();
            let _ = each_cell(chunks[i], sep, width, |c, cell| {
                if fitting[c].is_none() {
                    let missing = is_missing(&cell.text);
                    let v = if missing {
                        None
                    } else {
                        convert(bases[c], forms[c].as_ref(), cell, &mut ids)
                    };
                    again[c].push(v.unwrap_or(bases[c].missing()));
                }
            });
        }
        let one = |(c, (fits, again)): (usize, (Option<Column>, Vec<i64>))| {
            fits.unwrap_or_else(|| Column::packed(again, bases[c]))
        };
        fitting.into_iter().zip(again).enumerate().map(one).collect::<Vec<_>>()
    });
    let columns = parallel::tasks(width, |c| {
        Column::join(parts.iter().map(|p| p[c].clone()).collect(), bases[c])
    });
    let schema = names
        .into_iter()
        .zip(bases.iter().zip(missing))
        .map(|(name, (base, missing))| Field {
            name,
            ty: Ty::new(*base, missing > 0),
            seen: Some((missing, rows)),
            origin: None,
            made: 0,
        })
        .collect();
    Ok((Table { schema: Arc::new(schema), columns, rows, large: None }, is_loose))
}

/// Calls `f(column, cell)` for every cell. Fails with the byte offset of
/// the first row that does not have `width` cells, or has an unclosed quote.
fn each_cell<'a>(
    src: &'a str,
    sep: u8,
    width: usize,
    mut f: impl FnMut(usize, &Cell<'a>),
) -> Result<(), (usize, Option<usize>)> {
    let mut cells = Cells { src, pos: 0, sep };
    while cells.pos < src.len() {
        let start = cells.pos;
        // Blank lines are skipped, except where an empty line is a missing value.
        let blank = src.as_bytes()[start] == b'\n' || src[start..].starts_with("\r\n");
        if blank && width > 1 {
            cells.pos += if src.as_bytes()[start] == b'\n' { 1 } else { 2 };
            continue;
        }
        let mut col = 0;
        loop {
            let cell = match cells.next() {
                Err(()) => return Err((start, None)),
                Ok(Some(c)) => c,
                // The file ends right after a separator.
                Ok(None) => Cell { text: Cow::Borrowed(""), last: true },
            };
            if col < width {
                f(col, &cell);
            }
            col += 1;
            if cell.last {
                break;
            }
        }
        if col != width {
            return Err((start, Some(col)));
        }
    }
    Ok(())
}

pub fn write(table: &Table, path: &Path) -> std::io::Result<()> {
    let mut file = host::create(path)?;
    file.write_all(&header(&table.schema, path))?;
    write_rows(table, path, &mut file)?;
    file.finish()
}

fn must_quote(s: &str, sep: u8) -> bool {
    s.bytes().any(|b| b == sep || matches!(b, b'"' | b'\n' | b'\r'))
}

fn quote(s: &str, sep: u8) -> Cow<'_, str> {
    match must_quote(s, sep) {
        true => format!("\"{}\"", s.replace('"', "\"\"")).into(),
        false => s.into(),
    }
}

/// The first line of a file that is written.
pub fn header(schema: &Schema, path: &Path) -> Vec<u8> {
    let sep = separator(path);
    let names: Vec<_> = schema.iter().map(|f| quote(&f.name, sep)).collect();
    (names.join(&(sep as char).to_string()) + "\n").into_bytes()
}

/// A whole number, two digits at a time.
fn write_int(v: i64, out: &mut Vec<u8>) {
    let (mut rest, mut digits, mut at) = (v.unsigned_abs(), [0; 20], 20);
    if v < 0 {
        out.push(b'-');
    }
    loop {
        at -= 1;
        digits[at] = b'0' + (rest % 10) as u8;
        rest /= 10;
        if rest == 0 {
            break;
        }
    }
    out.extend_from_slice(&digits[at..]);
}

/// The same as `float_text`. Most numbers in files have few decimals, and those are written as whole
/// numbers with a point in them: of at most 15 digits, only one number is this close to a float.
fn write_float(v: f64, out: &mut Vec<u8>) {
    let scaled = (v * 1e4).round();
    if scaled.abs() < 1e15 && scaled / 1e4 == v && scaled.abs() >= 1.0 {
        let all = scaled.abs() as u64;
        if v < 0.0 {
            out.push(b'-');
        }
        write_int((all / 10_000) as i64, out);
        let part = all % 10_000;
        let digits = [part / 1000, part / 100 % 10, part / 10 % 10, part % 10];
        let used = digits.iter().rposition(|d| *d > 0).map_or(1, |n| n + 1);
        out.push(b'.');
        out.extend(digits[..used].iter().map(|d| b'0' + *d as u8));
        return;
    }
    if (1e-4..1e16).contains(&v.abs()) {
        let mut room = zmij::Buffer::new();
        let text = room.format_finite(v).as_bytes();
        let decimals = text.iter().rev().take_while(|b| **b != b'.').count() as i64;
        // If exactly half a digit is left out, the text could end in either of two digits. A float
        // has as many decimals as it has bits after the point.
        let bits = v.to_bits();
        let end = (bits & ((1 << 52) - 1) | 1 << 52).trailing_zeros() as i64;
        if 1075 - (bits >> 52 & 0x7ff) as i64 - end != decimals + 1 {
            out.extend_from_slice(text);
            return;
        }
    }
    out.extend_from_slice(crate::table::float_text(v).as_bytes());
}

/// The other lines. Each core makes some of them, and writes them when those before are written.
pub fn write_rows(
    table: &Table,
    path: &Path,
    file: &mut (impl Write + Send),
) -> std::io::Result<()> {
    const ROWS: usize = 16 * PIECE;
    let sep = separator(path);
    let bases: Vec<Base> = table.schema.iter().map(|f| f.ty.base).collect();
    let (state, changed) = (Mutex::new((0, file, Ok(()))), Condvar::new());
    // Memory to use again, for lines and for the values of some rows, column by column.
    let rooms = Mutex::new(Vec::new());
    parallel::queue(table.rows.div_ceil(ROWS), parallel::cores(), |part| {
        let room = rooms.lock().unwrap().pop();
        let (mut out, mut values) =
            room.unwrap_or_else(|| (Vec::new(), vec![0; bases.len() * PIECE]));
        let range = part * ROWS..table.rows.min((part + 1) * ROWS);
        for start in range.clone().step_by(PIECE) {
            let rows = range.end.min(start + PIECE) - start;
            for (column, values) in table.columns.iter().zip(values.chunks_mut(PIECE)) {
                let copy = |_, from: &[i64]| values[..rows].copy_from_slice(from);
                column.values().each(start..start + rows, copy);
            }
            for r in 0..rows {
                for (c, base) in bases.iter().enumerate() {
                    if c > 0 {
                        out.push(sep);
                    }
                    let v = values[c * PIECE + r];
                    if base.is_missing(v) {
                        continue;
                    }
                    match base {
                        Base::Int => write_int(v, &mut out),
                        Base::Float => write_float(f64::from_bits(v as u64), &mut out),
                        Base::Str => {
                            let s = text::get(v);
                            match must_quote(s, sep) {
                                true => out.extend_from_slice(quote(s, sep).as_bytes()),
                                false => out.extend_from_slice(s.as_bytes()),
                            }
                        }
                        _ => out.extend_from_slice(crate::table::value_text(*base, v).as_bytes()),
                    }
                }
                out.push(b'\n');
            }
        }
        let is_early = |s: &mut (usize, _, std::io::Result<()>)| s.0 != part;
        let mut now = changed.wait_while(state.lock().unwrap(), is_early).unwrap();
        if now.2.is_ok() {
            now.2 = now.1.write_all(&out);
        }
        now.0 += 1;
        drop(now);
        changed.notify_all();
        out.clear();
        rooms.lock().unwrap().push((out, values));
    });
    state.into_inner().unwrap().2
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_are_split_where_they_end() {
        // Quotes in all places, also at line ends where a core could begin.
        let cells =
            ["1", "", "\"a\nb\"", "5\" pipe", "\"x\"\"\n\"", "\"\"", "\"q\"r", "\"\n\n,\"", "é"];
        let mut n = 7u64;
        for round in 0..30 {
            let mut body = String::new();
            let mut rows = 0;
            while body.len() < 900_000 {
                for c in 0..3 {
                    n = n.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(1);
                    let odds = if round % 3 == 0 { 2 } else { cells.len() as u64 };
                    body += cells[((n >> 40) % odds) as usize];
                    body.push(if c < 2 { ',' } else { '\n' });
                }
                rows += 1;
            }
            let chunks = split(&body, b',');
            assert_eq!(chunks.concat(), body);
            let mut found = 0;
            for chunk in chunks {
                each_cell(chunk, b',', 3, |c, _| found += (c == 0) as usize).unwrap();
            }
            assert_eq!(found, rows);
        }
    }

    #[test]
    fn semicolons_between_the_cells_are_found() {
        for (header, sep) in [
            ("a;b\n1,5;2", b';'),
            ("\u{feff}\"a, b\";c\n", b';'),
            ("\"a\"\", b\";c", b';'),
            ("5\" pipe;c", b';'),
            ("a;b,c\n", b','),
            ("\"a;b\"\n1;2", b','),
            ("a\n1;2", b','),
        ] {
            assert_eq!(separator_in(header.as_bytes(), b','), sep, "{header}");
            assert_eq!(separator_in(header.as_bytes(), b'\t'), b'\t', "{header}");
        }
        let t = parse("name;\"note, long\"\nAda;\"x;y\"\nBob;3,5\n", b',', &[], false).unwrap().0;
        assert_eq!(
            t.schema.iter().map(|f| &f.name[..]).collect::<Vec<_>>(),
            ["name", "note, long"]
        );
        let notes: Vec<_> = t.columns[1].iter().map(|v| crate::text::get(*v)).collect();
        assert_eq!(notes, ["x;y", "3,5"]);
    }

    #[test]
    fn numbers_are_written_as_elsewhere() {
        let mut n = 1u64;
        let same = |v: f64| {
            let mut out = Vec::new();
            write_float(v, &mut out);
            assert_eq!(String::from_utf8(out).unwrap(), crate::table::float_text(v));
        };
        for v in [0.0, -0.0, 1.0, -0.5, 1e-4, 0.1 + 0.2, 99999999999.9999, 1e15, 1e16, 5e-324] {
            same(v);
            same(-v);
        }
        for i in 0..200_000 {
            n = n.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(1);
            let whole = (n >> 14) as i64 >> (n % 50);
            same(whole as f64 / 10f64.powi(i % 9));
            same(f64::from_bits(n));
            same(f64::from_bits(n >> 12 | (1000 + n % 80) << 52));
            // With few bits, so that there are ties.
            same((n >> (11 + n % 30)) as f64 / (1u64 << (n % 40)) as f64);
        }
        for v in [0, 7, -10, i64::MAX, i64::MIN + 1] {
            let mut out = Vec::new();
            write_int(v, &mut out);
            assert_eq!(String::from_utf8(out).unwrap(), v.to_string());
        }
    }

    #[test]
    fn short_floats_are_exact() {
        for s in [
            "0.1",
            "-0.3",
            "123.456",
            "9.99999999999999",
            "0.00000000000001",
            "12345678.9",
            "1.",
            "-.5",
            "10",
            "-7",
        ] {
            if let Some(v) = short_float(s) {
                assert_eq!(v, s.parse::<f64>().unwrap(), "{s}");
            }
        }
        assert_eq!(short_float("0.1"), Some(0.1));
        assert_eq!(short_float("."), None);
        assert_eq!(short_float("1.2.3"), None);
    }

    #[test]
    fn a_column_gets_the_type_that_fits_every_value() {
        let table = parse(
            "a,b,c,d,e,f,g\n,1,1,true,,2026-01-02,\n1,2.5,x,,,2026-02-30,2026-01-02\n2,,3,7,,,\n",
            b',',
            &[],
            false,
        )
        .unwrap()
        .0;
        let types: Vec<String> = table.schema.iter().map(|f| f.ty.to_string()).collect();
        assert_eq!(types, ["int?", "float?", "str", "str?", "str?", "str?", "date?"]);
        assert_eq!(table.columns[1][0], 1f64.to_bits() as i64);
        assert_eq!(crate::text::get(table.columns[2][0]), "1");
        assert_eq!(crate::text::get(table.columns[3][0]), "true");
    }
}
