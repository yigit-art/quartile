//! Runs the steps of a pipeline. Row-by-row work happens in compiled kernels;
//! this file splits it between cores and does the whole-table steps.
#[cfg(not(target_arch = "wasm32"))]
use crate::ahead::Later;
use crate::ast::{JoinKind, Promise};
#[cfg(not(target_arch = "wasm32"))]
use crate::cell;
use crate::column::{Code, Codes, How, Narrow, Values, each_size};
use crate::expect::{self, Check, Matches};
use crate::few;
use crate::gaps;
use crate::host::{self, Clock, stop};
use crate::import;
use crate::interpret;
use crate::ir::*;
use crate::kept::{self, Key, keys_of_steps};
use crate::keys::{self, NONE, group_ids};
use crate::large::{self, Large};
use crate::loose;
#[cfg(not(target_arch = "wasm32"))]
use crate::memory;
use crate::page;
use crate::parallel;
use crate::pivot;
#[cfg(not(target_arch = "wasm32"))]
use crate::profile;
use crate::sieve::{Chosen, Sieve, can_squeeze};
use crate::sort;
use crate::table::{Column, Table};
use crate::types::*;
use crate::window;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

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
    /// What `--watch` keeps them by, also those of `constants`.
    pub keys: Vec<Option<Key>>,
    pub constant_keys: HashMap<usize, Key>,
    pub trace: bool,
    pub failed_assert: Option<usize>,
    /// The pipelines that run once, in order, and the results of those that read along with others.
    #[cfg(not(target_arch = "wasm32"))]
    pub later: Vec<Later>,
    #[cfg(not(target_arch = "wasm32"))]
    pub ready: HashMap<usize, large::Start>,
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
    pub fn keep(&mut self, table: Arc<Table>, key: Option<Key>) -> i64 {
        self.tables.push(table);
        self.keys.push(key);
        self.tables.len() as i64 - 1
    }

    pub fn run(&mut self, plan: usize, source: usize, captures: *const i64) -> i64 {
        let mut table = self.tables[source].clone();
        let plans = Arc::clone(&self.plans);
        let plan_ref = &plans[plan];
        let compiled = self.kernels.as_ref().map(|k| k[plan].clone());
        let mut kernels = compiled.iter().flatten();
        let capture = |i: usize| unsafe { *captures.add(i) };
        #[cfg(not(target_arch = "wasm32"))]
        profile::pipeline(plan, plan_ref.line);
        if self.trace && !profiled() {
            host::note(&format!(
                "pipeline on {}: {} rows\n",
                import::at(plan_ref.line),
                table.rows
            ));
        }
        let steps = &plan_ref.steps;
        let table_key = |id: i64| self.keys[id as usize];
        let keys = keys_of_steps(
            plan_ref,
            self.keys[source],
            &table.schema,
            &self.funcs,
            &capture,
            &table_key,
        );
        let mut done = 0;
        for (i, (key, schema)) in keys.iter().enumerate().rev() {
            let clock = Clock::start();
            let is_value = matches!(steps[i], PlanStep::Compute(_));
            let Some(entry) = kept::made(*key, schema, is_value) else { continue };
            done = i + 1;
            if self.trace {
                let steps = if i == 0 { "step is" } else { "steps are" };
                let note = match i {
                    0 => "the first step is as before".to_string(),
                    _ => format!("the first {done} {steps} as before"),
                };
                self.explain(&[note], &clock);
            }
            match entry {
                kept::Entry::Value(_, v) => return v,
                kept::Entry::Table(t) | kept::Entry::Load(t, _) => table = Arc::new(t),
            }
            break;
        }
        for step in &steps[..done] {
            if let PlanStep::Kernel(_) = step {
                kernels.next();
            }
        }
        table = large::at_hand(&table, || match done {
            0 => large::needed(plan_ref, 0, &table),
            _ => vec![true; table.schema.len()],
        });
        // How long it took to make what is not kept yet.
        let mut cost = Duration::ZERO;
        let mut keep = |done: usize, entry: &dyn Fn() -> kept::Entry, took: Duration| {
            cost += took;
            if let Some((key, _)) = done.checked_sub(1).and_then(|i| keys.get(i))
                && kept::keep(*key, entry, cost)
            {
                cost = Duration::ZERO;
            }
        };
        // Sorting can leave a large table again.
        while table.large.is_some() && (done == 0 || done < plan_ref.steps.len()) {
            let clock = Clock::start();
            let mut start = self.start_large(plan, plan_ref, done, &table, captures);
            start.publish();
            if self.trace {
                self.explain(&start.notes, &clock);
            }
            if let Some(value) = start.value {
                if let PlanStep::Compute(agg) = &steps[done + start.steps - 1] {
                    let entry = || kept::Entry::Value(agg.gives, value);
                    keep(done + start.steps, &entry, start.took);
                }
                return value;
            }
            for step in &plan_ref.steps[done..done + start.steps] {
                if let PlanStep::Kernel(_) = step {
                    kernels.next();
                }
            }
            (table, done) = (Arc::new(start.table), done + start.steps);
            keep(done, &|| kept::Entry::Table(Table::clone(&table)), start.took);
        }
        // A kernel whose values only go into an aggregate needs no table.
        if let [step @ PlanStep::Kernel(k), PlanStep::Compute(agg)] = &plan_ref.steps[done..]
            && !loose::reaches(k, agg.input, &table)
        {
            self.settle(&mut table, source, step);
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
                keep(steps.len(), &|| kept::Entry::Value(agg.gives, value), started.took());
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
            #[cfg(not(target_arch = "wasm32"))]
            memory::set_step(large::verb(step).unwrap_or_default(), plan_ref.line);
            self.settle(&mut table, source, step);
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
                PlanStep::Complete { column, every, by, ends, schema } => {
                    let ends = ends.map(|(a, b)| (capture(a), capture(b)));
                    let (what, line) = ((*column, *every), plan_ref.line);
                    let t = gaps::complete(&table, what, by, ends, schema.clone(), line);
                    notes.push(format!("complete: {before} rows became {}", t.rows));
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
                    // Counting the rows needs no groups.
                    let (ids, n) = (vec![0; if agg.input.is_some() { before } else { 0 }], 1);
                    let value = aggregate(&table, agg, &ids, n, plan_ref.line).unwrap_or(0);
                    if self.trace {
                        self.explain(&[format!("compute: used {before} rows")], &started);
                    }
                    keep(at + 1, &|| kept::Entry::Value(agg.gives, value), started.took());
                    return value;
                }
                PlanStep::Join { capture: c, label, .. } => {
                    let at = capture(*c) as usize;
                    let mut other = large::whole(&self.tables[at]);
                    if let Some(t) = loose::other(step, &other) {
                        other = self.replace(at, &other, t);
                    }
                    let other = &other;
                    let (t, matches) = join(&table, other, step);
                    let mut all = Matches::default();
                    if let PlanStep::Join { left, .. } = step {
                        all.add(matches, &table, left);
                    }
                    let matches = all;
                    stop_at_matches(step, &matches);
                    notes.push(join_note(label, step, t.rows, &matches));
                    Arc::new(t)
                }
                PlanStep::Expect { .. } => {
                    let mut check = Check::new(step, &|c| self.tables[capture(c) as usize].clone());
                    let t = check.add(&table, true);
                    notes.push(check.finish().unwrap_or_else(|e| stop(&e)));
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
                    self.put_out(chart.name(), &started);
                    continue;
                }
                PlanStep::Show => {
                    show(&table);
                    self.put_out("show", &started);
                    continue;
                }
                PlanStep::Save(path) => {
                    if let Err(e) = crate::files::write(&table, path.as_ref()) {
                        stop(&format!("cannot save {path}: {e}"));
                    }
                    self.put_out(&format!("save {path:?}"), &started);
                    continue;
                }
            };
            keep(at + 1, &|| kept::Entry::Table(Table::clone(&table)), started.took());
            if self.trace {
                self.explain(&notes, &started);
            }
        }
        // Showing and saving change nothing.
        let only_output = steps[keys.len()..]
            .iter()
            .all(|s| matches!(s, PlanStep::Show | PlanStep::Save(_) | PlanStep::Chart(..)));
        let last = keys.last().map(|k| k.0).or(self.keys[source]).filter(|_| only_output);
        self.keep(table, last)
    }

    /// Gives the texts that a step needs them for their usual numbers.
    fn settle(&mut self, table: &mut Arc<Table>, source: usize, step: &PlanStep) {
        if let Some(new) = loose::before(step, table) {
            *table = self.replace(source, table, new);
        }
    }

    /// Uses `new` from now on wherever `old` is a loaded table, so that this is done once.
    fn replace(&mut self, at: usize, old: &Arc<Table>, new: Table) -> Arc<Table> {
        let new = Arc::new(new);
        if Arc::ptr_eq(&self.tables[at], old) {
            let same = |t: &&mut Arc<Table>| Arc::ptr_eq(t, old);
            let all = self.tables.iter_mut().chain(&mut self.constants);
            all.filter(same).for_each(|t| *t = new.clone());
        } else if let Some(Large::Kept(kept)) = self.tables[at].large.as_deref() {
            kept.replace(old, &new);
        }
        new
    }

    /// Showing and saving are not worth a line of `--trace`, but can take long.
    fn put_out(&self, what: &str, clock: &Clock) {
        if profiled() {
            self.explain(&[what.into()], clock);
        }
    }

    /// Shows what a step did, for `--trace`.
    fn explain(&self, notes: &[String], clock: &Clock) {
        let in_one_line = |n: &String| n.split_whitespace().collect::<Vec<_>>().join(" ");
        let notes: Vec<String> = notes.iter().map(in_one_line).collect();
        #[cfg(not(target_arch = "wasm32"))]
        if profile::step(notes.clone(), clock.took()) {
            return;
        }
        for (i, note) in notes.iter().enumerate() {
            let time = if i + 1 == notes.len() { clock.text() } else { String::new() };
            host::note(&format!("  {note}{time}\n"));
        }
    }
}

