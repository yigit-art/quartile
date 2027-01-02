//! The `expect` step, and `expect one` of a join: they stop the script if the data is not as it
//! says. All rows are looked at first, so that the message can say how many are wrong.
use crate::diag::Error;
use crate::engine::check_size;
use crate::import;
use crate::ir::{JoinLook, PlanStep};
use crate::keys::group_ids;
use crate::large;
use crate::large::Groups;
use crate::table::{Column, Table, value_text};
use crate::types::*;
use std::sync::Arc;

/// How many wrong rows a message shows.
const SHOWN: usize = 3;

/// One of the rules of a step.
pub struct Rule {
    /// As it is in the script.
    pub text: String,
    pub kind: RuleKind,
}

pub enum RuleKind {
    /// This column has to be true. The others are what it was calculated from.
    True(usize, Vec<usize>),
    /// No two rows have the same values in these columns.
    Unique(Vec<usize>),
}

/// The values of some columns in a row, such as `city = Lima, day = 2026-01-31`.
fn values(table: &Table, columns: &[usize], row: usize) -> String {
    let one = |c: &usize| {
        let (field, v) = (&table.schema[*c], table.columns[*c][row]);
        let text = match field.ty.base.is_missing(v) {
            true => "missing".into(),
            false => value_text(field.ty.base, v),
        };
        format!("{} = {text}", field.name)
    };
    columns.iter().map(one).collect::<Vec<_>>().join(", ")
}

/// What is known about a rule after some rows.
#[derive(Default)]
struct Found {
    wrong: usize,
    examples: Vec<String>,
    /// The values so far of a rule about all rows together.
    groups: Option<Groups<'static>>,
}

/// An `expect` step at work.
pub struct Check<'a> {
    rules: &'a [Rule],
    schema: &'a Arc<Schema>,
    /// Whether the rows are still those of a file or a variable, so that their numbers help.
    numbered: bool,
    found: Vec<Found>,
    rows: usize,
}

impl<'a> Check<'a> {
    pub fn new(step: &'a PlanStep) -> Check<'a> {
        let PlanStep::Expect { rules, schema, numbered, .. } = step else { unreachable!() };
        let found = rules.iter().map(|_| Found::default()).collect();
        Check { rules, schema, numbered: *numbered, found, rows: 0 }
    }

    /// Looks at some rows, and gives them without the columns that are only for the rules. Once a
    /// row is wrong it gives none, because the steps after this one may not be able to use them.
    /// `all` is for a table that is not in pieces.
    pub fn add(&mut self, table: &Table, all: bool) -> Table {
        check_size(table.rows);
        for (rule, found) in self.rules.iter().zip(&mut self.found) {
            match &rule.kind {
                RuleKind::True(column, shown) => {
                    for (row, _) in
                        table.columns[*column].iter().enumerate().filter(|(_, v)| **v == 0)
                    {
                        found.wrong += 1;
                        if found.wrong <= SHOWN {
                            let values = values(table, shown, row);
                            found.examples.push(match (self.numbered, values.is_empty()) {
                                (true, true) => format!("row {}", self.rows + row + 1),
                                (true, false) => format!("row {} ({values})", self.rows + row + 1),
                                _ => values,
                            });
                        }
                    }
                }
                RuleKind::Unique(columns) => {
                    let keys: Vec<Column> =
                        columns.iter().map(|c| table.columns[*c].clone()).collect();
                    if all && group_ids(&keys, table.rows).1.len() == table.rows {
                        continue;
                    }
                    let schema = columns.iter().map(|c| table.schema[*c].clone()).collect();
                    let keys = Table {
                        schema: Arc::new(schema),
                        columns: keys,
                        rows: table.rows,
                        large: None,
                    };
                    found.groups.get_or_insert_with(|| Groups::new(columns.len(), &[])).add(&keys);
                }
            }
        }
        self.rows += table.rows;
        let columns = &table.columns[..self.schema.len()];
        let broken = self.found.iter().any(|f| f.wrong > 0);
        Table {
            schema: self.schema.clone(),
            columns: if broken { vec![Column::default(); columns.len()] } else { columns.to_vec() },
            rows: if broken { 0 } else { table.rows },
            large: None,
        }
    }

    /// The text for `--trace`, or what is wrong.
    pub fn finish(&mut self, line: usize) -> Result<String, String> {
        let mut wrong = Vec::new();
        for (rule, found) in self.rules.iter().zip(&mut self.found) {
            if let (RuleKind::Unique(columns), Some(groups)) = (&rule.kind, found.groups.take()) {
                let schema: Schema = columns.iter().map(|c| self.schema[*c].clone()).collect();
                let (table, counts) = groups.counted(Arc::new(schema));
                let all: Vec<usize> = (0..columns.len()).collect();
                for (row, n) in counts.iter().enumerate().filter(|(_, n)| **n > 1) {
                    found.wrong += 1;
                    if found.wrong <= SHOWN {
                        found.examples.push(format!("{} ({n} rows)", values(&table, &all, row)));
                    }
                }
            }
            if found.wrong == 0 {
                continue;
            }
            let more = if found.wrong > found.examples.len() { ", ..." } else { "" };
            let what = match rule.kind {
                RuleKind::True(..) => format!("is false for {} of {} rows", found.wrong, self.rows),
                RuleKind::Unique(_) => "is false".into(),
            };
            let examples = found.examples.join(", ");
            let examples =
                if examples.is_empty() { examples } else { format!(": {examples}{more}") };
            wrong.push(format!("\n  `{}` {what}{examples}", rule.text));
        }
        if wrong.is_empty() {
            return Ok(format!("expect: all {} rows are fine", self.rows));
        }
        Err(format!("the data is not as `expect` on {} says{}", import::at(line), wrong.concat()))
    }
}

/// How the rows of a join found others.
#[derive(Default)]
pub struct Matches {
    pub rows: usize,
    pub unmatched: usize,
    /// How many found more than one.
    pub repeated: usize,
    /// The first of both for `expect one`.
    pub no: Vec<String>,
    pub several: Vec<String>,
}

impl Matches {
    /// Keeps a few rows that `expect one` is about.
    pub fn example(&mut self, left: &Table, on: &[usize], row: usize, several: bool) {
        let list = if several { &mut self.several } else { &mut self.no };
        let text = values(left, on, row);
        if list.len() < SHOWN && !list.contains(&text) {
            list.push(text);
        }
    }

