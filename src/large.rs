//! Files that are not kept in memory. Checking the script reads such a file
//! once for its schema; every pipeline on it then reads it again, a batch of
//! rows at a time, and only the columns that it uses.
use crate::aggregates::Running;
use crate::csv::{self, Layout};
#[cfg(not(target_arch = "wasm32"))]
use crate::disk;
use crate::engine::{
    Engine, KernelFn, filter_notes, join, join_note, pick, run_kernel, show, stop_at_matches,
    stop_at_no_rows,
};
use crate::expect::{Check, Matches};
use crate::files::{self, Format, Wish};
use crate::host::stop;
use crate::ir::{AggCall, Kernel, Plan, PlanStep};
use crate::json;
use crate::keys::group_ids;
use crate::many::Piece;
use crate::page;
use crate::skip::{self, Seen, Skip};
use crate::table::{Column, SHOWN, Table};
use crate::text::{self, FastMap};
use crate::types::*;
#[cfg(not(target_arch = "wasm32"))]
use crate::{excel, pq};
use std::cell::Cell;
use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

/// Files of at least this many bytes are read in batches.
const LARGE: u64 = 1 << 30;
const BATCH: usize = 128 << 20;
const LONGEST_ROW: usize = 1 << 30;

/// For testing: `QUARTILE_BATCH` reads every file in batches of so many bytes.
fn batch_for_testing() -> Option<usize> {
    std::env::var("QUARTILE_BATCH").ok()?.parse().ok().filter(|n| *n > 0)
}

/// Where the rows of a large table are.
#[derive(Debug)]
pub enum Large {
    /// A file, as it was when the script was checked. For CSV, its header and types.
    File(PathBuf, Stamp, Option<(Layout, Vec<Base>)>),
    /// The files of `load "sales-*.csv"`.
    Pieces(Vec<Piece>),
    #[cfg(not(target_arch = "wasm32"))]
    Sorted(disk::Sorted),
}

/// What tells whether a file is still the same.
#[derive(Debug, PartialEq)]
pub struct Stamp {
    size: u64,
    modified: Option<SystemTime>,
}

impl Stamp {
    fn of(path: &Path) -> Option<Stamp> {
        let m = std::fs::metadata(path).ok()?;
        Some(Stamp { size: m.len(), modified: m.modified().ok() })
    }
}

fn changed(path: &Path) -> String {
    format!("{} changed while the script was running", path.display())
}

/// Whether so many bytes are better read in batches.
pub fn is_much(size: u64) -> bool {
    size >= LARGE || batch_for_testing().is_some()
}

pub fn can_batch(path: &Path) -> bool {
    matches!(Format::of(path), Format::Csv | Format::Parquet)
        && !matches!(files::gzip_name(path), Ok(Some(_)))
}

pub fn is_large(path: &Path) -> bool {
    let size = if can_batch(path) { weight(path) } else { 0 };
    size > 0 && is_much(size)
}

/// How much a file weighs against `LARGE`. Parquet is packed so well that its size says little
/// about the memory that it needs: that is 8 bytes for each value.
pub fn weight(path: &Path) -> u64 {
    let size = std::fs::metadata(path).ok().filter(|m| m.is_file()).map_or(0, |m| m.len());
    #[cfg(not(target_arch = "wasm32"))]
    if size > 0 && Format::of(path) == Format::Parquet {
        return size.max(pq::cells(path).unwrap_or(0) * 4);
    }
    size
}

/// Reads a file for its schema.
pub fn open(path: &Path, wish: &Wish) -> Result<Table, String> {
    let stamp = Stamp::of(path).ok_or_else(|| format!("cannot read {}", path.display()))?;
    let finish = |schema: Schema, rows, layout| {
        if Stamp::of(path).as_ref() != Some(&stamp) {
            return Err(changed(path));
        }
        let large = Some(Arc::new(Large::File(path.into(), stamp, layout)));
        Ok(Table { schema: Arc::new(schema), columns: vec![], rows, large })
    };
    #[cfg(not(target_arch = "wasm32"))]
    if Format::of(path) == Format::Parquet {
        let (schema, rows) = pq::scan(path, wish.words)?;
        return finish(schema, rows, None);
    }
    let mut batches = Batches::new(path)?;
    let Some(first) = batches.next()? else { return Err("the file is empty".into()) };
    let (layout, start) = Layout::read(first, csv::separator(path))?;
    let mut scan = csv::Scan::new(&layout, wish.types);
    scan.add(&first[start..], 1 + csv::lines(&first[..start]), &layout)?;
    loop {
        let line = batches.line;
        let Some(text) = batches.next()? else { break };
        scan.add(text, line, &layout)?;
    }
    let (schema, rows) = scan.finish(&layout);
    let bases = schema.iter().map(|f| f.ty.base).collect();
    finish(schema, rows, Some((layout, bases)))
}