/// Whether the steps tell `quartile profile` what they do, and not the user.
fn profiled() -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    return profile::is_on();
    #[cfg(target_arch = "wasm32")]
    false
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

/// Stops if a join does not keep its promise.
pub fn stop_at_matches(step: &PlanStep, matches: &Matches) {
    let PlanStep::Join { label, promise, line, .. } = step else { return };
    if *promise == Promise::default() {
        return;
    }
    let broken = matches.broken(*promise, is_left_join(step));
    let result = if broken { "broken" } else { "fine" };
    expect::note_rule(*line, label, matches.rows, result.into());
    if broken {
        stop(&matches.message(label, *promise, is_left_join(step), *line));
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
    let wanted = agg.input.unwrap_or(0);
    // Columns that are there already are faster as a whole.
    if k.outputs.is_empty() || !is_written(k, k.outputs[wanted]) {
        return None;
    }
    let sieve = Sieve::new(k, table, &|i| unsafe { *captures.add(i) });
    let shared = Shared(captures);
    let total = Mutex::new((0, vec![0; k.filters.len()]));
    let read = |range: Range<usize>, give: &mut dyn FnMut(&[i64])| {
        let captures = shared.get();
        let mut runner = Runner {
            k,
            compiled,
            funcs,
            captures: *captures,
            sieve: sieve.as_ref(),
            inputs: Inputs::new(k, table, false),
            chosen: Chosen::default(),
            wait: 0,
        };
        let mut buffers = vec![vec![0i64; PIECE.min(range.len())]; k.outputs.len()];
        let outputs: Vec<*mut i64> = buffers.iter_mut().map(|b| b.as_mut_ptr()).collect();
        let (mut rows, mut passed) = (0, vec![0; k.filters.len()]);
        for start in range.clone().step_by(PIECE) {
            let piece = start..range.end.min(start + PIECE);
            let n = runner.run(piece, &outputs, &mut passed);
            rows += n;
            give(&buffers[wanted][..n]);
        }
        let mut total = total.lock().unwrap();
        total.0 += rows;
        total.1.iter_mut().zip(passed).for_each(|(a, b)| *a += b);
    };
    let mut states = agg.input.map(|_| (agg.start)(agg.share));
    match &mut states {
        Some(states) => {
            if !states.add_made(table.rows, &read) {
                return None;
            }
        }
        None => {
            parallel::pieces(table.rows, |range| read(range, &mut |_| ()));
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
    let share = |o: Source| match o {
        Source::Input(i) => table.columns[i].clone(),
        Source::Derived(_) => unreachable!(),
        Source::Unused => Column::default(),
    };
    if !k.outputs.iter().any(|o| is_written(k, *o)) && k.filters.is_empty() {
        let columns = k.outputs.iter().map(|o| share(*o)).collect();
        return (
            Table { schema: k.schema.clone(), columns, rows: table.rows, large: None },
            Vec::new(),
        );
    }
    let mut buffers: Vec<Target> = k.outputs.iter().map(|o| Target::new(k, *o, table)).collect();
    let places: Vec<Place> = buffers.iter_mut().map(Target::place).collect();
    let all_wide = places.iter().all(|p| !matches!(p, Place::Narrow(..)));
    let sieve = Sieve::new(k, table, &|i| unsafe { *captures.add(i) });
    let shared = Shared((places, captures));
    // Each part writes its rows from the start of its own range, so parts
    // never touch the same memory.
    let done = parallel::pieces(table.rows, |range| {
        let (places, captures) = shared.get();
        let (mut rows, mut passed) = (0, vec![0i64; k.filters.len()]);
        if let Some(sieve) = sieve.as_ref().filter(|s| s.is_all) {
            // No machine code is needed for this: the rows are only copied.
            let mut chosen = Chosen::default();
            for start in range.clone().step_by(PIECE) {
                let piece = start..range.end.min(start + PIECE);
                chosen.mask.resize(piece.len(), 0);
                let mut kept = vec![0; passed.len()];
                let (n, _) = sieve.run(piece, &mut chosen.mask, &mut kept);
                passed.iter_mut().zip(kept).for_each(|(a, b)| *a += b);
                if n > 0 && places.iter().any(|p| !matches!(p, Place::None)) {
                    chosen.is_set(n);
                    for (place, output) in places.iter().zip(&k.outputs) {
                        let Source::Input(i) = output else { continue };
                        // SAFETY: as above, and there is room for every row of the range.
                        unsafe {
                            place.copy(range.start + rows, &table.columns[*i], start, n, &chosen);
                        }
                    }
                }
                rows += n;
            }
            return (range.start, rows, passed);
        }
        let mut runner = Runner {
            k,
            compiled,
            funcs,
            captures: *captures,
            sieve: sieve.as_ref(),
            inputs: Inputs::new(k, table, true),
            chosen: Chosen::default(),
            wait: 0,
        };
        let start = range.start;
        // Without narrow columns there is nothing to do between the pieces.
        let no_pieces = runner.inputs.narrow.is_empty() && all_wide && sieve.is_none();
        let size = if no_pieces { range.len().max(1) } else { PIECE };
        let mut rooms: Vec<Vec<i64>> = places
            .iter()
            .map(|p| vec![0; if matches!(p, Place::Narrow(..)) { PIECE } else { 0 }])
            .collect();
        for from in range.clone().step_by(size) {
            let piece = from..range.end.min(from + size);
            let outputs: Vec<*mut i64> = places
                .iter()
                .zip(&mut rooms)
                .map(|(place, room)| match place {
                    Place::None => std::ptr::null_mut(),
                    Place::Wide(p) => p.wrapping_add(start + rows),
                    Place::Narrow(..) => room.as_mut_ptr(),
                })
                .collect();
            let n = runner.run(piece, &outputs, &mut passed);
            for (place, room) in places.iter().zip(&rooms) {
                if let Place::Narrow(to, how) = place {
                    // SAFETY: as above, and there is room for every row of the range.
                    unsafe { to.write(start + rows, &room[..n], *how) };
                }
            }
            rows += n;
        }
        (start, rows, passed)
    });
    let rows: usize = done.iter().map(|d| d.1).sum();
    let mut passed = vec![0; k.filters.len()];
    for d in &done {
        passed.iter_mut().zip(&d.2).for_each(|(a, b)| *a += b);
    }
    let columns = k
        .outputs
        .iter()
        .zip(buffers)
        .map(|(o, b)| match b {
            Target::None => share(*o),
            Target::Wide(mut b) => {
                close_gaps(&mut b, &done, rows);
                b.into()
            }
            Target::Narrow(mut codes, how, _) => {
                each_size!(&mut codes, b => close_gaps(b, &done, rows));
                Column::coded(codes, how)
            }
        })
        .collect();
    (Table { schema: k.schema.clone(), columns, rows, large: None }, passed)
}

/// Moves the rows that the parts of a kernel wrote together. Each part has the start of its range
/// and how many rows it wrote from there.
fn close_gaps<T>(buffer: &mut Vec<T>, done: &[(usize, usize, Vec<i64>)], rows: usize) {
    let mut end = 0;
    for (start, n, _) in done {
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
}

/// How many rows a kernel does at once if something has to happen before or after.
const PIECE: usize = 4096;

/// Runs a kernel on one piece after another. If its filters let few rows through, it only gets those.
struct Runner<'a> {
    k: &'a Kernel,
    compiled: Option<&'a KernelFn>,
    funcs: &'a [TFunc],
    captures: *const i64,
    sieve: Option<&'a Sieve<'a>>,
    inputs: Inputs<'a>,
    chosen: Chosen,
    /// For so many pieces, the sieve is not worth it.
    wait: usize,
}

impl Runner<'_> {
    /// At most `PIECE` rows, if there is a sieve. Returns how many it wrote.
    fn run(&mut self, rows: Range<usize>, outputs: &[*mut i64], passed: &mut [i64]) -> usize {
        let (start, all) = (rows.start, rows.len());
        let mut kept = vec![0; passed.len()];
        let (mut n, mut sure) = (all, 0);
        let looked = self.wait == 0 && self.sieve.is_some();
        self.wait = self.wait.saturating_sub(1);
        if looked && let Some(sieve) = self.sieve {
            self.chosen.mask.resize(all, 0);
            (n, sure) = sieve.run(rows.clone(), &mut self.chosen.mask, &mut kept);
        }
        let counts = kept.clone();
        let n = if n == 0 {
            0
        } else {
            let inputs = if n * 8 < all * if can_squeeze() { 5 } else { 2 } {
                self.chosen.is_set(n);
                self.inputs.some(start, n, &self.chosen)
            } else {
                // The next rows are probably alike.
                if looked {
                    self.wait = 7;
                }
                n = all;
                self.inputs.at(rows)
            };
            kept.fill(0);
            let (k, captures) = (self.k, self.captures);
            call(k, self.compiled, self.funcs, inputs, 0..n, outputs, captures, &mut kept)
        };
        kept[..sure].copy_from_slice(&counts[..sure]);
        passed.iter_mut().zip(kept).for_each(|(a, b)| *a += b);
        n
    }
}

/// The columns that a kernel reads, a piece at a time. Narrow ones are made wide for it.
struct Inputs<'a> {
    table: &'a Table,
    narrow: Vec<(usize, &'a Narrow, bool, Vec<i64>)>,
    /// The others, and room for some of their rows.
    wide: Vec<(usize, Vec<i64>)>,
    pointers: Vec<*const i64>,
}

impl<'a> Inputs<'a> {
    /// With `raw`, columns that the kernel only copies stay codes.
    fn new(k: &Kernel, table: &'a Table, raw: bool) -> Self {
        let (mut narrow, mut wide) = (Vec::new(), Vec::new());
        for (i, column) in table.columns.iter().enumerate() {
            if !k.reads.contains(&i) && !k.outputs.contains(&Source::Input(i)) {
                continue;
            }
            match column.narrow() {
                Some(n) => {
                    let raw = raw && !k.reads[..k.for_stages].contains(&i);
                    narrow.push((i, n, raw, vec![0; PIECE.min(table.rows)]));
                }
                None => wide.push((i, Vec::new())),
            }
        }
        let pointers = vec![std::ptr::null(); table.columns.len()];
        Inputs { table, narrow, wide, pointers }
    }

    /// Only some rows, of which there are `n`. They are counted from `start`.
    fn some(&mut self, start: usize, n: usize, rows: &Chosen) -> &[*const i64] {
        for (i, room) in &mut self.wide {
            room.resize(PIECE, 0);
            rows.pick(&self.table.columns[*i][start..], room);
            self.pointers[*i] = room.as_ptr();
        }
        for (i, narrow, raw, room) in &mut self.narrow {
            narrow.some(start, rows, *raw, &mut room[..n]);
            self.pointers[*i] = room.as_ptr();
        }
        &self.pointers
    }

    /// The first of these rows then has number 0.
    fn at(&mut self, rows: Range<usize>) -> &[*const i64] {
        for (pointer, column) in self.pointers.iter_mut().zip(&self.table.columns) {
            if let Values::Wide(values) = column.values()
                && values.len() >= rows.end
            {
                *pointer = values[rows.clone()].as_ptr();
            }
        }
        for (i, narrow, raw, room) in &mut self.narrow {
            let room = &mut room[..rows.len()];
            match raw {
                true => narrow.raw(rows.clone(), room),
                false => narrow.widen(rows.clone(), room),
            }
            self.pointers[*i] = room.as_ptr();
        }
        &self.pointers
    }
}

/// Where the values of an output of a kernel go.
enum Target {
    /// It is an input as it was, or nothing uses it.
    None,
    Wide(Vec<i64>),
    /// The last part says how the kernel's numbers become codes: `None` if they are codes.
    Narrow(Codes, How, Option<How>),
}

enum Place {
    None,
    Wide(*mut i64),
    Narrow(CodesPlace, Option<How>),
}

enum CodesPlace {
    One(*mut u8),
    Two(*mut u16),
    Four(*mut u32),
}

impl Target {
    fn new(k: &Kernel, output: Source, table: &Table) -> Target {
        if !is_written(k, output) {
            return Target::None;
        }
        let rows = table.rows;
        match output {
            Source::Input(i) if let Some(n) = table.columns[i].narrow() => {
                let codes = match &n.codes {
                    Codes::One(_) => Codes::One(Vec::with_capacity(rows)),
                    Codes::Two(_) => Codes::Two(Vec::with_capacity(rows)),
                    Codes::Four(_) => Codes::Four(Vec::with_capacity(rows)),
                };
                let used = k.reads[..k.for_stages].contains(&i);
                Target::Narrow(codes, n.how, used.then_some(n.how))
            }
            _ => Target::Wide(Vec::with_capacity(rows)),
        }
    }

    fn place(&mut self) -> Place {
        match self {
            Target::None => Place::None,
            Target::Wide(b) => Place::Wide(b.as_mut_ptr()),
            Target::Narrow(codes, _, how) => Place::Narrow(
                match codes {
                    Codes::One(c) => CodesPlace::One(c.as_mut_ptr()),
                    Codes::Two(c) => CodesPlace::Two(c.as_mut_ptr()),
                    Codes::Four(c) => CodesPlace::Four(c.as_mut_ptr()),
                },
                *how,
            ),
        }
    }
}

impl Place {
    /// Copies some rows of an input, counted from `from`.
    ///
    /// # Safety
    /// As for `write`.
    unsafe fn copy(&self, start: usize, column: &Column, from: usize, n: usize, rows: &Chosen) {
        let to = (start, n, rows);
        unsafe fn put<T: Copy>(
            place: *mut T,
            (start, n, rows): (usize, usize, &Chosen),
            values: &[T],
        ) {
            rows.pick(values, unsafe { std::slice::from_raw_parts_mut(place.add(start), n) });
        }
        unsafe {
            match (self, column.narrow().map(|n| &n.codes)) {
                (Place::Wide(p), _) => put(*p, to, &column[from..]),
                (Place::Narrow(CodesPlace::One(p), _), Some(Codes::One(c))) => {
                    put(*p, to, &c[from..])
                }
                (Place::Narrow(CodesPlace::Two(p), _), Some(Codes::Two(c))) => {
                    put(*p, to, &c[from..])
                }
                (Place::Narrow(CodesPlace::Four(p), _), Some(Codes::Four(c))) => {
                    put(*p, to, &c[from..])
                }
                _ => {}
            }
        }
    }
}

impl CodesPlace {
    /// # Safety
    /// There must be room from `start`, and no other thread may use it.
    unsafe fn write(&self, start: usize, values: &[i64], how: Option<How>) {
        unsafe fn to<C: Code>(place: *mut C, start: usize, values: &[i64], how: Option<How>) {
            let out = unsafe { std::slice::from_raw_parts_mut(place.add(start), values.len()) };
            match how {
                Some(how) => how.narrow(values, out),
                None => out.iter_mut().zip(values).for_each(|(o, v)| *o = C::from(*v)),
            }
        }
        unsafe {
            match self {
                CodesPlace::One(p) => to(*p, start, values, how),
                CodesPlace::Two(p) => to(*p, start, values, how),
                CodesPlace::Four(p) => to(*p, start, values, how),
            }
        }
    }
}

pub fn pick(columns: &[Column], index: &[u32]) -> Vec<Column> {
    // Nothing uses empty columns.
    let pick = |c: &Column| if c.is_empty() { c.clone() } else { c.pick(index, MISSING) };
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
            let column = column.values().all();
            let plain = parallel::fill(table.rows, |row| match column[row] {
                v if v == zero => 0,
                v => v,
            });
            plain.into()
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
    let columns = table.columns.iter().map(|c| c.first(n)).collect();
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
            let mut states = (agg.start)(agg.share);
            states.add(table.columns[i].values(), ids, n);
            states.finish()
        }
        None if n == 1 => vec![table.rows as i64],
        None => keys::counts(ids, n),
    }
}

