//! Types that a script gives to columns: `load "sales.csv" with price: float`. Also finds the cells
//! that keep a column from having the type that one would expect.
use crate::csv;
use crate::files::{self, Format};
use crate::host;
use crate::large::{Large, each_batch};
use crate::many::{self, Piece};
use crate::skip::Skip;
use crate::table::{Table, value_text};
use crate::text;
use crate::types::*;
use std::path::Path;
use std::sync::Arc;

/// Why a column cannot have a type.
pub enum Problem {
    /// Its type in the file, which is not text.
    Type(Ty),
    /// The first row with a text that is not of the type, that text, and how many there are.
    Text(usize, String, usize),
    /// The first row without a value, and how many there are.
    Missing(usize, usize),
}

fn reads_as(base: Base, text: &str) -> bool {
    csv::reads_as(base, text)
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
pub fn problem(table: &Table, column: usize, want: Ty) -> Option<Problem> {
    let field = &table.schema[column];
    let have = field.ty;
    let is_empty = field.seen.is_some_and(|(missing, rows)| missing == rows);
    if !have.base.fits(want.base) && !is_empty {
        let wrong = |v: i64| v != MISSING && !reads_as(want.base, text::get(v));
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
pub fn apply(table: Table, types: &[(usize, Ty)]) -> Result<Table, (usize, Problem)> {
    for (column, want) in types {
        if let Some(problem) = problem(&table, *column, *want) {
            return Err((*column, problem));
        }
    }
    let mut schema = Schema::clone(&table.schema);
    let mut changes = false;
    for (column, want) in types {
        changes |= schema[*column].ty.base != want.base;
        schema[*column].ty = *want;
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
pub fn place(path: &Path, row: usize) -> String {
    if many::is_pattern(path) {
        let mut before = 0;
        for file in many::find(path) {
            let rows = match files::read(&file, &crate::ast::Part::Only) {
                Ok(table) => table.rows,
                Err(_) => break,
            };
            if row < before + rows {
                let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
                return format!("{} of {name}", place(&file, row - before));
            }
            before += rows;
        }
    }
    let is_csv = Format::of(path) == Format::Csv && !many::is_pattern(path);
    let plain = is_csv && matches!(files::gzip_name(path), Ok(None));
    let small = std::fs::metadata(path).is_ok_and(|m| m.len() < 1 << 30);
    let plain = plain && (small || cfg!(target_arch = "wasm32"));
    let line = match plain && !files::is_address(&path.to_string_lossy()) {
        true => host::read_file(path)
            .ok()
            .and_then(|b| csv::line_of_row(&String::from_utf8(b).ok()?, csv::separator(path), row)),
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
        let wrong = |v: i64| v != MISSING && !reads_as(base, text::get(v));
        if let Some((row, v, n)) = find(table, column, wrong)
            && n * 2 < present
        {
            return Some((what, row, text::get(v).to_string(), n, present));
        }
    }
    None
}
