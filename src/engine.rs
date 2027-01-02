//! Runs the steps of a pipeline. Row-by-row work happens in compiled kernels;
//! this file splits it between cores and does the whole-table steps.
use crate::ast::JoinKind;
#[cfg(not(target_arch = "wasm32"))]
use crate::cell;
use crate::expect::{Check, Matches};
use crate::host::{self, Clock, stop};
use crate::import;
use crate::interpret;
use crate::ir::*;
use crate::keys::{self, NONE, group_ids};
use crate::large;
use crate::page;
use crate::parallel;
use crate::pivot;
use crate::sort;
use crate::table::{Column, Table};
use crate::types::*;
use crate::window;
use std::ops::Range;
use std::sync::{Arc, Mutex};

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
    /// What a cell of a notebook hands on.
    pub kept: Vec<i64>,
}

/// Shows a table on the terminal or on the page that is being made.
pub fn show(table: &Table) {
    #[cfg(not(target_arch = "wasm32"))]
    if cell::is_on() {
        return cell::table(table);
    }
    if page::is_on() {
        page::table(table);
    } else {
        host::print(&(table.show() + "\n"));
    }
}

/// Which outputs a kernel writes. Without filters every row survives, so
/// untouched input columns are shared instead of copied.
pub fn is_written(kernel: &Kernel, output: Source) -> bool {
    match output {
        Source::Derived(_) => true,
        Source::Input(_) => !kernel.filters.is_empty(),
        Source::Unused => false,
    }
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
            host::note(&format!(
                "pipeline on {}: {} rows\n",
                import::at(plan_ref.line),
                table.rows
            ));
        }
        let mut done = 0;
        // Sorting can leave a large table again.
        while table.large.is_some() && (done == 0 || done < plan_ref.steps.len()) {
            let clock = Clock::start();
            let start = self.start_large(plan, plan_ref, done, &table, captures);
            if self.trace {
                self.explain(&start.notes, &clock);
            }
            if let Some(value) = start.value {
                return value;
            }
            for step in &plan_ref.steps[done..done + start.steps] {
                if let PlanStep::Kernel(_) = step {
                    kernels.next();
                }
            }
            (table, done) = (Arc::new(start.table), done + start.steps);
        }
        // A kernel whose values only go into an aggregate needs no table.
        if let [PlanStep::Kernel(k), PlanStep::Compute(agg)] = &plan_ref.steps[done..] {
            let started = Clock::start();
            let compiled = kernels.clone().next();
            if let Some((rows, passed, value)) =
                compute_made(k, compiled, &self.funcs, &table, captures, agg)
            {
                if rows == 0 && agg.input.is_some() {
                    stop_at_no_rows(agg, plan_ref.line);
                }
                if self.trace {
                    let mut notes = filter_notes(k, table.rows, &passed);
                    notes.push(format!("compute: used {rows} rows"));
                    self.explain(&notes, &started);
                }
                return value;
            }
        }
        // How many rows the last sort got.
        let mut sorted = 0;
        for (at, step) in plan_ref.steps.iter().enumerate().skip(done) {
            #[cfg(not(target_arch = "wasm32"))]
            cell::check();
            let started = Clock::start();
            let before = match step {
                PlanStep::Take { .. } => table.rows.max(std::mem::take(&mut sorted)),
                _ => table.rows,
            };
            let mut notes: Vec<String> = Vec::new();
            table = match step {
                PlanStep::Kernel(k) => {
                    let (t, passed) = run_kernel(k, kernels.next(), &self.funcs, &table, captures);
                    notes = filter_notes(k, before, &passed);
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
                    Arc::new(sort(table, by, limit))
                }
                PlanStep::Distinct(by) => {
                    let t = distinct(&table, by);
                    notes.push(format!("distinct: kept {} of {before} rows", t.rows));
                    Arc::new(t)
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
                        Err(e) => {
                            stop(&format!("`{}` on {} {e}", stat.name(), import::at(plan_ref.line)))
                        }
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
                PlanStep::Join { capture: c, label, .. } => {
                    let other = &large::whole(&self.tables[capture(*c) as usize]);
                    let (t, matches) = join(&table, other, step);
                    stop_at_matches(step, &matches);
                    notes.push(join_note(label, step, t.rows, &matches));
                    Arc::new(t)
                }
                PlanStep::Expect { line, .. } => {
                    let mut check = Check::new(step);
                    let t = check.add(&table, true);
                    notes.push(check.finish(*line).unwrap_or_else(|e| stop(&e)));
                    Arc::new(t)
                }
                PlanStep::Chart(chart, file) => {
                    #[cfg(not(target_arch = "wasm32"))]
                    if file.is_none() && cell::is_on() {
                        cell::chart(*chart, &table, plan_ref.line);
                        continue;
                    }
                    let on_page = file.is_none() && page::is_on();
                    let drawn = chart.draw(&table, file.is_some() || on_page).unwrap_or_else(|e| {
                        stop(&format!("`{}` on {} {e}", chart.name(), import::at(plan_ref.line)))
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

pub fn join_note(label: &str, step: &PlanStep, after: usize, matches: &Matches) -> String {
    let fate = match is_left_join(step) {
        true => "kept without a match",
        false => "had no match and were dropped",
    };
    let Matches { rows, unmatched, repeated, .. } = matches;
    let mut note = format!("{label}: {rows} rows became {after}; {unmatched} {fate}");
    if *repeated > 0 {
        note += &format!("; {repeated} had several matches");
    }
    note
}

fn is_left_join(step: &PlanStep) -> bool {
    matches!(step, PlanStep::Join { kind: JoinKind::Left, .. })
}

/// Stops if a join with `expect one` did not find that.
pub fn stop_at_matches(step: &PlanStep, matches: &Matches) {
    if let PlanStep::Join { label, one: Some(line), .. } = step
        && matches.broken(is_left_join(step))
    {
        stop(&matches.message(label, is_left_join(step), *line));
    }
}

pub fn filter_notes(k: &Kernel, rows: usize, passed: &[i64]) -> Vec<String> {
    let mut left = rows as i64;
    let mut notes = Vec::new();
    for (label, n) in k.filters.iter().zip(passed) {
        notes.push(format!("{label}: kept {n} of {left} rows"));
        left = *n;
    }
    if notes.is_empty() {
        notes.push("computed columns".into());
    }
    notes
}

/// Runs a kernel in pieces that fit in the cache, and gives the values to an
/// aggregate. Returns how many rows there were, how many passed each filter,
/// and the result.
fn compute_made(
    k: &Kernel,
    compiled: Option<&KernelFn>,
    funcs: &[TFunc],
    table: &Table,
    captures: *const i64,
    agg: &AggCall,
) -> Option<(usize, Vec<i64>, i64)> {
    const PIECE: usize = 4096;
    let wanted = agg.input.unwrap_or(0);
    // Columns that are there already are faster as a whole.
    if k.outputs.is_empty() || !is_written(k, k.outputs[wanted]) {
        return None;
    }
    let inputs: Vec<*const i64> = table.columns.iter().map(|c| c.as_ptr()).collect();
    let shared = Shared((inputs, captures));
    let total = Mutex::new((0, vec![0; k.filters.len()]));
    let read = |range: Range<usize>, give: &mut dyn FnMut(&[i64])| {
        let (inputs, captures) = shared.get();
        let mut buffers = vec![vec![0i64; PIECE.min(range.len())]; k.outputs.len()];
        let outputs: Vec<*mut i64> = buffers.iter_mut().map(|b| b.as_mut_ptr()).collect();
        let (mut rows, mut passed) = (0, vec![0; k.filters.len()]);
        for start in range.clone().step_by(PIECE) {
            let piece = start..range.end.min(start + PIECE);
            let mut kept = vec![0; k.filters.len()];
            let n = call(k, compiled, funcs, inputs, piece, &outputs, *captures, &mut kept);
            passed.iter_mut().zip(kept).for_each(|(a, b)| *a += b);
            rows += n;
            give(&buffers[wanted][..n]);
        }
        let mut total = total.lock().unwrap();
        total.0 += rows;
        total.1.iter_mut().zip(passed).for_each(|(a, b)| *a += b);
    };
    let mut states = agg.input.map(|_| (agg.start)());
    match &mut states {
        Some(states) => {
            if !states.add_made(table.rows, &read) {
                return None;
            }
        }
        None => {
            let parts = parallel::parts(table.rows);
            parallel::map(table.rows, parts, |range| read(range, &mut |_| ()));
        }
    }
    let (rows, passed) = total.into_inner().unwrap();
    let value = match states {
        Some(_) if rows == 0 => 0,
        Some(states) => states.finish()[0],
        None => rows as i64,
    };
    Some((rows, passed, value))
}

/// Runs a kernel on some rows, and returns how many it wrote.
#[allow(clippy::too_many_arguments)]
fn call(
    k: &Kernel,
    compiled: Option<&KernelFn>,
    funcs: &[TFunc],
    inputs: &[*const i64],
    rows: Range<usize>,
    outputs: &[*mut i64],
    captures: *const i64,
    passed: &mut [i64],
) -> usize {
    let n = match compiled {
        Some(f) => f(
            inputs.as_ptr(),
            rows.start as i64,
            rows.end as i64,
            outputs.as_ptr(),
            captures,
            passed.as_mut_ptr(),
        ),
        None => interpret::kernel(k, funcs, inputs, rows, outputs, captures, passed),
    };
    n as usize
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
        Source::Unused => Column::default(),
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
        let n = call(k, compiled, funcs, inputs, range, &outputs, *captures, &mut passed);
        (start, n, passed)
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
    let pick = |c: &Column| match c.is_empty() {
        // No step uses it.
        true => c.clone(),
        false => Arc::new(parallel::fill(index.len(), |i| c[index[i] as usize])),
    };
    columns.iter().map(pick).collect()
}

pub fn check_size(rows: usize) {
    if rows >= NONE as usize {
        stop("tables of more than 4 billion rows are not supported yet");
    }
}

/// Sorts a table and keeps the first `limit` rows.
fn sort(table: Arc<Table>, by: &[(usize, bool)], limit: usize) -> Table {
    check_size(table.rows);
    let order = sort::order(&table, by, limit);
    let table = Arc::unwrap_or_clone(table);
    // Each column goes as soon as it is sorted, so that there are never two of all of them.
    let sorted = |c| pick(&[c], &order).remove(0);
    Table {
        schema: table.schema,
        columns: table.columns.into_iter().map(sorted).collect(),
        rows: order.len(),
        large: None,
    }
}

/// Keeps the first row of those with the same values in the columns `by`.
fn distinct(table: &Table, by: &[usize]) -> Table {
    check_size(table.rows);
    let key = |i: &usize| match table.schema[*i].ty.base {
        // 0.0 and -0.0 are equal, but not stored in the same way.
        Base::Float => {
            let column = &table.columns[*i];
            let zero = (-0.0f64).to_bits() as i64;
            Arc::new(parallel::fill(table.rows, |row| match column[row] {
                v if v == zero => 0,
                v => v,
            }))
        }
        _ => table.columns[*i].clone(),
    };
    let (_, mut first) = group_ids(&by.iter().map(key).collect::<Vec<_>>(), table.rows);
    first.sort_unstable();
    Table {
        schema: table.schema.clone(),
        columns: pick(&table.columns, &first),
        rows: first.len(),
        large: None,
    }
}

fn take(table: &Table, n: usize) -> Table {
    if n >= table.rows {
        return table.clone();
    }
    let columns = table.columns.iter().map(|c| Arc::new(c[..n.min(c.len())].to_vec())).collect();
    Table { schema: table.schema.clone(), columns, rows: n, large: None }
}

fn aggregate(table: &Table, agg: &AggCall, ids: &[u32], n: usize, line: usize) -> Option<i64> {
    aggregate_column(table, agg, ids, n, line).first().copied()
}

pub fn stop_at_no_rows(agg: &AggCall, line: usize) -> ! {
    stop(&format!("`{}` on {} got no rows, so it has no result", agg.name, import::at(line)))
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
pub fn join(left: &Table, right: &Table, step: &PlanStep) -> (Table, Matches) {
    let PlanStep::Join { kind, left: on_left, right: on_right, take, schema, one, latest, .. } =
        step
    else {
        unreachable!()
    };
    let (kind, schema, on, step_right) = (*kind, schema.clone(), on_left, on_right);
    check_size(left.rows.max(right.rows));
    let key = |t: &'_ Table, on: &[usize]| -> Vec<Column> {
        on.iter().map(|c| t.columns[*c].clone()).collect()
    };
    let (on_left, on_right) = (key(left, on_left), key(right, on_right));
    let (first, next) = if *latest {
        let float = right.schema[*step_right.last().unwrap()].ty.base == Base::Float;
        (keys::latest((&on_left, left.rows), (&on_right, right.rows), float), None)
    } else {
        let (keys, exact) = keys::number(&[
            (on_left.iter().collect(), left.rows),
            (on_right.iter().collect(), right.rows),
        ]);
        keys::matches(&keys[0], &keys[1], exact)
    };
    let parts = parallel::parts(left.rows);
    let count = |range: Range<usize>| first[range].iter().filter(|r| **r == NONE).count();
    let unmatched = parallel::map(left.rows, parts, count).into_iter().sum();
    let has_several = |r: u32| r != NONE && next.as_ref().is_some_and(|n| n[r as usize] != NONE);
    let count = |range: Range<usize>| first[range].iter().filter(|r| has_several(**r)).count();
    let repeated = match next {
        Some(_) => parallel::map(left.rows, parts, count).into_iter().sum(),
        None => 0,
    };
    let mut matches = Matches { rows: left.rows, unmatched, repeated, ..Default::default() };
    if one.is_some() && matches.broken(kind == JoinKind::Left) {
        // This ends with a message, so the rows are of no use.
        for (row, r) in first.iter().enumerate().filter(|(_, r)| **r == NONE || has_several(**r)) {
            matches.example(left, on, row, *r != NONE);
        }
        let columns = vec![Column::default(); schema.len()];
        return (Table { schema, columns, rows: 0, large: None }, matches);
    }
    let (mut columns, r) = if next.is_none() && (unmatched == 0 || kind == JoinKind::Left) {
        // Every left row gives exactly one row.
        (left.columns.clone(), first)
    } else {
        let found = parallel::map(left.rows, parts, |range| {
            let (mut l, mut r) = (Vec::with_capacity(range.len()), Vec::with_capacity(range.len()));
            for row in range {
                let mut at = first[row];
                if at == NONE && kind != JoinKind::Left {
                    continue;
                }
                loop {
                    l.push(row as u32);
                    r.push(at);
                    at = match &next {
                        Some(next) if at != NONE => next[at as usize],
                        _ => NONE,
                    };
                    if at == NONE {
                        break;
                    }
                }
            }
            (l, r)
        });
        let (l, r): (Vec<_>, Vec<_>) = found.into_iter().unzip();
        (pick(&left.columns, &l.concat()), r.concat())
    };
    for c in take {
        let Some(c) = c else {
            columns.push(Column::default());
            continue;
        };
        let missing = right.schema[*c].ty.base.missing();
        let column = &right.columns[*c];
        columns.push(Arc::new(parallel::fill(r.len(), |i| match r[i] {
            NONE => missing,
            row => column[row as usize],
        })));
    }
    (Table { schema, columns, rows: r.len(), large: None }, matches)
}