fn group(table: &Table, keys: usize, aggs: &[AggCall], schema: Arc<Schema>, line: usize) -> Table {
    check_size(table.rows);
    if let Some(parts) = few::group(&table.columns[..keys], aggs, &table.columns, table.rows) {
        let mut groups = large::Groups::new(keys, aggs);
        groups.add_parts(&table.columns[..keys], parts, table.rows);
        return groups.table(schema, line);
    }
    let (ids, first) = if keys == 0 {
        (vec![0; table.rows], vec![0])
    } else {
        group_ids(&table.columns[..keys], table.rows)
    };
    let mut columns = pick(&table.columns[..keys], &first);
    for agg in aggs {
        columns.push(aggregate_column(table, agg, &ids, first.len(), line).into());
    }
    Table { schema, columns, rows: first.len(), large: None }
}

/// A join with a small table in which each key is once. Each core takes some rows at a time and
/// does everything with them. Gives nothing if some rows do not stay.
fn join_direct(
    left: &Table,
    right: &Table,
    step: &PlanStep,
    keys: &keys::Keys,
    found: &keys::Direct,
) -> Option<(Table, Matches)> {
    let PlanStep::Join { take, schema, .. } = step else { unreachable!() };
    let used: Vec<(&Column, i64)> = take
        .iter()
        .flatten()
        .map(|c| (&right.columns[*c], right.schema[*c].ty.base.missing()))
        .collect();
    let all_stay = is_left_join(step);
    let unmatched = AtomicUsize::new(0);
    let made = Column::pick_all(&used, left.rows, |start, index| {
        let none = found.find(keys, start, index);
        if none > 0 {
            unmatched.fetch_add(none, Relaxed);
        }
        none == 0 || all_stay
    })?;
    let (mut made, mut columns) = (made.into_iter(), left.columns.clone());
    columns.extend(take.iter().map(|c| c.and_then(|_| made.next()).unwrap_or_default()));
    let unmatched = unmatched.into_inner();
    let matches = Matches { rows: left.rows, unmatched, ..Default::default() };
    Some((Table { schema: schema.clone(), columns, rows: left.rows, large: None }, matches))
}

/// Also returns how many left rows had no match.
pub fn join(left: &Table, right: &Table, step: &PlanStep) -> (Table, Matches) {
    let PlanStep::Join {
        kind, left: on_left, right: on_right, take, schema, promise, latest, ..
    } = step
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
        if left.rows / 4 > right.rows
            && *promise == Promise::default()
            && let Some(found) = keys::Direct::new(&keys[1], exact)
            && let Some(done) = join_direct(left, right, step, &keys[0], &found)
        {
            return done;
        }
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
    if promise.found_once {
        matches.found = first.clone();
    }
    if *promise != Promise::default() && matches.broken(*promise, kind == JoinKind::Left) {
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
        let found = parallel::pieces(left.rows, |range| {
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
        columns.push(column.pick(&r, missing));
    }
    (Table { schema, columns, rows: r.len(), large: None }, matches)
}
