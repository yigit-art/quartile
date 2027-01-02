//! The `window` step: values that depend on other rows, such as running
//! totals. Every row stays, and rows count in the order of the table.
use crate::engine::{aggregate_column, check_size};
use crate::host::stop;
use crate::import;
use crate::ir::AggCall;
use crate::keys::{NONE, group_ids, scatter};
use crate::parallel::{self, Cells};
use crate::sort;
use crate::table::{Column, Table};
use crate::types::*;
use std::ops::Range;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fold {
    Sum,
    Mean,
    Min,
    Max,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    RowNumber,
    Rank,
    Previous,
    Next,
    Change,
    Running(Fold),
    Moving(Fold),
}

pub struct Window {
    pub name: &'static str,
    pub kind: Kind,
    /// How it is used.
    pub form: &'static str,
    pub about: &'static str,
}

const fn window(name: &'static str, kind: Kind, form: &'static str, about: &'static str) -> Window {
    Window { name, kind, form, about }
}

pub const WINDOWS: &[Window] = &[
    window("row_number", Kind::RowNumber, "row_number()", "1 for the first row, 2 for the next."),
    window(
        "rank",
        Kind::Rank,
        "rank(price)",
        "The place by size, 1 for the smallest; equal values share a place. `rank(-price)` starts from the largest.",
    ),
    window(
        "previous",
        Kind::Previous,
        "previous(price)",
        "The value one row earlier; `previous(price, 7)` goes 7 rows back. Missing if there is no such row.",
    ),
    window(
        "next",
        Kind::Next,
        "next(price)",
        "The value one row later, or some rows later with `next(price, 7)`. Missing if there is no such row.",
    ),
    window(
        "change",
        Kind::Change,
        "change(price)",
        "The value minus the previous one, or the one some rows earlier with `change(price, 7)`.",
    ),
    window(
        "running_sum",
        Kind::Running(Fold::Sum),
        "running_sum(price)",
        "The sum up to this row.",
    ),
    window(
        "running_mean",
        Kind::Running(Fold::Mean),
        "running_mean(price)",
        "The average up to this row.",
    ),
    window(
        "running_min",
        Kind::Running(Fold::Min),
        "running_min(price)",
        "The smallest value up to this row.",
    ),
    window(
        "running_max",
        Kind::Running(Fold::Max),
        "running_max(price)",
        "The largest value up to this row.",
    ),
    window(
        "moving_sum",
        Kind::Moving(Fold::Sum),
        "moving_sum(price, 7)",
        "The sum of this row and the 6 before it. Missing until there are 7 rows.",
    ),
    window(
        "moving_mean",
        Kind::Moving(Fold::Mean),
        "moving_mean(price, 7)",
        "The average of this row and the 6 before it. Missing until there are 7 rows.",
    ),
    window(
        "moving_min",
        Kind::Moving(Fold::Min),
        "moving_min(price, 7)",
        "The smallest of this row and the 6 before it. Missing until there are 7 rows.",
    ),
    window(
        "moving_max",
        Kind::Moving(Fold::Max),
        "moving_max(price, 7)",
        "The largest of this row and the 6 before it. Missing until there are 7 rows.",
    ),
];

pub fn find(name: &str) -> Option<&'static Window> {
    WINDOWS.iter().find(|w| w.name == name)
}

