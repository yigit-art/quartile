//! Many files as one table: `load "sales-*.csv"`.
use crate::ast::Part;
use crate::date::DAY;
use crate::files::{self, Format, Wish};
use crate::host;
use crate::json::quote;
use crate::kept;
use crate::large::{self, Large};
use crate::parallel;
use crate::skip::{Seen, lift};
use crate::table::{Column, Table};
use crate::typed::{self, Problem};
use crate::types::*;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

/// One of the files, and where its columns go.
#[derive(Debug)]
pub struct Piece {
    pub table: Arc<Table>,
    /// For each column of the whole, which one of this file it is.
    from: Vec<Option<usize>>,
}

/// Whether a path stands for all files with a fitting name.
pub fn is_pattern(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    name.contains(['*', '?']) && !files::is_address(&path.to_string_lossy())
}

/// Whether a name fits: `*` is any text, and `?` is one character.
fn fits(pattern: &[char], name: &[char]) -> bool {
    let (mut p, mut n) = (0, 0);
    // Where to go on if it does not work out: the last `*` takes one character more.
    let mut back = None;
    while n < name.len() {
        match pattern.get(p) {
            Some('*') => {
                back = Some((p, n));
                p += 1;
            }
            Some(c) if *c == '?' || *c == name[n] => {
                p += 1;
                n += 1;
            }
            _ => {
                let Some((star, taken)) = back else { return false };
                back = Some((star, taken + 1));
                (p, n) = (star + 1, taken + 1);
            }
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

/// The files that fit, by name.
pub fn find(path: &Path) -> Vec<PathBuf> {
    let pattern: Vec<char> =
        path.file_name().unwrap_or_default().to_string_lossy().chars().collect();
    let mut names = host::files_beside(path);
    // Like in a shell, hidden files have to be asked for.
    names.retain(|n| n.starts_with('.') == (pattern[0] == '.'));
    names.retain(|n| fits(&pattern, &n.chars().collect::<Vec<_>>()));
    names.sort();
    names.iter().map(|n| path.with_file_name(n)).collect()
}

/// Reads all files that fit, one after the other. Columns go by name. One that a file does not
/// have is missing in its rows.
pub fn read(path: &Path, part: &Part, wish: &Wish) -> Result<Table, String> {
    let found: Vec<PathBuf> =
        find(path).into_iter().filter(|f| cfg!(target_arch = "wasm32") || f.is_file()).collect();
    if found.is_empty() {
        return Err(format!("there is no file that fits {}", path.display()));
    }
    let in_batches = large::is_much(found.iter().map(|f| large::weight(f)).sum());
    let mut schema: Schema = Vec::new();
    // The file that each column was first seen in.
    let mut first: Vec<usize> = Vec::new();
    let mut tables = Vec::new();
    // A look at a Parquet file mostly waits for a single core, so several are opened at once.
    let mut opened: Vec<_> = found.iter().map(|_| OnceLock::new()).collect();
    parallel::queue(if in_batches { found.len() } else { 0 }, parallel::cores(), |i| {
        if Format::of(&found[i]) == Format::Parquet {
            let _ = opened[i].set(large::open(&found[i], part, wish));
        }
    });
    for (i, file) in found.iter().enumerate() {
        let fails = |e: String| format!("{}: {e}", name(file));
        let table = match in_batches && large::can_batch(file) {
            true => opened[i].take().unwrap_or_else(|| large::open(file, part, wish)),
            false => files::read_for(file, part, wish),
        };
        let table = table.map_err(fails)?;
        for new in table.schema.iter() {
            let Some(c) = schema.iter().position(|f| f.name == new.name) else {
                // The files before do not have it.
                let before: usize = tables.iter().map(|t: &Arc<Table>| t.rows).sum();
                let seen = new.seen.map(|(missing, rows)| (missing + before, rows + before));
                let ty = Ty { maybe: new.ty.maybe || i > 0, ..new.ty };
                schema.push(Field { ty, seen, ..new.clone() });
                first.push(i);
                continue;
            };
            let old = &mut schema[c];
            let is_empty = |f: &Field| f.seen.is_some_and(|(missing, rows)| missing == rows);
            old.ty.base = match (old.ty.base, new.ty.base) {
                (a, b) if a == b => a,
                // Without any value, the type says nothing.
                (_, b) if is_empty(old) => b,
                (a, _) if is_empty(new) => a,
                (Base::Int, Base::Float) | (Base::Float, Base::Int) => Base::Float,
                (Base::Date, Base::Time) | (Base::Time, Base::Date) => Base::Time,
                (a, b) => {
                    let want = wish.types.iter().find(|w| w.name == new.name);
                    for (table, file) in [(&*tables[first[c]], &found[first[c]]), (&table, file)] {
                        let column = table.schema.iter().position(|f| f.name == new.name).unwrap();
                        if let Some(Problem::Text(row, text, _)) =
                            want.and_then(|want| typed::problem(table, column, want))
                        {
                            return Err(format!(
                                "`{}` should be {}, but {} of {} it is {}",
                                new.name,
                                want.unwrap().ty.sure(),
                                typed::place(file, part, row),
                                name(file),
                                quote(&text)
                            ));
                        }
                    }
                    let text = [&found[first[c]], file].iter().all(|f| {
                        let plain = files::gzip_name(f).ok().flatten().unwrap_or(f);
                        Format::of(plain) == Format::Csv
                    });
                    let tip = match text {
                        true => {
                            format!("; `with {}: str` after the name reads all as text", new.name)
                        }
                        false => String::new(),
                    };
                    return Err(format!(
                        "`{}` is {} in {}, but {} in {}{tip}",
                        new.name,
                        Ty::new(a, false),
                        name(&found[first[c]]),
                        Ty::new(b, false),
                        name(file)
                    ));
                }
            };
            old.ty.maybe |= new.ty.maybe;
            old.seen = old.seen.zip(new.seen).map(|(a, b)| (a.0 + b.0, a.1 + b.1));
        }
        for old in schema.iter_mut().filter(|f| table.schema.iter().all(|n| n.name != f.name)) {
            old.ty.maybe = true;
            old.seen = old.seen.map(|(missing, rows)| (missing + table.rows, rows + table.rows));
        }
        tables.push(Arc::new(table));
    }
    let rows = tables.iter().map(|t| t.rows).sum();
    let pieces: Vec<Piece> = tables
        .into_iter()
        .map(|table| {
            let place = |f: &Field| table.schema.iter().position(|n| n.name == f.name);
            let from = schema.iter().map(place).collect();
            Piece { table, from }
        })
        .collect();
    let schema = Arc::new(schema);
    if in_batches {
        let large = Some(Arc::new(Large::Pieces(pieces)));
        return Ok(Table { schema, columns: vec![], rows, large });
    }
    let needed = vec![true; schema.len()];
    let mut columns: Vec<Vec<Column>> = vec![Vec::new(); schema.len()];
    for piece in pieces {
        let part = piece.fit(&piece.table, &schema, &needed);
        columns.iter_mut().zip(part.columns).for_each(|(all, c)| all.push(c));
    }
    let join = |(parts, field): (Vec<Column>, &Field)| Column::join(parts, field.ty.base);
    let columns = columns.into_iter().zip(&*schema).map(join).collect();
    Ok(Table { schema, columns, rows, large: None })
}

fn name(file: &Path) -> String {
    file.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

impl Piece {
    pub fn note(&self, notes: &mut kept::Notes) {
        notes.schema(&self.table.schema);
        notes.number(self.table.rows as i64);
        self.table.large.iter().for_each(|l| l.note(notes));
        notes.number(self.from.len() as i64);
        self.from.iter().for_each(|f| notes.number(f.map_or(-1, |i| i as i64)));
    }

    pub fn from_notes(notes: &mut kept::Reading) -> Option<Piece> {
        let (schema, rows) = (Arc::new(notes.schema()?), notes.size()?);
        let large = Some(Arc::new(Large::from_notes(notes)?));
        let count = notes.size()?;
        let from = (0..count).map(|_| Some(usize::try_from(notes.number()?).ok()));
        let from = from.collect::<Option<_>>()?;
        Some(Piece { table: Arc::new(Table { schema, columns: vec![], rows, large }), from })
    }

    /// A table as it is.
    pub fn whole(table: Arc<Table>) -> Piece {
        let from = (0..table.schema.len()).map(Some).collect();
        Piece { table, from }
    }

    /// Which columns of this file are needed, if these are needed of the whole.
    pub fn needed(&self, of_all: &[bool]) -> Vec<bool> {
        let mut out = vec![false; self.table.schema.len()];
        for (from, needed) in self.from.iter().zip(of_all) {
            if let Some(i) = from {
                out[*i] = *needed;
            }
        }
        out
    }

    /// What is known about a column of the whole in a part of this file, if `seen` knows it for the
    /// columns of this file.
    pub fn seen(&self, column: usize, schema: &Schema, seen: &dyn Fn(usize) -> Seen) -> Seen {
        let Some(from) = self.from[column] else { return Seen::Nothing };
        let (base, to) = (self.table.schema[from].ty.base, schema[column].ty.base);
        match seen(from) {
            Seen::Between(..)
                if base != to
                    && !matches!(
                        (base, to),
                        (Base::Int, Base::Float) | (Base::Date, Base::Time)
                    ) =>
            {
                Seen::Unknown
            }
            Seen::Between(low, high) => Seen::Between(lift(low, base, to), lift(high, base, to)),
            seen => seen,
        }
    }

    /// Some rows of this file with the columns and types of the whole.
    pub fn fit(&self, rows: &Table, schema: &Arc<Schema>, needed: &[bool]) -> Table {
        let column = |((to, from), needed): ((&Field, &Option<usize>), &bool)| -> Column {
            if !needed {
                return Column::default();
            }
            let nothing = match to.ty.base {
                Base::Float => f64::NAN.to_bits() as i64,
                _ => MISSING,
            };
            let Some(from) = *from else { return vec![nothing; rows.rows].into() };
            let (values, base) = (&rows.columns[from], rows.schema[from].ty.base);
            let change = |f: &dyn Fn(i64) -> i64| {
                let one = |v: &i64| if base.is_missing(*v) { nothing } else { f(*v) };
                values.iter().map(one).collect()
            };
            match (base, to.ty.base) {
                (a, b) if a == b => values.clone(),
                (Base::Int, Base::Float) => change(&|v| (v as f64).to_bits() as i64),
                (Base::Date, Base::Time) => change(&|v| v * DAY),
                // Only if there is no value.
                _ => change(&|_| nothing),
            }
        };
        let columns = schema.iter().zip(&self.from).zip(needed).map(column).collect();
        Table { schema: schema.clone(), columns, rows: rows.rows, large: None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_fit_patterns() {
        let fits =
            |p: &str, n: &str| fits(&p.chars().collect::<Vec<_>>(), &n.chars().collect::<Vec<_>>());
        for (pattern, name) in
            [("*", "a"), ("a*.csv", "a-1.csv"), ("*a*b", "xaab"), ("?.csv", "ç.csv"), ("a*", "a")]
        {
            assert!(fits(pattern, name), "{pattern} {name}");
        }
        for (pattern, name) in
            [("a*.csv", "b.csv"), ("?", ""), ("*.csv", "a.csv.gz"), ("a?", "abc")]
        {
            assert!(!fits(pattern, name), "{pattern} {name}");
        }
    }
}
