//! Reading and writing JSON: a list of objects, or an object on each line.
use crate::cells::{self, Cell};
use crate::diag::line_of;
use crate::table::{Table, float_text, value_text};
use crate::text::FastMap;
use crate::types::*;
use std::borrow::Cow;

/// Objects inside objects may be this deep.
const DEEPEST: usize = 100;

struct Reader<'a> {
    src: &'a str,
    pos: usize,
    columns: Vec<(String, Vec<Cell>)>,
    /// Where each column is.
    places: FastMap<String, usize>,
    rows: usize,
}

type Result<T> = std::result::Result<T, String>;

pub fn read(bytes: Vec<u8>) -> Result<Table> {
    let src = String::from_utf8(bytes).map_err(|_| "the file is not UTF-8 text".to_string())?;
    let mut r = Reader {
        src: src.strip_prefix('\u{feff}').unwrap_or(&src),
        pos: 0,
        columns: Vec::new(),
        places: FastMap::default(),
        rows: 0,
    };
    match r.peek() {
        None => return Err("the file is empty".into()),
        Some(b'[') => r.list()?,
        Some(b'{') => match r.only_list()? {
            // Many services put the rows into a member of one large object.
            Some(at) => {
                r.pos = at;
                r.list()?;
                return r.finish();
            }
            None => {
                while r.peek().is_some() {
                    r.row()?;
                }
            }
        },
        Some(_) => return r.fail("expected a list of objects, such as `[{\"a\": 1}, {\"a\": 2}]`"),
    }
    if r.peek().is_some() {
        return r.fail("there is something after the end of the list");
    }
    r.finish()
}

impl<'a> Reader<'a> {
    fn finish(mut self) -> Result<Table> {
        if self.columns.is_empty() {
            return Err("the file has no columns".into());
        }
        self.columns.iter_mut().for_each(|c| c.1.resize(self.rows, Cell::Missing));
        Ok(cells::table(self.columns, self.rows))
    }

    fn fail<T>(&self, message: &str) -> Result<T> {
        Err(format!("{message} (line {})", line_of(self.src, self.pos)))
    }

    /// The next byte that is not a space.
    fn peek(&mut self) -> Option<u8> {
        let bytes = self.src.as_bytes();
        while let Some(b' ' | b'\n' | b'\r' | b'\t') = bytes.get(self.pos) {
            self.pos += 1;
        }
        bytes.get(self.pos).copied()
    }

    fn take(&mut self, wanted: u8) -> bool {
        let hit = self.peek() == Some(wanted);
        self.pos += hit as usize;
        hit
    }

    fn need(&mut self, wanted: u8) -> Result<()> {
        if self.take(wanted) {
            return Ok(());
        }
        let found = match self.src[self.pos.min(self.src.len())..].chars().next() {
            Some(c) => format!("`{c}`"),
            None => "the end of the file".into(),
        };
        self.fail(&format!("expected `{}`, found {found}", wanted as char))
    }

    fn list(&mut self) -> Result<()> {
        self.need(b'[')?;
        if self.take(b']') {
            return Ok(());
        }
        loop {
            if self.peek() != Some(b'{') {
                return self.fail("every item of the list must be an object, such as `{\"a\": 1}`");
            }
            self.row()?;
            if !self.take(b',') {
                return self.need(b']');
            }
        }
    }

    /// If the file is one object with a single list of objects in it, where that list is.
    fn only_list(&mut self) -> Result<Option<usize>> {
        let mut found = Vec::new();
        self.need(b'{')?;
        if !self.take(b'}') {
            loop {
                self.string()?;
                self.need(b':')?;
                if self.peek() == Some(b'[') {
                    let at = self.pos;
                    self.pos += 1;
                    if self.peek() == Some(b'{') {
                        found.push(at);
                    }
                    self.pos = at;
                }
                self.skip(0)?;
                if !self.take(b',') {
                    self.need(b'}')?;
                    break;
                }
            }
        }
        let alone = self.peek().is_none();
        self.pos = 0;
        Ok(found.first().copied().filter(|_| alone && found.len() == 1))
    }

