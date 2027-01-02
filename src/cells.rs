//! Building tables from formats in which every cell has a type of its own.
use crate::csv;
use crate::date;
use crate::table::{Table, float_text};
use crate::text;
use crate::types::*;
use std::sync::Arc;

#[derive(Clone, Copy, Debug)]
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub enum Cell {
    Missing,
    Int(i64),
    Float(f64),
    Bool(bool),
    Date(i64),
    Time(i64),
    /// The number of a text.
    Text(i64),
}

impl Cell {
    pub fn text(s: &str) -> Cell {
        Cell::Text(text::intern(s))
    }

    fn base(self) -> Option<Base> {
        Some(match self {
            Cell::Missing => return None,
            Cell::Int(_) => Base::Int,
            Cell::Float(_) => Base::Float,
            Cell::Bool(_) => Base::Bool,
            Cell::Date(_) => Base::Date,
            Cell::Time(_) => Base::Time,
            Cell::Text(_) => Base::Str,
        })
    }

    fn raw(self, base: Base) -> i64 {
        let float = |v: f64| (v + 0.0).to_bits() as i64;
        match (self, base) {
            (Cell::Missing, _) => base.missing(),
            (Cell::Text(id), Base::Date) => date::parse(text::get(id)).unwrap(),
            (Cell::Text(id), Base::Time) => date::parse_time(text::get(id)).unwrap(),
            (Cell::Text(id), Base::Float) => float(csv::to_float(text::get(id)).unwrap()),
            (Cell::Text(id), _) => id,
            (Cell::Int(v), Base::Float) => float(v as f64),
            (Cell::Int(v), Base::Str) => text::intern(&v.to_string()),
            (Cell::Float(v), Base::Str) => text::intern(&float_text(v)),
            (Cell::Bool(v), Base::Str) => text::intern(&v.to_string()),
            (Cell::Date(v), Base::Time) => v * date::DAY,
            (Cell::Time(v), Base::Str) => text::intern(&date::time_text(v)),
            (Cell::Date(v), Base::Str) => text::intern(&date::text(v)),
            (Cell::Int(v) | Cell::Date(v) | Cell::Time(v), _) => v,
            (Cell::Float(v), _) => float(v),
            (Cell::Bool(v), _) => v as i64,
        }
    }
}

/// The type that holds every cell.
fn common(cells: &[Cell]) -> Base {
    let base =
        cells.iter().filter_map(|c| c.base()).reduce(|a, b| csv::common(Some(a), Some(b)).unwrap());
    let is_date = |c: &Cell| match c {
        Cell::Text(id) => date::parse(text::get(*id)).is_some(),
        c => matches!(c, Cell::Missing | Cell::Date(_)),
    };
    let is_time = |c: &Cell| match c {
        Cell::Text(id) => date::parse_time(text::get(*id)).is_some(),
        c => matches!(c, Cell::Missing | Cell::Date(_) | Cell::Time(_)),
    };
    // Excel has no such number, so it is saved as a text.
    let is_float = |c: &Cell| match c {
        Cell::Text(id) => matches!(text::get(*id), "inf" | "-inf"),
        c => matches!(c, Cell::Missing | Cell::Int(_) | Cell::Float(_)),
    };
    match base {
        Some(Base::Str) if cells.iter().all(is_float) => Base::Float,
        Some(Base::Str) if cells.iter().all(is_date) => Base::Date,
        Some(Base::Str) if cells.iter().all(is_time) => Base::Time,
        base => base.unwrap_or(Base::Str),
    }
}

/// Columns that are all `rows` long.
pub fn table(columns: Vec<(String, Vec<Cell>)>, rows: usize) -> Table {
    let (mut schema, mut all) = (Vec::new(), Vec::new());
    for (name, cells) in columns {
        let base = common(&cells);
        let missing = cells.iter().filter(|c| matches!(c, Cell::Missing)).count();
        let ty = Ty::new(base, missing > 0);
        schema.push(Field { name, ty, seen: Some((missing, rows)), origin: None, made: 0 });
        all.push(crate::table::Column::packed(cells.iter().map(|c| c.raw(base)).collect(), base));
    }
    Table { schema: Arc::new(schema), columns: all, rows, large: None }
}
