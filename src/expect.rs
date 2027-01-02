//! The `expect` step, and `expect one` of a join: they stop the script if the data is not as it
//! says. All rows are looked at first, so that the message can say how many are wrong.
use crate::ast::Promise;
use crate::diag::Error;
use crate::engine::check_size;
use crate::files;
use crate::host::{note, stop};
use crate::import;
use crate::ir::{JoinLook, Plan, PlanStep};
use crate::keys::{NONE, group_ids, matches, number};
use crate::large;
use crate::large::{Collected, Groups};
use crate::loose;
use crate::table::{Column, Table, grid, value_text};
use crate::types::*;
use std::sync::{Arc, Mutex};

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
    /// The values of these columns are also in some row of another table, given by a capture and
    /// its columns.
    In(Vec<usize>, usize, Vec<usize>),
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
    /// Whether there are more examples.
    more: bool,
}

impl Found {
    /// Counts how often the values of a rule occur.
    fn count(&mut self, columns: &[usize], rows: &Table) {
        self.groups.get_or_insert_with(|| Groups::new(columns.len(), &[])).add(rows);
    }
}

fn some_columns(table: &Table, which: &[usize], columns: Vec<Column>, rows: usize) -> Table {
    let schema = which.iter().map(|c| table.schema[*c].clone()).collect();
    Table { schema: Arc::new(schema), columns, rows, large: None }
}

/// Some columns of some rows.
fn pick_rows(table: &Table, columns: &[usize], rows: &[u32]) -> Table {
    let pick = |c: &usize| table.columns[*c].pick(rows, table.schema[*c].ty.base.missing());
    some_columns(table, columns, columns.iter().map(pick).collect(), rows.len())
}

/// An `expect` step at work.
pub struct Check<'a> {
    rules: &'a [Rule],
    schema: &'a Arc<Schema>,
    /// Whether the rows are still those of a file or a variable, so that their numbers help.
    numbered: bool,
    found: Vec<Found>,
    /// The other table for each rule, if it has one.
    others: Vec<Option<Arc<Table>>>,
    save: Option<&'a str>,
    /// The rows to save.
    wrong: Collected,
    line: usize,
    rows: usize,
}

