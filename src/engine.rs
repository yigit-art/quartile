//! Runs the steps of a pipeline. Row-by-row work happens in compiled kernels;
//! this file splits it between cores and does the whole-table steps.
use crate::ast::JoinKind;
use crate::host::{self, Clock, stop};
use crate::interpret;
use crate::ir::*;
use crate::keys::{self, Index, NONE, group_ids};
use crate::large;
use crate::page;
use crate::parallel;
use crate::pivot;
use crate::sort;
use crate::table::{Column, Table};
use crate::types::*;
use crate::window;
use std::sync::Arc;

/// `(inputs, start, end, outputs, captures, passed) -> rows written`
pub type KernelFn =
    extern "C" fn(*const *const i64, i64, i64, *const *mut i64, *const i64, *mut i64) -> i64;

pub struct Engine {
    pub plans: Arc<Vec<Plan>>,
    /// The compiled kernels of each plan, in step order. Without them,
    /// kernels are interpreted.
    pub kernels: Option<Vec<Vec<KernelFn>>>,
    pub funcs: Arc<Vec<TFunc>>,
    pub constants: Vec<Arc<Table>>,
    pub tables: Vec<Arc<Table>>,
    pub trace: bool,
    pub failed_assert: Option<usize>,
}

/// Shows a table on the terminal or on the page that is being made.
pub fn show(table: &Table) {
    if page::is_on() {
        page::table(table);
    } else {
        host::print(&(table.show() + "\n"));
    }
}

/// Which outputs a kernel writes. Without filters every row survives, so
/// untouched input columns are shared instead of copied.
pub fn is_written(kernel: &Kernel, output: Source) -> bool {
    !kernel.filters.is_empty() || matches!(output, Source::Derived(_))
}

struct Shared<T>(T);
unsafe impl<T> Sync for Shared<T> {}
impl<T> Shared<T> {
    fn get(&self) -> &T {
        &self.0
    }
}

impl Engine {
    pub fn keep(&mut self, table: Arc<Table>) -> i64 {
        self.tables.push(table);
        self.tables.len() as i64 - 1
    }