    fn row(&mut self) -> Result<()> {
        self.object("", &mut 0, 0)?;
        self.rows += 1;
        Ok(())
    }

    /// Adds the members of an object to the current row. `guess` is the column
    /// that comes next if this row is like the one before.
    fn object(&mut self, prefix: &str, guess: &mut usize, depth: usize) -> Result<()> {
        if depth > DEEPEST {
            return self.fail("objects are nested too deeply");
        }
        self.need(b'{')?;
        if self.take(b'}') {
            return Ok(());
        }
        loop {
            self.peek();
            let key = self.string()?;
            self.need(b':')?;
            if self.peek() == Some(b'{') {
                self.object(&format!("{prefix}{key}."), guess, depth + 1)?;
            } else {
                let cell = self.cell()?;
                let column = self.column(prefix, &key, *guess);
                *guess = column + 1;
                let cells = &mut self.columns[column].1;
                cells.resize(self.rows, Cell::Missing);
                cells.push(cell);
            }
            if !self.take(b',') {
                return self.need(b'}');
            }
        }
    }

    fn column(&mut self, prefix: &str, key: &str, guess: usize) -> usize {
        if let Some((name, _)) = self.columns.get(guess)
            && name.strip_prefix(prefix) == Some(key)
        {
            return guess;
        }
        let name = format!("{prefix}{key}");
        *self.places.entry(name).or_insert_with_key(|name| {
            self.columns.push((name.clone(), Vec::new()));
            self.columns.len() - 1
        })
    }

    fn cell(&mut self) -> Result<Cell> {
        let start = self.pos;
        match self.peek() {
            Some(b'"') => Ok(Cell::text(&self.string()?)),
            // Lists stay as they are written.
            Some(b'[') => {
                let start = self.pos;
                self.skip(0)?;
                Ok(Cell::text(&self.src[start..self.pos]))
            }
            Some(b'-' | b'0'..=b'9') => {
                let number = self.number()?;
                let whole = number.parse().ok().filter(|v| *v != MISSING);
                match (whole, number.parse::<f64>()) {
                    (Some(v), _) => Ok(Cell::Int(v)),
                    (None, Ok(v)) if v.is_finite() => Ok(Cell::Float(v)),
                    _ => self.fail(&format!("`{number}` is not a number that fits")),
                }
            }
            _ => {
                let word = self.word();
                match word {
                    "true" => Ok(Cell::Bool(true)),
                    "false" => Ok(Cell::Bool(false)),
                    // Not in the standard, but some programs write NaN.
                    "null" | "NaN" => Ok(Cell::Missing),
                    _ => {
                        self.pos = start;
                        self.fail("expected a value")
                    }
                }
            }
        }
    }