impl<'a> Check<'a> {
    /// `other` gives the table that a capture stands for.
    pub fn new(step: &'a PlanStep, other: &dyn Fn(usize) -> Arc<Table>) -> Check<'a> {
        let PlanStep::Expect { rules, schema, numbered, line, save } = step else { unreachable!() };
        let found = rules.iter().map(|_| Found::default()).collect();
        let other = |rule: &Rule| match rule.kind {
            RuleKind::In(_, capture, _) => Some(loose::whole(large::whole(&other(capture)))),
            _ => None,
        };
        Check {
            rules,
            schema,
            numbered: *numbered,
            found,
            others: rules.iter().map(other).collect(),
            save: save.as_deref(),
            wrong: Collected::default(),
            line: *line,
            rows: 0,
        }
    }

    /// Looks at some rows, and gives them without the columns that are only for the rules. Once a
    /// row is wrong it gives none, because the steps after this one may not be able to use them.
    /// `all` is for a table that is not in pieces.
    pub fn add(&mut self, table: &Table, all: bool) -> Table {
        check_size(table.rows);
        // Which rows to save.
        let mut wrong = vec![false; if self.save.is_some() { table.rows } else { 0 }];
        let rules = self.rules.iter().zip(&mut self.found).zip(&self.others);
        for ((rule, found), other) in rules {
            match &rule.kind {
                RuleKind::In(columns, _, theirs) => {
                    let other = other.as_ref().unwrap();
                    let on_left = columns.iter().map(|c| &table.columns[*c]).collect();
                    let on_right = theirs.iter().map(|c| &other.columns[*c]).collect();
                    let (keys, exact) = number(&[(on_left, table.rows), (on_right, other.rows)]);
                    let first = matches(&keys[0], &keys[1], exact).0;
                    let rows = first.iter().enumerate().filter(|f| *f.1 == NONE);
                    let rows: Vec<u32> = rows.map(|f| f.0 as u32).collect();
                    found.wrong += rows.len();
                    if rows.is_empty() {
                        continue;
                    }
                    if self.save.is_some() {
                        rows.iter().for_each(|row| wrong[*row as usize] = true);
                    }
                    found.count(columns, &pick_rows(table, columns, &rows));
                }
                RuleKind::True(column, shown) => {
                    for (row, _) in
                        table.columns[*column].iter().enumerate().filter(|(_, v)| **v == 0)
                    {
                        found.wrong += 1;
                        if self.save.is_some() {
                            wrong[row] = true;
                        }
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
                    if all {
                        let (ids, first) = group_ids(&keys, table.rows);
                        if first.len() == table.rows {
                            continue;
                        }
                        if self.save.is_some() {
                            let mut rows = vec![0u32; first.len()];
                            ids.iter().for_each(|id| rows[*id as usize] += 1);
                            let again = ids.iter().map(|id| rows[*id as usize] > 1);
                            wrong.iter_mut().zip(again).for_each(|(w, again)| *w |= again);
                        }
                    }
                    found.count(columns, &some_columns(table, columns, keys, table.rows));
                }
            }
        }
        if wrong.contains(&true) {
            let rows = (0..table.rows as u32).filter(|row| wrong[*row as usize]);
            let all: Vec<usize> = (0..self.schema.len()).collect();
            self.wrong.add(&pick_rows(table, &all, &rows.collect::<Vec<_>>()), usize::MAX);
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
    pub fn finish(&mut self) -> Result<String, String> {
        let mut wrong = Vec::new();
        for (rule, found) in self.rules.iter().zip(&mut self.found) {
            if let (RuleKind::In(columns, ..) | RuleKind::Unique(columns), Some(groups)) =
                (&rule.kind, found.groups.take())
            {
                let schema: Schema = columns.iter().map(|c| self.schema[*c].clone()).collect();
                let (table, counts) = groups.counted(Arc::new(schema));
                let all: Vec<usize> = (0..columns.len()).collect();
                // All values that were counted for `in` are wrong.
                let unique = matches!(rule.kind, RuleKind::Unique(_));
                let wrong = counts.iter().enumerate().filter(|(_, n)| !unique || **n > 1);
                let of = |n: i64| if n == 1 { "1 row".into() } else { format!("{n} rows") };
                let example =
                    |(row, n): (usize, &i64)| format!("{} ({})", values(&table, &all, row), of(*n));
                found.examples = wrong.clone().take(SHOWN).map(example).collect();
                let values = wrong.count();
                found.more = values > SHOWN;
                if unique {
                    found.wrong = values;
                }
            }
            note_rule(
                self.line,
                &rule.text,
                self.rows,
                match (&rule.kind, found.wrong) {
                    (_, 0) => "fine".into(),
                    (RuleKind::Unique(_), 1) => "1 value more than once".into(),
                    (RuleKind::Unique(_), n) => format!("{n} values more than once"),
                    (_, 1) => "1 row wrong".into(),
                    (_, n) => format!("{n} rows wrong"),
                },
            );
            if found.wrong == 0 {
                continue;
            }
            let more =
                if found.more || matches!(rule.kind, RuleKind::True(..)) && found.wrong > SHOWN {
                    ", ..."
                } else {
                    ""
                };
            let what = match rule.kind {
                RuleKind::True(..) | RuleKind::In(..) => {
                    format!("is false for {} of {} rows", found.wrong, self.rows)
                }
                RuleKind::Unique(_) => "is false".into(),
            };
            let examples = found.examples.join(", ");
            let examples =
                if examples.is_empty() { examples } else { format!(": {examples}{more}") };
            wrong.push(format!("\n  `{}` {what}{examples}", rule.text));
        }
        // Without wrong rows it is a file without rows, so that none from an earlier run stay.
        let mut saved = String::new();
        if let Some(path) = self.save {
            // A value can be missing here even if the rows after this step have them all.
            let maybe = |f: &Field| Field { ty: f.ty.maybe(), ..f.clone() };
            let schema = Arc::new(self.schema.iter().map(maybe).collect());
            let rows = std::mem::take(&mut self.wrong).table(schema);
            files::write(&rows, path.as_ref())
                .unwrap_or_else(|e| stop(&format!("cannot save {path}: {e}")));
            let what = if rows.rows == 1 { "row is" } else { "rows are" };
            saved = format!("\n  the {} wrong {what} in {path}", rows.rows);
        }
        if wrong.is_empty() {
            return Ok(format!("expect: all {} rows are fine", self.rows));
        }
        let wrong = wrong.concat();
        Err(format!("the data is not as `expect` on {} says{wrong}{saved}", import::at(self.line)))
    }
}

/// What `--rules` tells about a rule: its line, its text, how many rows were looked at, and what
/// came out.
struct Told(usize, String, Option<usize>, String);

/// `None` without `--rules`.
static RULES: Mutex<Option<Vec<Told>>> = Mutex::new(None);

fn on_one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Starts the report of `--rules`. Rules that are never reached are in it too.
pub fn start_report(plans: &[Plan]) {
    let not_yet = |line: usize, text: &str| Told(line, on_one_line(text), None, String::new());
    let all = plans.iter().flat_map(|p| &p.steps).flat_map(|step| match step {
        PlanStep::Expect { rules, line, .. } => {
            rules.iter().map(|r| not_yet(*line, &r.text)).collect()
        }
        PlanStep::Join { promise, label, line, .. } if *promise != Promise::default() => {
            vec![not_yet(*line, label)]
        }
        _ => vec![],
    });
    *RULES.lock().unwrap() = Some(all.collect());
}

pub fn note_rule(line: usize, text: &str, rows: usize, result: String) {
    let Some(all) = &mut *RULES.lock().unwrap() else { return };
    let text = on_one_line(text);
    let same = |t: &Told| t.0 == line && t.1 == text;
    // A function can run more than once.
    let at = all.iter().rposition(same).map_or(all.len(), |at| at + 1);
    let new = Told(line, text, Some(rows), result);
    match at.checked_sub(1).filter(|at| all[*at].2.is_none()) {
        Some(at) => all[at] = new,
        None => all.insert(at, new),
    }
}

/// Writes the report, if it was asked for and not written yet.
pub fn tell() {
    if let Some(report) = report() {
        note(&format!("\n{report}"));
    }
}

fn report() -> Option<String> {
    // After an error, a thread can still have it.
    let all = RULES.lock().unwrap_or_else(|e| e.into_inner()).take()?;
    if all.is_empty() {
        return Some("the script has no rules; `expect` adds them\n".into());
    }
    let head = ["rule", "on", "rows looked at", "result"];
    let mut lines = vec![head.map(String::from).to_vec()];
    for Told(line, text, rows, result) in all {
        let (rows, result) = match rows {
            Some(rows) => (rows.to_string(), result),
            None => ("0".into(), "not reached".into()),
        };
        lines.push(vec![text, import::at(line), rows, result]);
    }
    Some(grid(&lines, &[true, true, false, true]))
}

/// How the rows of a join found others.
#[derive(Default)]
pub struct Matches {
    pub rows: usize,
    pub unmatched: usize,
    /// How many found more than one.
    pub repeated: usize,
    /// How many found a row that an earlier one had found already.
    pub again: usize,
    /// For each of the rows the first one that it found, if it matters which.
    pub found: Vec<u32>,
    /// Which rows of the other table were found.
    pub had: Vec<bool>,
    /// The first of each kind, for the message.
    pub no: Vec<String>,
    pub several: Vec<String>,
    pub shared: Vec<String>,
}

impl Matches {
    /// Keeps a few rows that a promise is about.
    pub fn example(&mut self, left: &Table, on: &[usize], row: usize, several: bool) {
        let list = if several { &mut self.several } else { &mut self.no };
        let text = values(left, on, row);
        if list.len() < SHOWN && !list.contains(&text) {
            list.push(text);
        }
    }

    /// Adds those of some rows of `left`.
    pub fn add(&mut self, other: Matches, left: &Table, on: &[usize]) {
        for (row, found) in other.found.iter().enumerate().filter(|f| *f.1 != NONE) {
            let found = *found as usize;
            if self.had.len() <= found {
                self.had.resize(found + 1, false);
            }
            if std::mem::replace(&mut self.had[found], true) {
                self.again += 1;
                if self.shared.len() < SHOWN {
                    let text = values(left, on, row);
                    if !self.shared.contains(&text) {
                        self.shared.push(text);
                    }
                }
            }
        }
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

    /// The rows that break each part of a promise. What a left join does not find is fine.
    fn wrong(&self, promise: Promise, left_join: bool) -> [usize; 3] {
        let if_so = |so: bool, n: usize| if so { n } else { 0 };
        [
            if_so(promise.finds_one, self.repeated),
            if_so(promise.finds_any && !left_join, self.unmatched),
            if_so(promise.found_once, self.again),
        ]
    }

    pub fn broken(&self, promise: Promise, left_join: bool) -> bool {
        self.wrong(promise, left_join) != [0; 3]
    }

    pub fn message(&self, label: &str, promise: Promise, left_join: bool, line: usize) -> String {
        let wrong = self.wrong(promise, left_join);
        let label = label.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut out = format!("the data is not as `{label}` on {} says", import::at(line));
        let parts = [
            (wrong[0], "several matches", &self.several),
            (wrong[1], "no match", &self.no),
            (wrong[2], "the same match as an earlier row", &self.shared),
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