    pub fn run(&mut self, plan: usize, source: usize, captures: *const i64) -> i64 {
        let mut table = self.tables[source].clone();
        let plans = Arc::clone(&self.plans);
        let plan_ref = &plans[plan];
        let mut kernels = self.kernels.iter().flat_map(|k| &k[plan]);
        let capture = |i: usize| unsafe { *captures.add(i) };
        if self.trace {
            host::note(&format!("pipeline on line {}: {} rows\n", plan_ref.line, table.rows));
        }
        let mut done = 0;
        if table.large.is_some() {
            let clock = Clock::start();
            let start = self.start_large(plan, plan_ref, &table, captures);
            if self.trace {
                self.explain(&start.notes, &clock);
            }
            if let Some(value) = start.value {
                return value;
            }
            if let PlanStep::Kernel(_) = plan_ref.steps[0] {
                kernels.next();
            }
            (table, done) = (Arc::new(start.table), start.steps);
        }
        // How many rows the last sort got.
        let mut sorted = 0;
        for (at, step) in plan_ref.steps.iter().enumerate().skip(done) {
            let started = Clock::start();
            let before = match step {
                PlanStep::Take { .. } => table.rows.max(std::mem::take(&mut sorted)),
                _ => table.rows,
            };
            let mut notes: Vec<String> = Vec::new();
            table = match step {
                PlanStep::Kernel(k) => {
                    let (t, passed) = run_kernel(k, kernels.next(), &self.funcs, &table, captures);
                    let mut left = before as i64;
                    for (label, n) in k.filters.iter().zip(passed) {
                        notes.push(format!("{label}: kept {n} of {left} rows"));
                        left = n;
                    }
                    if notes.is_empty() {
                        notes.push("computed columns".into());
                    }
                    Arc::new(t)
                }
                PlanStep::Sort(by) => {
                    notes.push("sort".into());
                    // Sorting only what a following `take` keeps is much faster.
                    let limit = match plan_ref.steps.get(at + 1) {
                        Some(PlanStep::Take { capture: c }) => capture(*c).max(0) as usize,
                        _ => usize::MAX,
                    };
                    sorted = before;
                    Arc::new(sort(&table, by, limit))
                }
                PlanStep::Take { capture: c } => {
                    let n = capture(*c).max(0) as usize;
                    notes.push(format!("take: kept {} of {before} rows", n.min(before)));
                    Arc::new(take(&table, n))
                }
                PlanStep::Group { keys, aggs, schema } => {
                    let t = group(&table, *keys, aggs, schema.clone(), plan_ref.line);
                    notes.push(format!("group: {before} rows became {}", t.rows));
                    Arc::new(t)
                }
                PlanStep::Window { keys, calls, schema } => {
                    let (t, groups) =
                        window::run(&table, keys, calls, schema.clone(), capture, plan_ref.line);
                    notes.push(match keys.len() {
                        0 => format!("window: over all {before} rows"),
                        _ => format!("window: over {groups} groups in {before} rows"),
                    });
                    Arc::new(t)
                }
                PlanStep::Pivot { keys, values, agg, schema } => {
                    let (t, used) =
                        pivot::wide(&table, *keys, values, agg, schema.clone(), plan_ref.line);
                    notes.push(format!("pivot: {used} of {before} rows became {}", t.rows));
                    Arc::new(t)
                }
                PlanStep::Unpivot { keep, names, schema } => {
                    let t = pivot::long(&table, *keep, names, schema.clone());
                    notes.push(format!("unpivot: {before} rows became {}", t.rows));
                    Arc::new(t)
                }
                PlanStep::Stat(stat, schema) => {
                    notes.push(format!("{}: used {before} rows", stat.name()));
                    match stat.run(&table, schema.clone()) {
                        Ok(t) => Arc::new(t),
                        Err(e) => stop(&format!("`{}` on line {} {e}", stat.name(), plan_ref.line)),
                    }
                }
                PlanStep::Compute(agg) => {
                    let (ids, n) = (vec![0; before], 1);
                    let value = aggregate(&table, agg, &ids, n, plan_ref.line).unwrap_or(0);
                    if self.trace {
                        self.explain(&[format!("compute: used {before} rows")], &started);
                    }
                    return value;
                }
                PlanStep::Join { kind, capture: c, left, right, take, schema, label } => {
                    let other = &large::whole(&self.tables[capture(*c) as usize]);
                    let (t, unmatched) =
                        join(&table, other, *kind, left, right, take, schema.clone());
                    let fate = if *kind == JoinKind::Left {
                        "kept without a match"
                    } else {
                        "had no match and were dropped"
                    };
                    notes.push(format!(
                        "{label}: {before} rows became {}; {unmatched} {fate}",
                        t.rows
                    ));
                    Arc::new(t)
                }
                PlanStep::Chart(chart, file) => {
                    let on_page = file.is_none() && page::is_on();
                    let drawn = chart.draw(&table, file.is_some() || on_page).unwrap_or_else(|e| {
                        stop(&format!("`{}` on line {} {e}", chart.name(), plan_ref.line))
                    });
                    match file {
                        None if on_page => page::chart(&drawn),
                        None => host::print(&(drawn + "\n")),
                        Some(path) => {
                            if let Err(e) = host::write_file(path.as_ref(), drawn.as_bytes()) {
                                stop(&format!("cannot save {path}: {e}"));
                            }
                        }
                    }
                    continue;
                }
                PlanStep::Show => {
                    show(&table);
                    continue;
                }
                PlanStep::Save(path) => {
                    if let Err(e) = crate::files::write(&table, path.as_ref()) {
                        stop(&format!("cannot save {path}: {e}"));
                    }
                    continue;
                }
            };
            if self.trace {
                self.explain(&notes, &started);
            }
        }
        self.keep(table)
    }

    /// Shows what a step did, for `--trace`.
    fn explain(&self, notes: &[String], clock: &Clock) {
        for (i, note) in notes.iter().enumerate() {
            let time = if i + 1 == notes.len() { clock.text() } else { String::new() };
            let note = note.split_whitespace().collect::<Vec<_>>().join(" ");
            host::note(&format!("  {note}{time}\n"));
        }
    }
}