    pub fn add(&mut self, other: Matches) {
        self.rows += other.rows;
        self.unmatched += other.unmatched;
        self.repeated += other.repeated;
        for (all, new) in [(&mut self.no, other.no), (&mut self.several, other.several)] {
            for text in new {
                if all.len() < SHOWN && !all.contains(&text) {
                    all.push(text);
                }
            }
        }
    }

    /// Whether `expect one` is broken. What a left join does not find is fine.
    pub fn broken(&self, left_join: bool) -> bool {
        self.repeated > 0 || self.unmatched > 0 && !left_join
    }

    pub fn message(&self, label: &str, left_join: bool, line: usize) -> String {
        let label = label.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut out = format!("the data is not as `{label}` on {} says", import::at(line));
        let parts = [
            (self.repeated, "several matches", &self.several),
            (if left_join { 0 } else { self.unmatched }, "no match", &self.no),
        ];
        for (n, what, examples) in parts {
            if n > 0 {
                let examples = examples.join("; ");
                out += &format!("\n  {what} for {n} of {} rows, such as {examples}", self.rows);
            }
        }
        out
    }
}

/// Says that a join gives more rows than it got, if that can be seen from the files.
pub fn note_on(join: &JoinLook, tables: &[Arc<Table>]) -> Option<Error> {
    // The rows that come first with their values, and how many rows there are.
    let first = |columns: &[(usize, usize)]| {
        let table = &tables[columns[0].0];
        let table = large::at_hand(table, || vec![true; table.schema.len()]);
        let same = columns.iter().all(|c| c.0 == columns[0].0);
        if !same || table.large.is_some() || table.rows > u32::MAX as usize {
            return None;
        }
        let keys: Vec<Column> = columns.iter().map(|c| table.columns[c.1].clone()).collect();
        Some((group_ids(&keys, table.rows), table))
    };
    let ((ids, firsts), table) = first(&join.right)?;
    if firsts.len() == table.rows {
        return None;
    }
    // One row on the left for many on the right is what a join is often for.
    let left: Option<Vec<_>> = join.left.iter().copied().collect();
    if let Some(((_, firsts), table)) = left.and_then(|l| first(&l))
        && firsts.len() == table.rows
    {
        return None;
    }
    let again = (0..table.rows).find(|row| firsts[ids[*row] as usize] as usize != *row)?;
    let columns: Vec<usize> = join.right.iter().map(|c| c.1).collect();
    Some(Error {
        message: format!(
            "several rows of `{}` have {}, and a row that matches them becomes several",
            join.table,
            values(&table, &columns, again)
        ),
        span: join.span,
        help: Some(
            "if each should match one row, add `expect one` to stop when it does not".into(),
        ),
        notes: Vec::new(),
    })
}