/// A new column of a `window` step.
pub enum WindowCall {
    /// An ordinary aggregate, which gives every row of a group the same value.
    Aggregate(AggCall),
    /// `rows` is the captured number of rows, if it was given.
    Window { window: &'static Window, input: Option<usize>, rows: Option<usize> },
}

/// The rows of each group, one group after the other.
struct Groups {
    /// `None` if that is how the rows are already.
    order: Option<Vec<u32>>,
    starts: Vec<usize>,
}

/// The columns of the table that `schema` names, followed by the new ones.
/// Also returns the number of groups.
pub fn run(
    table: &Table,
    keys: &[usize],
    calls: &[WindowCall],
    schema: Arc<Schema>,
    capture: impl Fn(usize) -> i64,
    line: usize,
) -> (Table, usize) {
    check_size(table.rows);
    let rows = table.rows;
    let kept = schema.len() - calls.len();
    let mut columns = table.columns[..kept].to_vec();
    let (ids, count) = if keys.is_empty() {
        (vec![0; rows], rows.min(1))
    } else {
        let keys: Vec<Column> = keys.iter().map(|k| table.columns[*k].clone()).collect();
        let (ids, first) = group_ids(&keys, rows);
        (ids, first.len())
    };
    let groups = if count <= 1 {
        Groups { order: None, starts: if count == 0 { vec![0] } else { vec![0, rows] } }
    } else {
        // Each part counts all groups, which is too much if there are many.
        let parts = if count > rows / 16 { 1 } else { parallel::parts(rows) };
        let (order, starts) = scatter(rows, count, parts, |row| (ids[row] as usize, row as u32));
        Groups { order: Some(order), starts }
    };
    for call in calls {
        columns.push(Column::from(match call {
            WindowCall::Aggregate(_) if rows == 0 => Vec::new(),
            WindowCall::Aggregate(agg) => {
                let values = aggregate_column(table, agg, &ids, count, line);
                parallel::fill(rows, |row| values[ids[row] as usize])
            }
            WindowCall::Window { window, input, rows: n } => {
                let n = n.map_or(1, &capture);
                if n < 1 {
                    stop(&format!(
                        "`{}` on {} needs a number of rows from 1 up, but got {n}",
                        window.name,
                        import::at(line)
                    ));
                }
                let input =
                    input.map(|i| (table.columns[i].values().all(), table.schema[i].ty.base));
                let input = input.as_ref().map(|(values, base)| (&values[..], *base));
                let n = usize::try_from(n).unwrap_or(usize::MAX);
                groups.column(rows, input, window, n, line)
            }
        }));
    }
    (Table { schema, columns, rows, large: None }, count)
}

impl Groups {
    fn column(
        &self,
        rows: usize,
        input: Option<(&[i64], Base)>,
        window: &Window,
        n: usize,
        line: usize,
    ) -> Vec<i64> {
        let Some(input) = input else {
            return self.each(rows, &[], |_, out| {
                out.iter_mut().zip(1..).for_each(|(o, i)| *o = i);
            });
        };
        let (column, base) = input;
        match (window.kind, base) {
            (Kind::Rank, _) => self.rank(rows, column, base),
            (Kind::Previous, _) => self.each(rows, column, |v, out| {
                let n = n.min(v.len());
                out[..n].fill(base.missing());
                out[n..].copy_from_slice(&v[..v.len() - n]);
            }),
            (Kind::Next, _) => self.each(rows, column, |v, out| {
                let left = v.len().saturating_sub(n);
                out[..left].copy_from_slice(&v[v.len() - left..]);
                out[left..].fill(base.missing());
            }),
            (Kind::Change, Base::Float) => self.each(rows, column, |v, out| {
                change(v, out, n, base, |a, b| bits(float(a) - float(b)))
            }),
            (Kind::Change, _) => self.each(rows, column, |v, out| {
                change(v, out, n, base, |a, b| {
                    let change = a.checked_sub(b).filter(|v| *v != MISSING);
                    change.unwrap_or_else(|| too_large(window, line))
                })
            }),
            (Kind::Running(fold) | Kind::Moving(fold), base) => {
                let moving = matches!(window.kind, Kind::Moving(_)).then_some(n);
                match (fold, base) {
                    (Fold::Mean, _) => self.fold(rows, input, moving, float, |a, b| a + b, mean),
                    (Fold::Sum, Base::Float) => {
                        self.fold(rows, input, moving, float, |a, b| a + b, |v, _| bits(v))
                    }
                    (Fold::Sum, _) => self.fold(
                        rows,
                        input,
                        moving,
                        |v| v as i128,
                        |a, b| a + b,
                        |v, _| {
                            let sum = i64::try_from(v).ok().filter(|v| *v != MISSING);
                            sum.unwrap_or_else(|| too_large(window, line))
                        },
                    ),
                    (Fold::Min, Base::Float) => {
                        self.fold(rows, input, moving, float, least, |v, _| bits(v))
                    }
                    (Fold::Max, Base::Float) => {
                        self.fold(rows, input, moving, float, |a, b| -least(-a, -b), |v, _| bits(v))
                    }
                    (Fold::Min, _) => self.fold(rows, input, moving, |v| v, i64::min, |v, _| v),
                    (Fold::Max, _) => self.fold(rows, input, moving, |v| v, i64::max, |v, _| v),
                }
            }
            (Kind::RowNumber, _) => unreachable!(),
        }
    }