pub fn run_kernel(
    k: &Kernel,
    compiled: Option<&KernelFn>,
    funcs: &[TFunc],
    table: &Table,
    captures: *const i64,
) -> (Table, Vec<i64>) {
    let written: Vec<bool> = k.outputs.iter().map(|o| is_written(k, *o)).collect();
    let share = |o: Source| match o {
        Source::Input(i) => table.columns[i].clone(),
        Source::Derived(_) => unreachable!(),
    };
    if !written.contains(&true) && k.filters.is_empty() {
        let columns = k.outputs.iter().map(|o| share(*o)).collect();
        return (
            Table { schema: k.schema.clone(), columns, rows: table.rows, large: None },
            Vec::new(),
        );
    }
    let inputs: Vec<*const i64> = table.columns.iter().map(|c| c.as_ptr()).collect();
    let mut buffers: Vec<Vec<i64>> =
        written.iter().map(|w| Vec::with_capacity(if *w { table.rows } else { 0 })).collect();
    let outputs: Vec<*mut i64> = buffers.iter_mut().map(|b| b.as_mut_ptr()).collect();
    let shared = Shared((inputs, outputs, captures));
    let parts = parallel::parts(table.rows);
    // Each part writes its rows from the start of its own range, so parts
    // never touch the same memory.
    let done = parallel::map(table.rows, parts, |range| {
        let (inputs, outputs, captures) = shared.get();
        let mut passed = vec![0i64; k.filters.len()];
        let start = range.start;
        let outputs: Vec<*mut i64> = outputs.iter().map(|p| p.wrapping_add(start)).collect();
        let n = match compiled {
            Some(f) => f(
                inputs.as_ptr(),
                range.start as i64,
                range.end as i64,
                outputs.as_ptr(),
                *captures,
                passed.as_mut_ptr(),
            ),
            None => interpret::kernel(k, funcs, inputs, range, &outputs, *captures, &mut passed),
        };
        (start, n as usize, passed)
    });
    let rows: usize = done.iter().map(|d| d.1).sum();
    let mut passed = vec![0; k.filters.len()];
    for d in &done {
        passed.iter_mut().zip(&d.2).for_each(|(a, b)| *a += b);
    }
    let close_gaps = |buffer: &mut Vec<i64>| {
        let mut end = 0;
        for (start, n, _) in &done {
            // SAFETY: the kernel initialized `n` values from `start`, both
            // ranges are inside the capacity, and `end <= start`.
            unsafe {
                let p = buffer.as_mut_ptr();
                if end != *start {
                    std::ptr::copy(p.add(*start), p.add(end), *n);
                }
            }
            end += n;
        }
        // SAFETY: the first `rows` values are now initialized.
        unsafe { buffer.set_len(rows) };
        if rows * 2 < buffer.capacity() {
            buffer.shrink_to_fit();
        }
    };
    let columns = k
        .outputs
        .iter()
        .zip(buffers)
        .zip(&written)
        .map(|((o, mut b), w)| {
            if *w {
                close_gaps(&mut b);
                Arc::new(b)
            } else {
                share(*o)
            }
        })
        .collect();
    (Table { schema: k.schema.clone(), columns, rows, large: None }, passed)
}

pub fn pick(columns: &[Column], index: &[u32]) -> Vec<Column> {
    let pick = |c: &Column| Arc::new(parallel::fill(index.len(), |i| c[index[i] as usize]));
    columns.iter().map(pick).collect()
}

pub fn check_size(rows: usize) {
    if rows >= NONE as usize {
        stop("tables of more than 4 billion rows are not supported yet");
    }
}

/// Sorts a table and keeps the first `limit` rows.
fn sort(table: &Table, by: &[(usize, bool)], limit: usize) -> Table {
    check_size(table.rows);
    let order = sort::order(table, by, limit);
    Table {
        schema: table.schema.clone(),
        columns: pick(&table.columns, &order),
        rows: order.len(),
        large: None,
    }
}

fn take(table: &Table, n: usize) -> Table {
    if n >= table.rows {
        return table.clone();
    }
    let columns = table.columns.iter().map(|c| Arc::new(c[..n].to_vec())).collect();
    Table { schema: table.schema.clone(), columns, rows: n, large: None }
}

fn aggregate(table: &Table, agg: &AggCall, ids: &[u32], n: usize, line: usize) -> Option<i64> {
    aggregate_column(table, agg, ids, n, line).first().copied()
}