/// The text of a file in pieces of whole rows.
struct Batches<'a> {
    path: &'a Path,
    sep: u8,
    file: File,
    buffer: Vec<u8>,
    /// How much of the buffer was given out last time.
    used: usize,
    size: usize,
    ended: bool,
    /// The line on which the next batch starts, counted from 1.
    line: usize,
}

impl<'a> Batches<'a> {
    fn new(path: &'a Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let size = batch_for_testing().unwrap_or(BATCH);
        let sep = csv::separator(path);
        Ok(Batches { path, sep, file, buffer: Vec::new(), used: 0, size, ended: false, line: 1 })
    }

    fn failed(&self, e: std::io::Error) -> String {
        format!("cannot read {}: {e}", self.path.display())
    }

    fn next(&mut self) -> Result<Option<&str>, String> {
        #[cfg(not(target_arch = "wasm32"))]
        crate::cell::check();
        self.buffer.drain(..self.used);
        self.used = 0;
        loop {
            if !self.ended {
                let mut more = (&self.file).take(self.size as u64);
                let n = more.read_to_end(&mut self.buffer);
                self.ended = n.map_err(|e| self.failed(e))? < self.size;
            }
            if self.ended && self.buffer.is_empty() {
                return Ok(None);
            }
            if self.line == 1 {
                self.sep = csv::separator_in(&self.buffer, csv::separator(self.path));
            }
            let end = if self.ended {
                self.buffer.len()
            } else {
                csv::whole_rows(&self.buffer, self.sep)
            };
            // A row can be longer than a batch; read on until one is complete.
            if end > 0 {
                self.used = end;
                break;
            }
            if self.buffer.len() > LONGEST_ROW {
                let line = self.line;
                return Err(format!(
                    "the row on line {line} does not end; is a quote never closed?"
                ));
            }
        }
        let text = std::str::from_utf8(&self.buffer[..self.used]).map_err(|e| {
            let line =
                self.line + self.buffer[..e.valid_up_to()].iter().filter(|b| **b == b'\n').count();
            format!("the file is not UTF-8 text (first bad character on line {line})")
        })?;
        self.line += csv::lines(text);
        Ok(Some(text))
    }
}

/// For `each_batch`: leaves nothing out.
pub const ALL: Skip = &|_, _| false;

/// Calls `f` with every batch until it returns false. Columns that are not
/// needed are left empty, and parts that `skip` knows to be of no use are left out.
pub fn each_batch(table: &Table, needed: &[bool], skip: Skip, f: &mut dyn FnMut(Table) -> bool) {
    let Some(large) = &table.large else {
        f(table.clone());
        return;
    };
    let (path, stamp, layout) = match &**large {
        Large::File(path, stamp, layout) => (path, stamp, layout),
        #[cfg(not(target_arch = "wasm32"))]
        Large::Sorted(sorted) => {
            let done = sorted.each(&table.schema, f);
            return done.unwrap_or_else(|e| stop(&format!("cannot read what was sorted: {e}")));
        }
        Large::Pieces(pieces) => return each_piece(table, pieces, needed, skip, f),
    };
    let check = || {
        if Stamp::of(path).as_ref() != Some(stamp) {
            stop(&changed(path));
        }
    };
    check();
    let Some((layout, bases)) = layout else {
        #[cfg(not(target_arch = "wasm32"))]
        pq::each_group(path, &table.schema, needed, skip, |columns, rows| {
            check();
            f(Table { schema: table.schema.clone(), columns, rows, large: None })
        })
        .unwrap_or_else(|e| {
            check();
            stop(&e)
        });
        return;
    };
    let mut batches = Batches::new(path).unwrap_or_else(|e| stop(&e));
    let mut is_first = true;
    loop {
        let text = match batches.next() {
            Ok(Some(text)) => text,
            Ok(None) => return,
            Err(e) => stop(&e),
        };
        let start =
            if is_first { Layout::read(text, csv::separator(path)).map_or(0, |l| l.1) } else { 0 };
        is_first = false;
        let read = csv::read_known(&text[start..], layout, bases, needed);
        let Some((columns, rows)) = read else { stop(&changed(path)) };
        check();
        let batch = Table { schema: table.schema.clone(), columns, rows, large: None };
        if !f(batch) {
            return;
        }
    }
}