    /// Combines values from the first row on, or those of the last `moving` rows.
    fn fold<T: Copy + Send + Sync>(
        &self,
        rows: usize,
        (column, base): (&[i64], Base),
        moving: Option<usize>,
        read: impl Fn(i64) -> T + Sync,
        join: impl Fn(T, T) -> T + Sync,
        write: impl Fn(T, usize) -> i64 + Sync,
    ) -> Vec<i64> {
        self.each(rows, column, |v, out| {
            let Some(n) = moving else {
                let mut all = read(v[0]);
                out[0] = write(all, 1);
                for i in 1..v.len() {
                    all = join(all, read(v[i]));
                    out[i] = write(all, i + 1);
                }
                return;
            };
            let ready = (n - 1).min(v.len());
            out[..ready].fill(base.missing());
            if n > v.len() {
                return;
            }
            // Rows are cut into blocks of `n`. A window is then the end of one
            // block and the start of the next, so nothing is ever subtracted,
            // which keeps sums of floats exact to the last digits.
            let mut ends: Vec<T> = Vec::with_capacity(n);
            for block in (0..v.len()).step_by(n) {
                let values = &v[block..v.len().min(block + n)];
                let mut start = read(values[0]);
                for (i, raw) in values.iter().enumerate() {
                    if i > 0 {
                        start = join(start, read(*raw));
                    }
                    if i + 1 == n {
                        out[block + i] = write(start, n);
                    } else if block > 0 {
                        // `ends[k]` holds the last `k + 1` rows of the block before.
                        out[block + i] = write(join(ends[n - 2 - i], start), n);
                    }
                }
                ends.clear();
                for raw in values.iter().rev() {
                    let v = read(*raw);
                    ends.push(ends.last().map_or(v, |end| join(v, *end)));
                }
            }
        })
    }

    fn rank(&self, rows: usize, column: &[i64], base: Base) -> Vec<i64> {
        let (keys, _) = sort::key(column.into(), base, false);
        if self.order.is_none() {
            let order = sort::sort(&keys, usize::MAX, |_, _| std::cmp::Ordering::Equal);
            let mut out = vec![0; rows];
            places(order.iter().map(|row| (keys[*row as usize], *row)), &mut out);
            return out;
        }
        // SAFETY: both are plain 8-byte numbers.
        let keys = unsafe { std::slice::from_raw_parts(keys.as_ptr() as *const i64, rows) };
        self.each(rows, keys, |v, out| {
            let mut sorted: Vec<(u64, u32)> = v.iter().map(|k| *k as u64).zip(0..).collect();
            sorted.sort_unstable();
            places(sorted.into_iter(), out);
        })
    }

    /// Calls `f` with the values of each group and room for the results.
    fn each(&self, rows: usize, column: &[i64], f: impl Fn(&[i64], &mut [i64]) + Sync) -> Vec<i64> {
        let mut out = vec![0; rows];
        let Some(order) = &self.order else {
            if rows > 0 {
                f(column, &mut out);
            }
            return out;
        };
        let cells = Cells::of(&mut out);
        let parts = parallel::parts(rows);
        let (count, shares) = (self.starts.len() - 1, parts * 8);
        // Shares of about the same number of rows.
        let border = |i: usize| self.starts.partition_point(|s| *s < rows * i / shares).min(count);
        parallel::queue(shares, parts, |i| {
            let (mut values, mut results): (Vec<i64>, Vec<i64>) = (Vec::new(), Vec::new());
            let last = if i + 1 == shares { count } else { border(i + 1) };
            for g in border(i)..last {
                let rows: Range<usize> = self.starts[g]..self.starts[g + 1];
                let rows = &order[rows];
                values.clear();
                if !column.is_empty() {
                    values.extend(rows.iter().map(|row| column[*row as usize]));
                }
                results.clear();
                results.resize(rows.len(), 0);
                f(&values, &mut results);
                // SAFETY: a row is in one group, and a group in one share.
                rows.iter().zip(&results).for_each(|(row, v)| unsafe {
                    cells.set(*row as usize, *v);
                });
            }
        });
        out
    }
}

/// Gives each row its place; equal keys share the first one.
fn places(sorted: impl Iterator<Item = (u64, u32)>, out: &mut [i64]) {
    let mut last = (0, NONE as i64);
    for ((key, row), place) in sorted.zip(1..) {
        if place == 1 || key != last.0 {
            last = (key, place);
        }
        out[row as usize] = last.1;
    }
}

fn change(v: &[i64], out: &mut [i64], n: usize, base: Base, minus: impl Fn(i64, i64) -> i64) {
    let n = n.min(v.len());
    out[..n].fill(base.missing());
    for i in n..v.len() {
        out[i] = minus(v[i], v[i - n]);
    }
}

fn float(raw: i64) -> f64 {
    f64::from_bits(raw as u64)
}

/// A value without an answer leaves the result without one.
fn least(a: f64, b: f64) -> f64 {
    if a.is_nan() || a < b { a } else { b }
}

fn bits(v: f64) -> i64 {
    (v + 0.0).to_bits() as i64
}

fn mean(sum: f64, n: usize) -> i64 {
    bits(sum / n as f64)
}

fn too_large(window: &Window, line: usize) -> ! {
    stop(&format!("a `{}` on {} does not fit in a 64-bit int", window.name, import::at(line)))
}