pub fn stop_at_no_rows(agg: &AggCall, line: usize) -> ! {
    stop(&format!("`{}` on line {line} got no rows, so it has no result", agg.name))
}

pub fn aggregate_column(
    table: &Table,
    agg: &AggCall,
    ids: &[u32],
    n: usize,
    line: usize,
) -> Vec<i64> {
    if table.rows == 0 && n > 0 && agg.input.is_some() {
        stop_at_no_rows(agg, line);
    }
    match agg.input {
        Some(i) => {
            let mut states = (agg.start)();
            states.add(&table.columns[i], ids, n);
            states.finish()
        }
        None => {
            let mut counts = vec![0; n];
            if n == 1 {
                counts[0] = table.rows as i64;
            } else {
                ids.iter().for_each(|g| counts[*g as usize] += 1);
            }
            counts
        }
    }
}

fn group(table: &Table, keys: usize, aggs: &[AggCall], schema: Arc<Schema>, line: usize) -> Table {
    check_size(table.rows);
    let (ids, first) = if keys == 0 {
        (vec![0; table.rows], vec![0])
    } else {
        group_ids(&table.columns[..keys], table.rows)
    };
    let mut columns = pick(&table.columns[..keys], &first);
    for agg in aggs {
        columns.push(Arc::new(aggregate_column(table, agg, &ids, first.len(), line)));
    }
    Table { schema, columns, rows: first.len(), large: None }
}

/// Also returns how many left rows had no match.
fn join(
    left: &Table,
    right: &Table,
    kind: JoinKind,
    on_left: &[usize],
    on_right: &[usize],
    take: &[usize],
    schema: Arc<Schema>,
) -> (Table, usize) {
    check_size(left.rows.max(right.rows));
    let key = |t: &'_ Table, on: &[usize]| -> Vec<Column> {
        on.iter().map(|c| t.columns[*c].clone()).collect()
    };
    let (on_left, on_right) = (key(left, on_left), key(right, on_right));
    let (mut keys, exact) = keys::number(&[
        (on_left.iter().collect(), left.rows),
        (on_right.iter().collect(), right.rows),
    ]);
    let index = Index::new(keys.pop().unwrap(), exact);
    let keys = &keys[0];
    let parts = parallel::map(left.rows, parallel::parts(left.rows), |range| {
        let (mut l, mut r, mut unmatched) = (Vec::new(), Vec::with_capacity(range.len()), 0);
        // `l` stays empty as long as every left row gives exactly one row.
        let start = range.start;
        let mut plain = true;
        for row in range {
            let mut at = index.first(keys, row);
            let alone = at != NONE && index.next(at) == NONE;
            unmatched += (at == NONE) as usize;
            if !alone && plain && (at != NONE || kind != JoinKind::Left) {
                plain = false;
                l.extend(start as u32..row as u32);
            }
            if at == NONE && kind != JoinKind::Left {
                continue;
            }
            loop {
                r.push(at);
                if !plain {
                    l.push(row as u32);
                }
                if at == NONE {
                    break;
                }
                at = index.next(at);
                if at == NONE {
                    break;
                }
            }
        }
        if plain { (None, start, r, unmatched) } else { (Some(l), start, r, unmatched) }
    });
    let unmatched = parts.iter().map(|p| p.3).sum();
    let mut columns = if parts.iter().all(|p| p.0.is_none()) {
        left.columns.clone()
    } else {
        let mut l = Vec::with_capacity(parts.iter().map(|p| p.2.len()).sum());
        for (some, start, r, _) in &parts {
            match some {
                Some(some) => l.extend_from_slice(some),
                None => l.extend(*start as u32..(start + r.len()) as u32),
            }
        }
        pick(&left.columns, &l)
    };
    let r: Vec<u32> = parts.into_iter().map(|p| p.2).collect::<Vec<_>>().concat();
    for c in take {
        let missing = right.schema[*c].ty.base.missing();
        let column = &right.columns[*c];
        columns.push(Arc::new(parallel::fill(r.len(), |i| match r[i] {
            NONE => missing,
            row => column[row as usize],
        })));
    }
    (Table { schema, columns, rows: r.len(), large: None }, unmatched)
}
