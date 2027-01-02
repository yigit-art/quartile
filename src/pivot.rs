//! The steps `pivot`, which turns values into columns, and `unpivot`, which
//! turns columns into values.
use crate::engine::{aggregate_column, check_size, pick};
use crate::ir::AggCall;
use crate::keys::{NONE, group_ids};
use crate::parallel;
use crate::table::Table;
use crate::text::FastMap;
use crate::types::*;
use std::sync::Arc;

/// Also returns how many rows had one of the values.
pub fn wide(
    table: &Table,
    keys: usize,
    values: &[i64],
    agg: &AggCall,
    schema: Arc<Schema>,
    line: usize,
) -> (Table, usize) {
    check_size(table.rows);
    let places: FastMap<i64, i64> = values.iter().copied().zip(0..).collect();
    let by = &table.columns[keys];
    let mut place = parallel::fill(table.rows, |row| places.get(&by[row]).copied().unwrap_or(-1));
    let mut columns = table.columns.clone();
    if place.contains(&-1) {
        let listed: Vec<u32> = (0..table.rows as u32).filter(|r| place[*r as usize] >= 0).collect();
        columns = pick(&columns, &listed);
        place.retain(|p| *p >= 0);
    }
    let rows = place.len();
    let (ids, first) = group_ids(&columns[..keys], rows);
    // Each cell is a group of its own, so that only those with rows count.
    let row_of: Vec<i64> = parallel::fill(rows, |row| ids[row] as i64);
    let (cells, first_in_cell) = group_ids(&[row_of.into(), place.clone().into()], rows);
    let mut out = pick(&columns[..keys], &first);
    let filtered = Table { schema: table.schema.clone(), columns, rows, large: None };
    let results = aggregate_column(&filtered, agg, &cells, first_in_cell.len(), line);
    let empty = schema.last().unwrap().ty;
    let empty = if empty.maybe { empty.base.missing() } else { 0 };
    let mut made = vec![vec![empty; first.len()]; values.len()];
    for (row, result) in first_in_cell.iter().zip(results) {
        let row = *row as usize;
        made[place[row] as usize][ids[row] as usize] = result;
    }
    out.extend(made.into_iter().map(Into::into));
    (Table { schema, columns: out, rows: first.len(), large: None }, rows)
}

pub fn long(table: &Table, keep: usize, names: &[i64], schema: Arc<Schema>) -> Table {
    let n = names.len();
    let rows = table.rows * n;
    check_size(rows);
    debug_assert!(rows < NONE as usize);
    let from = parallel::fill(rows, |row| (row / n) as u32);
    let mut columns = pick(&table.columns[..keep], &from);
    columns.push(parallel::fill(rows, |row| names[row % n]).into());
    let values: Vec<&[i64]> = table.columns[keep..].iter().map(|c| &c[..]).collect();
    columns.push(parallel::fill(rows, |row| values[row % n][row / n]).into());
    Table { schema, columns, rows, large: None }
}
