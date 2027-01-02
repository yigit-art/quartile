//! Types that a script gives to columns: `load "sales.csv" with price: float`. Also finds the cells
//! that keep a column from having the type that one would expect.
use crate::ast::Part;
use crate::csv;
use crate::encoding;
use crate::files::{self, Format};
use crate::forms::{self, Form};
use crate::host;
use crate::large::{Large, each_batch};
use crate::many::{self, Piece};
use crate::skip::Skip;
use crate::table::{Table, value_text};
use crate::text;
use crate::types::*;
use std::path::Path;
use std::sync::Arc;

/// What a script says about a column.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Wanted {
    pub name: String,
    pub ty: Ty,
    /// How its values are written.
    pub form: Option<Form>,
}

impl Wanted {
    fn reads(&self, text: &str) -> bool {
        match &self.form {
            Some(form) => form.value(text).is_some(),
            None => csv::reads_as(self.ty.base, text),
        }
    }
}

/// Reads the text columns whose values are written in another way, if all of them fit.
pub fn read_forms(mut table: Table, types: &[Wanted]) -> Table {
    for wanted in types {
        let column = table.schema.iter().position(|f| f.name == wanted.name);
        let (Some(c), Some(form), None) = (column, &wanted.form, &table.large) else { continue };
        if table.schema[c].ty.base != Base::Str {
            continue;
        }
        let missing = wanted.ty.base.missing();
        let read = |v: i64| if v == MISSING { Some(missing) } else { form.value(text::get(v)) };
        if let Some(values) = table.columns[c].iter().map(|v| read(*v)).collect::<Option<Vec<_>>>()
        {
            table.columns[c] = values.into();
            Arc::make_mut(&mut table.schema)[c].ty.base = wanted.ty.base;
        }
    }
    table
}

/// The usual ways to write numbers or dates that fit all values of a text column, with a value and
/// what it would be.
pub fn forms(table: &Table, column: usize, base: Base) -> Vec<(Form, String, String)> {
    let mut found = Vec::new();
    let mut left = forms::usual(base);
    let needed: Vec<bool> = (0..table.schema.len()).map(|i| i == column).collect();
    let mut example = None;
    each_batch(table, &needed, Skip::NOTHING, &mut |batch| {
        for v in batch.columns[column].iter().filter(|v| **v != MISSING) {
            let text = text::get(*v);
            left.retain(|form| form.value(text).is_some());
            example.get_or_insert_with(|| text.to_string());
            if left.is_empty() {
                return false;
            }
        }
        true
    });
    if let Some(example) = example {
        for form in left {
            let value = value_text(base, form.value(&example).unwrap());
            if !found.iter().any(|(_, _, v)| *v == value) {
                found.push((form, example.clone(), value));
            }
        }
    }
    found
}

/// Why a column cannot have a type.
pub enum Problem {
    /// Its type in the file, which is not text.
    Type(Ty),
    /// The first row with a text that is not of the type, that text, and how many there are.
    Text(usize, String, usize),
    /// The first row without a value, and how many there are.
    Missing(usize, usize),
}

/// The first row for which a value is `wrong`, that value, and how many there are.
fn find(table: &Table, column: usize, wrong: impl Fn(i64) -> bool) -> Option<(usize, i64, usize)> {
    let needed: Vec<bool> = (0..table.schema.len()).map(|i| i == column).collect();
    let (mut found, mut before): (Option<(usize, i64, usize)>, usize) = (None, 0);
    each_batch(table, &needed, Skip::NOTHING, &mut |batch| {
        for (row, v) in batch.columns[column].iter().enumerate().filter(|(_, v)| wrong(**v)) {
            found.get_or_insert((before + row, *v, 0)).2 += 1;
        }
        before += batch.rows;
        true
    });
    found
}

/// Why a column does not fit, if it does not.
pub fn problem(table: &Table, column: usize, wanted: &Wanted) -> Option<Problem> {
    let want = wanted.ty;
    let field = &table.schema[column];
    let have = field.ty;
    let is_empty = field.seen.is_some_and(|(missing, rows)| missing == rows);
    if !have.base.fits(want.base) && !is_empty {
        let wrong = |v: i64| v != MISSING && !wanted.reads(text::get(v));
        return Some(match have.base == Base::Str {
            true => match find(table, column, wrong) {
                Some((row, v, n)) => Problem::Text(row, value_text(Base::Str, v), n),
                None => Problem::Type(have),
            },
            false => Problem::Type(have),
        });
    }
    if have.maybe && !want.maybe {
        let (row, _, n) = find(table, column, |v| have.base.is_missing(v))?;
        return Some(Problem::Missing(row, n));
    }
    None
}

/// Gives columns the types that the script says, or returns the first of these that does not fit.
pub fn apply(table: Table, types: &[(usize, &Wanted)]) -> Result<Table, (usize, Problem)> {
    for (column, want) in types {
        if let Some(problem) = problem(&table, *column, want) {
            return Err((*column, problem));
        }
    }
    let mut schema = Schema::clone(&table.schema);
    let mut changes = false;
    for (column, want) in types {
        changes |= schema[*column].ty.base != want.ty.base;
        schema[*column].ty = want.ty;
    }
    let schema = Arc::new(schema);
    if !changes {
        return Ok(Table { schema, ..table });
    }
    let (rows, is_large) = (table.rows, table.large.is_some());
    let piece = Piece::whole(Arc::new(table));
    if is_large {
        let large = Some(Arc::new(Large::Pieces(vec![piece])));
        return Ok(Table { schema, columns: vec![], rows, large });
    }
    let needed = vec![true; schema.len()];
    Ok(piece.fit(&piece.table, &schema, &needed))
}

/// Where a row is, such as `on line 7`.
pub fn place(path: &Path, part: &Part, row: usize) -> String {
    if many::is_pattern(path) {
        let mut before = 0;
        for file in many::find(path) {
            let rows = match files::read(&file, part) {
                Ok(table) => table.rows,
                Err(_) => break,
            };
            if row < before + rows {
                let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
                return format!("{} of {name}", place(&file, part, row - before));
            }
            before += rows;
        }
    }
    let is_csv = Format::of(path) == Format::Csv && !many::is_pattern(path);
    let plain = is_csv && matches!(files::gzip_name(path), Ok(None));
    let small = std::fs::metadata(path).is_ok_and(|m| m.len() < 1 << 30);
    let plain = plain && (small || cfg!(target_arch = "wasm32"));
    let line = match plain && !files::is_address(&path.to_string_lossy()) {
        true => host::read_file(path).ok().and_then(|b| {
            csv::line_of_row(&encoding::text(b, part).ok()?, csv::separator(path), row)
        }),
        false => None,
    };
    match line {
        Some(line) => format!("on line {line}"),
        None => format!("in row {}", row + 1),
    }
}

/// If a text column holds mostly numbers or dates: what these are, the first row with something
/// else, that text, and how many of how many there are.
pub fn mostly(table: &Table, column: usize) -> Option<(&'static str, usize, String, usize, usize)> {
    // A look at a very large file would take too long for a hint.
    if table.rows > 50_000_000 || table.schema[column].ty.base != Base::Str {
        return None;
    }
    let present = table.schema[column].seen.map(|(missing, rows)| rows - missing)?;
    for (base, what) in [(Base::Float, "a number"), (Base::Date, "a date")] {
        let wrong = |v: i64| v != MISSING && !csv::reads_as(base, text::get(v));
        if let Some((row, v, n)) = find(table, column, wrong)
            && n * 2 < present
        {
            return Some((what, row, text::get(v).to_string(), n, present));
        }
    }
    None
}