/// The batches of many files, one after the other.
fn each_piece(
    table: &Table,
    pieces: &[Piece],
    needed: &[bool],
    skip: Skip,
    f: &mut dyn FnMut(Table) -> bool,
) {
    let mut more = true;
    for piece in pieces {
        let of_piece = |rows: usize, seen: &dyn Fn(usize) -> Seen| {
            skip(rows, &|c| piece.seen(c, &table.schema, seen))
        };
        // A file without a column has nothing for a filter on it.
        if of_piece(piece.table.rows, &|_| Seen::Unknown) {
            continue;
        }
        each_batch(&piece.table, &piece.needed(needed), &of_piece, &mut |batch: Table| {
            more = f(piece.fit(&batch, &table.schema, needed));
            more
        });
        if !more {
            return;
        }
    }
}

/// Puts batches together again.
#[derive(Default)]
struct Collected {
    /// What each batch had.
    columns: Vec<Vec<Column>>,
    rows: usize,
}

impl Collected {
    fn add(&mut self, batch: &Table, limit: usize) {
        self.columns.resize_with(batch.columns.len(), Vec::new);
        let n = batch.rows.min(limit);
        for (all, new) in self.columns.iter_mut().zip(&batch.columns) {
            all.push(new.first(n));
        }
        self.rows += n;
    }
    fn table(self, schema: Arc<Schema>) -> Table {
        let join = |(parts, field): (Vec<Column>, &Field)| Column::join(parts, field.ty.base);
        let mut columns: Vec<Column> = self.columns.into_iter().zip(&*schema).map(join).collect();
        // Without any batch there are no columns yet.
        columns.resize_with(schema.len(), Default::default);
        Table { schema, columns, rows: self.rows, large: None }
    }
}

/// The whole table in memory, for a step that cannot do without.
pub fn whole(table: &Arc<Table>) -> Arc<Table> {
    if table.large.is_none() {
        return table.clone();
    }
    let mut all = Collected::default();
    each_batch(table, &vec![true; table.schema.len()], ALL, &mut |batch| {
        all.add(&batch, usize::MAX);
        true
    });
    Arc::new(all.table(table.schema.clone()))
}

/// The different values of a column in order, without `missing`, or `None` if
/// there are more than `limit`.
pub fn values(table: &Table, column: usize, limit: usize) -> Option<Vec<i64>> {
    let mut found = FastMap::default();
    let base = table.schema[column].ty.base;
    let mut look = |values: &[i64]| {
        for v in values.iter().filter(|v| !base.is_missing(**v)) {
            if found.insert(*v, ()).is_none() && found.len() > limit {
                return false;
            }
        }
        true
    };
    if table.large.is_none() {
        look(&table.columns[column]);
    } else {
        let needed: Vec<bool> = (0..table.schema.len()).map(|i| i == column).collect();
        each_batch(table, &needed, ALL, &mut |batch| look(&batch.columns[column]));
    }
    if found.len() > limit {
        return None;
    }
    let mut found: Vec<i64> = found.into_keys().collect();
    match base {
        Base::Str => found.sort_by_key(|id| text::get(*id)),
        _ => found.sort(),
    }
    Some(found)
}

