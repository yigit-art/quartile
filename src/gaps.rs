//! The step `complete`, which adds the days or months that no row has.
use crate::column::Column;
use crate::date::{self, DAY};
use crate::engine::check_size;
use crate::host::stop;
use crate::import;
use crate::keys::{NONE, group_ids};
use crate::table::{Table, value_text};
use crate::types::*;
use std::sync::Arc;

/// How far the values of `complete` are apart.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Every {
    Micros(i64),
    /// From the first value on, which can be any day.
    Days(i64),
    Months(i64),
}

pub const EVERY: [(&str, Every); 7] = [
    ("minute", Every::Micros(60_000_000)),
    ("hour", Every::Micros(3_600_000_000)),
    ("day", Every::Days(1)),
    ("week", Every::Days(7)),
    ("month", Every::Months(1)),
    ("quarter", Every::Months(3)),
    ("year", Every::Months(12)),
];

impl Every {
    pub fn name(self) -> &'static str {
        EVERY.iter().find(|e| e.1 == self).unwrap().0
    }

    /// The number of a value, counted from any fixed one, if it is one of those that `complete`
    /// makes. Weeks start on the day of `first`.
    fn number(self, v: i64, base: Base, first: i64) -> Option<i64> {
        let of_day = |v: i64| match base {
            Base::Time => (v.rem_euclid(DAY) == 0).then(|| v.div_euclid(DAY)),
            _ => Some(v),
        };
        match self {
            Every::Micros(n) => (v.rem_euclid(n) == 0).then(|| v.div_euclid(n)),
            Every::Days(n) => {
                let days = of_day(v)? - of_day(first)?;
                (days % n == 0).then_some(days / n)
            }
            Every::Months(n) => {
                let (year, month, day) = date::parts(of_day(v)?);
                let months = year * 12 + month - 1;
                (day == 1 && months % n == 0).then_some(months / n)
            }
        }
    }

    /// The value with a number.
    fn value(self, number: i64, base: Base, first: i64) -> i64 {
        let size = if base == Base::Time { DAY } else { 1 };
        match self {
            Every::Micros(n) => number * n,
            Every::Days(n) => first + number * n * size,
            Every::Months(n) => {
                let months = number * n;
                date::from_parts(months.div_euclid(12), months.rem_euclid(12) + 1, 1) * size
            }
        }
    }
}

/// Gives every group of `by` a row for each value between the first and the last one in the table,
/// or in `ends`. Rows come in the order of the groups and then of the values.
pub fn complete(
    table: &Table,
    (column, every): (usize, Every),
    by: &[usize],
    ends: Option<(i64, i64)>,
    schema: Arc<Schema>,
    line: usize,
) -> Table {
    let base = schema[column].ty.base;
    let values: Vec<i64> = table.columns[column].iter().copied().collect();
    let all = || values.iter().copied().chain(ends.into_iter().flat_map(|e| [e.0, e.1]));
    let (Some(first), Some(last)) = (all().min(), all().max()) else {
        return Table { schema, ..table.clone() };
    };
    let number = |v: i64| {
        every.number(v, base, first).unwrap_or_else(|| {
            let name = &schema[column].name;
            let (v, first) = (value_text(base, v), value_text(base, first));
            let why = match every {
                Every::Days(7) => format!("is not some weeks after the first one, {first}"),
                Every::Days(_) => "is not the start of a day".into(),
                _ => format!(
                    "is not the start of {} {}",
                    if every.name() == "hour" { "an" } else { "a" },
                    every.name()
                ),
            };
            stop(&format!("`complete` on {} found {name} = {v}, which {why}", import::at(line)))
        })
    };
    let (low, high) = (number(first), number(last));
    let width = (high - low + 1) as usize;
    let (ids, of_group) = match by {
        [] => (vec![0; table.rows], vec![0]),
        _ => {
            let keys: Vec<Column> = by.iter().map(|c| table.columns[*c].clone()).collect();
            group_ids(&keys, table.rows)
        }
    };
    let places = width.saturating_mul(of_group.len());
    check_size(places.saturating_add(table.rows));

    // Where the rows of each place start. A place without a row gets a new one.
    let place = |row: usize| ids[row] as usize * width + (number(values[row]) - low) as usize;
    let at: Vec<u32> = (0..table.rows).map(|row| place(row) as u32).collect();
    let mut starts = vec![0u32; places + 1];
    at.iter().for_each(|p| starts[*p as usize + 1] += 1);
    for p in 0..places {
        starts[p + 1] = starts[p] + starts[p + 1].max(1);
    }
    let rows = starts[places] as usize;
    let mut next = starts.clone();
    let mut from = vec![NONE; rows];
    for (row, p) in at.iter().enumerate() {
        let to = &mut next[*p as usize];
        from[*to as usize] = row as u32;
        *to += 1;
    }
    // For the columns that say which group and value a new row is for.
    let mut keys = Vec::with_capacity(rows);
    let mut made = Vec::with_capacity(rows);
    for p in 0..places {
        for _ in starts[p]..starts[p + 1] {
            keys.push(of_group[p / width]);
            made.push(every.value(low + (p % width) as i64, base, first));
        }
    }
    let pick = |(i, c): (usize, &Column)| match i {
        _ if c.is_empty() => c.clone(),
        _ if i == column => made.clone().into(),
        _ if by.contains(&i) => c.pick(&keys, schema[i].ty.base.missing()),
        _ => c.pick(&from, schema[i].ty.base.missing()),
    };
    let columns = table.columns.iter().enumerate().map(pick).collect();
    Table { schema: schema.clone(), columns, rows, large: None }
}