    fn word(&mut self) -> &'a str {
        let rest = &self.src[self.pos..];
        let end = rest.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(rest.len());
        self.pos += end;
        &rest[..end]
    }

    fn number(&mut self) -> Result<&'a str> {
        let rest = &self.src[self.pos..];
        let part = |c: char| c.is_ascii_digit() || matches!(c, '-' | '+' | '.' | 'e' | 'E');
        let number = &rest[..rest.find(|c| !part(c)).unwrap_or(rest.len())];
        self.pos += number.len();
        Ok(number)
    }

    fn string(&mut self) -> Result<Cow<'a, str>> {
        if self.peek() != Some(b'"') {
            return self.fail("expected a name or text in quotes");
        }
        let start = self.pos + 1;
        let bytes = self.src.as_bytes();
        let Some(end) = bytes[start..].iter().position(|b| matches!(b, b'"' | b'\\')) else {
            return self.fail("a quote is never closed");
        };
        self.pos = start + end + 1;
        let plain = &self.src[start..start + end];
        if bytes[start + end] == b'"' {
            return Ok(plain.into());
        }
        let mut out = plain.to_string();
        self.pos -= 1;
        loop {
            let rest = &self.src[self.pos..];
            let Some(end) = rest.find(['"', '\\']) else {
                return self.fail("a quote is never closed");
            };
            out += &rest[..end];
            self.pos += end + 1;
            if rest.as_bytes()[end] == b'"' {
                return Ok(out.into());
            }
            let escaped = self.src[self.pos..].chars().next();
            self.pos += escaped.map_or(0, char::len_utf8);
            out.push(match escaped {
                Some(c @ ('"' | '\\' | '/')) => c,
                Some('n') => '\n',
                Some('t') => '\t',
                Some('r') => '\r',
                Some('b') => '\u{8}',
                Some('f') => '\u{c}',
                Some('u') => self.unicode()?,
                _ => return self.fail("unknown `\\` in a text"),
            });
        }
    }

    /// The character after `\u`. Some need two of these.
    fn unicode(&mut self) -> Result<char> {
        let hex = |r: &mut Self| {
            let digits = r.src.get(r.pos..r.pos + 4)?;
            r.pos += 4;
            digits
                .bytes()
                .all(|b| b.is_ascii_hexdigit())
                .then(|| u32::from_str_radix(digits, 16).unwrap())
        };
        let Some(first) = hex(self) else { return self.fail("`\\u` needs four digits") };
        let code = if (0xD800..0xDC00).contains(&first) && self.src[self.pos..].starts_with("\\u") {
            let back = self.pos;
            self.pos += 2;
            match hex(self) {
                Some(second @ 0xDC00..0xE000) => {
                    0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00)
                }
                _ => {
                    self.pos = back;
                    first
                }
            }
        } else {
            first
        };
        Ok(char::from_u32(code).unwrap_or('\u{fffd}'))
    }

    /// Goes past a value.
    fn skip(&mut self, depth: usize) -> Result<()> {
        if depth > DEEPEST {
            return self.fail("lists are nested too deeply");
        }
        let (open, close) = match self.peek() {
            Some(b'"') => return self.string().map(|_| ()),
            Some(b'[') => (b'[', b']'),
            Some(b'{') => (b'{', b'}'),
            _ => return self.cell().map(|_| ()),
        };
        self.need(open)?;
        if self.take(close) {
            return Ok(());
        }
        loop {
            if open == b'{' {
                self.string()?;
                self.need(b':')?;
            }
            self.skip(depth + 1)?;
            if !self.take(b',') {
                return self.need(close);
            }
        }
    }
}

pub fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out += "\\\"",
            '\\' => out += "\\\\",
            '\n' => out += "\\n",
            '\r' => out += "\\r",
            '\t' => out += "\\t",
            c if c < ' ' => out += &format!("\\u{:04x}", c as u32),
            c => out.push(c),
        }
    }
    out + "\""
}

/// The rows of a table as objects, one on each line. In a list they are separated by commas.
/// `first` says whether no other rows come before.
pub fn rows(table: &Table, in_list: bool, first: bool) -> String {
    let names: Vec<String> = table.schema.iter().map(|f| quote(&f.name) + ": ").collect();
    let parts = crate::parallel::map(table.rows, crate::parallel::parts(table.rows), |range| {
        let mut out = String::new();
        for r in range {
            if in_list {
                out += if first && r == 0 { "  " } else { ",\n  " };
            }
            for (c, column) in table.columns.iter().enumerate() {
                out += if c == 0 { "{" } else { ", " };
                out += &names[c];
                let (base, raw) = (table.schema[c].ty.base, column[r]);
                if base.is_missing(raw) {
                    out += "null";
                    continue;
                }
                match base {
                    Base::Str | Base::Date | Base::Time => out += &quote(&value_text(base, raw)),
                    Base::Float => {
                        let v = f64::from_bits(raw as u64);
                        // JSON has no way to write infinity.
                        out += &if v.is_finite() { float_text(v) } else { "null".into() };
                    }
                    _ => out += &value_text(base, raw),
                }
            }
            out += if in_list { "}" } else { "}\n" };
        }
        out
    });
    parts.concat()
}

pub fn write(table: &Table, in_list: bool) -> Vec<u8> {
    let rows = rows(table, in_list, true);
    if in_list { format!("[\n{rows}\n]\n").into_bytes() } else { rows.into_bytes() }
}