/// A step that is done for each batch, and what `--trace` tells about it.
enum Work<'a> {
    /// How many rows passed each filter, and how many there were.
    Kernel(&'a Kernel, Option<&'a KernelFn>, Vec<i64>, usize),
    /// A join with this table, and how many rows it gave.
    Join(&'a PlanStep, Arc<Table>, Matches, usize),
    Expect(Check<'a>, usize),
}

/// The first steps of a pipeline on a large file.
pub struct Start {
    pub table: Table,
    /// How many steps are done.
    pub steps: usize,
    /// The single value of a finished `compute`.
    pub value: Option<i64>,
    pub notes: Vec<String>,
}

impl Engine {
    /// Does as many steps of a plan as work batch by batch, after the first `from`.
    pub fn start_large(
        &self,
        number: usize,
        plan: &Plan,
        from: usize,
        table: &Table,
        captures: *const i64,
    ) -> Start {
        let needs = |i| plan.needs.as_ref().is_none_or(|n| n.contains(&i));
        let needed: Vec<bool> = (0..table.schema.len()).map(needs).collect();
        let all = &plan.steps[from..];
        // These work on any rows, so they can be done for each batch.
        let first = all.iter().take_while(|s| {
            matches!(s, PlanStep::Kernel(_) | PlanStep::Join { .. } | PlanStep::Expect { .. })
        });
        let mut compiled =
            self.kernels.iter().flat_map(|k| &k[number]).skip(
                plan.steps[..from].iter().filter(|s| matches!(s, PlanStep::Kernel(_))).count(),
            );
        let mut works: Vec<Work> = first
            .map(|step| match step {
                PlanStep::Kernel(k) => {
                    Work::Kernel(k, compiled.next(), vec![0; k.filters.len()], 0)
                }
                PlanStep::Join { capture, .. } => {
                    let other = unsafe { *captures.add(*capture) };
                    let other = whole(&self.tables[other as usize]);
                    Work::Join(step, other, Matches::default(), 0)
                }
                PlanStep::Expect { line, .. } => Work::Expect(Check::new(step), *line),
                _ => unreachable!(),
            })
            .collect();
        let mut steps = works.len();
        let schema = match all[..steps].last() {
            Some(PlanStep::Kernel(k)) => &k.schema,
            Some(PlanStep::Join { schema, .. } | PlanStep::Expect { schema, .. }) => schema,
            _ => &table.schema,
        };
        let schema = schema.clone();
        // What has to be true of all rows needs a look at all of them.
        let look_at_all = all[..steps]
            .iter()
            .any(|s| matches!(s, PlanStep::Expect { .. } | PlanStep::Join { one: Some(_), .. }));
        // What the filters at the start need, a file may say that it does not have.
        let rules = match all.first() {
            Some(PlanStep::Kernel(k)) => skip::rules(k, &|i| unsafe { *captures.add(i) }),
            _ => Vec::new(),
        };
        let skipped = Cell::new(0);
        let skip = |rows: usize, seen: &dyn Fn(usize) -> Seen| {
            let skip = !rules.iter().all(|r| r.can_be_true(seen));
            skipped.update(|all| all + if skip { rows } else { 0 });
            skip
        };
        let mut read = 0;
        let mut checked = Vec::new();
        let mut each = |f: &mut dyn FnMut(Table) -> bool| {
            each_batch(table, &needed, &skip, &mut |batch| {
                read += batch.rows;
                let more = f(works.iter_mut().fold(batch, |batch, work| match work {
                    Work::Kernel(k, compiled, passed, before) => {
                        *before += batch.rows;
                        let (t, kept) = run_kernel(k, *compiled, &self.funcs, &batch, captures);
                        passed.iter_mut().zip(kept).for_each(|(a, b)| *a += b);
                        t
                    }
                    Work::Join(step, other, all, after) => {
                        let (t, matches) = join(&batch, other, step);
                        all.add(matches);
                        *after += t.rows;
                        t
                    }
                    Work::Expect(check, _) => check.add(&batch, false),
                }));
                more || look_at_all
            });
            for work in &mut works {
                match work {
                    Work::Join(step, _, matches, _) => stop_at_matches(step, matches),
                    Work::Expect(check, line) => {
                        checked.push(check.finish(*line).unwrap_or_else(|e| stop(&e)));
                    }
                    _ => {}
                }
            }
        };

        let mut value = None;
        let mut extra = Vec::new();
        let rest = &all[steps..];
        let only_output = rest.iter().all(|s| matches!(s, PlanStep::Show | PlanStep::Save(_)));
        let out = match rest.first() {
            Some(PlanStep::Group { keys, aggs, schema }) => {
                let mut groups = Groups::new(*keys, aggs);
                each(&mut |batch| groups.add(&batch));
                steps += 1;
                let t = groups.table(schema.clone(), plan.line);
                extra.push(format!("group: became {} rows", t.rows));
                t
            }
            Some(PlanStep::Compute(agg)) => {
                let mut groups = Groups::new(0, std::slice::from_ref(agg));
                each(&mut |batch| groups.add(&batch));
                steps += 1;
                let out = groups.table(schema, plan.line);
                value = Some(out.columns[0][0]);
                out
            }
            Some(PlanStep::Take { capture }) => {
                let n = unsafe { *captures.add(*capture) }.max(0) as usize;
                let mut all = Collected::default();
                each(&mut |batch| {
                    all.add(&batch, n - all.rows);
                    all.rows < n
                });
                steps += 1;
                let end = if look_at_all { "" } else { " and stopped reading" };
                extra.push(format!("take: kept {} rows{end}", all.rows));
                all.table(schema)
            }
            #[cfg(not(target_arch = "wasm32"))]
            Some(PlanStep::Sort(by)) => {
                let limit = match rest.get(1) {
                    Some(PlanStep::Take { capture }) => {
                        unsafe { *captures.add(*capture) }.max(0) as usize
                    }
                    _ => usize::MAX,
                };
                let mut sorter = disk::Sorter::new(schema, by, limit);
                each(&mut |batch| {
                    sorter.add(&batch);
                    true
                });
                let shortened = sorter.shortened;
                match sorter.finish() {
                    disk::Done::InMemory(t) => {
                        if shortened {
                            steps += 1;
                            extra.push(format!(
                                "sort: kept only the first {limit} rows while reading"
                            ));
                        }
                        t
                    }
                    disk::Done::OnDisk(t, note) => {
                        steps += 1;
                        extra.push(note);
                        t
                    }
                }
            }
            _ if only_output && plan.unused => {
                let mut top = Collected::default();
                let limit = if page::is_on() { page::ROWS } else { SHOWN };
                let mut rows = 0;
                let mut files: Vec<Output> = rest
                    .iter()
                    .filter_map(|s| match s {
                        PlanStep::Save(path) => Some(Output::new(path, &schema)),
                        _ => None,
                    })
                    .collect();
                each(&mut |batch| {
                    top.add(&batch, limit - top.rows);
                    rows += batch.rows;
                    files.iter_mut().for_each(|f| f.add(&batch));
                    true
                });
                files.into_iter().for_each(Output::finish);
                steps = all.len();
                let mut t = top.table(schema);
                t.rows = rows;
                for _ in rest.iter().filter(|s| matches!(s, PlanStep::Show)) {
                    show(&t);
                }
                t
            }
            _ => {
                let mut all = Collected::default();
                each(&mut |batch| {
                    all.add(&batch, usize::MAX);
                    true
                });
                all.table(schema)
            }
        };
        let mut notes = vec![match (table.large.as_deref(), skipped.get()) {
            #[cfg(not(target_arch = "wasm32"))]
            (Some(Large::Sorted(s)), _) => {
                format!("read {read} rows in order from {} sorted parts", s.parts())
            }
            (_, 0) => format!("read {read} rows in batches"),
            (_, n) => {
                format!("read {read} rows in batches; the file says that no other {n} can fit")
            }
        }];
        let mut checked = checked.into_iter();
        for work in &works {
            match work {
                Work::Kernel(k, _, passed, before) if !k.filters.is_empty() => {
                    notes.extend(filter_notes(k, *before, passed));
                }
                Work::Join(step @ PlanStep::Join { label, .. }, _, matches, after) => {
                    notes.push(join_note(label, step, *after, matches));
                }
                Work::Expect(..) => notes.extend(checked.next()),
                _ => {}
            }
        }
        notes.extend(extra);
        Start { table: out, steps, value, notes }
    }
}

/// Finds the number of a group by its keys, which are in the columns of `Groups`. There can be many
/// millions, so none has memory of its own.
#[derive(Default)]
struct Numbers {
    /// One more than the number of a group, or 0. There is always room.
    slots: Vec<u32>,
    hashes: Vec<u64>,
}

impl Numbers {
    /// The number of the group with the keys in row `row` of `new`. A new one is added.
    fn of(&mut self, columns: &mut [Vec<i64>], new: &[Column], row: usize) -> u32 {
        if self.hashes.len() * 2 >= self.slots.len() {
            self.slots = vec![0; (self.slots.len() * 2).max(1 << 10)];
            for (i, hash) in self.hashes.iter().enumerate() {
                let mut at = *hash as usize & (self.slots.len() - 1);
                while self.slots[at] != 0 {
                    at = (at + 1) & (self.slots.len() - 1);
                }
                self.slots[at] = i as u32 + 1;
            }
        }
        let hash = new.iter().fold(0u64, |h, c| {
            let h = (h ^ c[row] as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            h ^ (h >> 32)
        });
        let mut at = hash as usize & (self.slots.len() - 1);
        while let Some(group) = (self.slots[at] as usize).checked_sub(1) {
            if self.hashes[group] == hash
                && columns.iter().zip(new).all(|(c, n)| c[group] == n[row])
            {
                return group as u32;
            }
            at = (at + 1) & (self.slots.len() - 1);
        }
        columns.iter_mut().zip(new).for_each(|(c, n)| c.push(n[row]));
        self.hashes.push(hash);
        self.slots[at] = self.hashes.len() as u32;
        self.hashes.len() as u32 - 1
    }
}

/// Aggregates that grow with every batch.
pub struct Groups<'a> {
    keys: usize,
    aggs: &'a [AggCall],
    numbers: Numbers,
    /// The keys of each group, by column.
    columns: Vec<Vec<i64>>,
    /// `None` counts rows.
    states: Vec<Option<Box<dyn Running>>>,
    counts: Vec<i64>,
    rows: usize,
}

impl<'a> Groups<'a> {
    pub fn new(keys: usize, aggs: &'a [AggCall]) -> Self {
        Groups {
            keys,
            aggs,
            numbers: Numbers::default(),
            columns: vec![Vec::new(); keys],
            states: aggs.iter().map(|a| a.input.map(|_| (a.start)())).collect(),
            counts: vec![0; (keys == 0) as usize],
            rows: 0,
        }
    }

    pub fn add(&mut self, batch: &Table) -> bool {
        if batch.rows == 0 {
            return true;
        }
        self.rows += batch.rows;
        let mut ids = vec![0; batch.rows];
        if self.keys > 0 {
            let first;
            (ids, first) = group_ids(&batch.columns[..self.keys], batch.rows);
            let new = pick(&batch.columns[..self.keys], &first);
            let global: Vec<u32> =
                (0..first.len()).map(|g| self.numbers.of(&mut self.columns, &new, g)).collect();
            ids.iter_mut().for_each(|g| *g = global[*g as usize]);
            self.counts.resize(self.numbers.hashes.len(), 0);
        }
        ids.iter().for_each(|g| self.counts[*g as usize] += 1);
        for (state, agg) in self.states.iter_mut().zip(self.aggs) {
            if let (Some(state), Some(i)) = (state, agg.input) {
                state.add(batch.columns[i].values(), &ids, self.counts.len());
            }
        }
        true
    }

    /// The keys, and how many rows have each.
    pub fn counted(self, schema: Arc<Schema>) -> (Table, Vec<i64>) {
        let columns = self.columns.into_iter().map(Into::into).collect();
        (Table { schema, columns, rows: self.counts.len(), large: None }, self.counts)
    }

    fn table(self, schema: Arc<Schema>, line: usize) -> Table {
        let mut columns: Vec<Column> = self.columns.into_iter().map(Into::into).collect();
        for (state, agg) in self.states.into_iter().zip(self.aggs) {
            columns.push(Column::from(match state {
                Some(state) => {
                    if self.rows == 0 && self.keys == 0 {
                        stop_at_no_rows(agg, line);
                    }
                    state.finish()
                }
                None => self.counts.clone(),
            }));
        }
        Table { schema, columns, rows: self.counts.len(), large: None }
    }
}

/// A file that is written batch by batch. It gets its name when it is
/// complete, so a script can save to the file that it reads.
struct Output {
    path: PathBuf,
    unfinished: PathBuf,
    to: Target,
}

enum TextWriter {
    Plain(BufWriter<File>),
    #[cfg(not(target_arch = "wasm32"))]
    Gzip(Box<flate2::write::GzEncoder<BufWriter<File>>>),
}

impl TextWriter {
    fn new(path: &Path, gzip: bool) -> std::io::Result<Self> {
        if gzip {
            #[cfg(not(target_arch = "wasm32"))]
            {
                let out = BufWriter::new(files::start_unfinished(path)?);
                let encoder = flate2::write::GzEncoder::new(out, Default::default());
                return Ok(Self::Gzip(Box::new(encoder)));
            }
            #[cfg(target_arch = "wasm32")]
            return Err(std::io::Error::other(files::GZIP_NOT_HERE));
        }
        Ok(Self::Plain(BufWriter::new(File::create(path)?)))
    }

    fn write_all(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        match self {
            Self::Plain(file) => file.write_all(bytes),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Gzip(encoder) => encoder.write_all(bytes),
        }
    }

    fn finish(self) -> std::io::Result<()> {
        match self {
            Self::Plain(mut file) => file.flush(),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Gzip(encoder) => encoder.finish()?.flush(),
        }
    }
}

enum Target {
    Csv(TextWriter, PathBuf),
    /// Whether it is a list, and whether it has rows already.
    Json(TextWriter, bool, bool),
    #[cfg(not(target_arch = "wasm32"))]
    Parquet(pq::Writer),
    #[cfg(not(target_arch = "wasm32"))]
    Excel(Box<excel::Writer>),
}

impl Output {
    fn new(path: &str, schema: &Schema) -> Output {
        let path = PathBuf::from(path);
        let mut unfinished = path.clone().into_os_string();
        unfinished.push(".unfinished");
        let unfinished = PathBuf::from(unfinished);
        let gzip = files::gzip_name(&path).unwrap_or_else(|e| failed(&path, e));
        let name = gzip.unwrap_or(&path);
        let format = Format::of(name);
        #[cfg(not(target_arch = "wasm32"))]
        if let Format::Parquet | Format::Excel = format {
            let to = if format == Format::Parquet {
                pq::Writer::new(&unfinished, schema).map(Target::Parquet)
            } else {
                files::can_write_excel(&path)
                    .and_then(|_| excel::Writer::new(schema))
                    .map(|w| Target::Excel(Box::new(w)))
            };
            let to = to.unwrap_or_else(|e| failed(&path, e));
            files::is_unfinished(&unfinished);
            return Output { path, unfinished, to };
        }
        let start = || {
            let mut file = TextWriter::new(&unfinished, gzip.is_some())?;
            Ok(match format {
                Format::Json => {
                    file.write_all(b"[\n")?;
                    Target::Json(file, true, false)
                }
                Format::JsonLines => Target::Json(file, false, false),
                _ => {
                    file.write_all(&csv::header(schema, name))?;
                    Target::Csv(file, name.to_owned())
                }
            })
        };
        let to = start().unwrap_or_else(|e: std::io::Error| failed(&path, e));
        files::is_unfinished(&unfinished);
        Output { path, unfinished, to }
    }

    fn add(&mut self, batch: &Table) {
        let done = match &mut self.to {
            Target::Json(file, in_list, started) => {
                let rows = json::rows(batch, *in_list, !*started);
                *started |= batch.rows > 0;
                file.write_all(rows.as_bytes()).map_err(|e| e.to_string())
            }
            Target::Csv(file, name) => {
                file.write_all(&csv::rows(batch, name)).map_err(|e| e.to_string())
            }
            #[cfg(not(target_arch = "wasm32"))]
            Target::Parquet(writer) => writer.add(batch),
            #[cfg(not(target_arch = "wasm32"))]
            Target::Excel(writer) => writer.add(batch),
        };
        done.unwrap_or_else(|e| failed(&self.path, e));
    }

    fn finish(self) {
        let done = match self.to {
            Target::Csv(file, _) => file.finish().map_err(|e| e.to_string()),
            Target::Json(mut file, in_list, _) => {
                let end: &[u8] = if in_list { b"\n]\n" } else { b"" };
                file.write_all(end).and_then(|_| file.finish()).map_err(|e| e.to_string())
            }
            #[cfg(not(target_arch = "wasm32"))]
            Target::Parquet(writer) => writer.finish(),
            #[cfg(not(target_arch = "wasm32"))]
            Target::Excel(writer) => writer.finish(&self.unfinished),
        };
        let done = done
            .and_then(|_| std::fs::rename(&self.unfinished, &self.path).map_err(|e| e.to_string()));
        done.unwrap_or_else(|e| failed(&self.path, e));
        files::is_finished(&self.unfinished);
    }
}

fn failed(path: &Path, e: impl std::fmt::Display) -> ! {
    stop(&format!("cannot save {}: {e}", path.display()))
}
