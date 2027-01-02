//! Files that are not kept in memory. Checking the script reads such a file
//! once for its schema; every pipeline on it then reads it again, a batch of
//! rows at a time, and only the columns that it uses.
use crate::aggregates::Running;
use crate::csv::{self, Layout};
use crate::engine::{Engine, pick, run_kernel, show, stop_at_no_rows};
use crate::files::{self, Format};
use crate::host::stop;
use crate::ir::{AggCall, Plan, PlanStep};
use crate::json;
use crate::keys::group_ids;
use crate::page;
use crate::table::{Column, SHOWN, Table};
use crate::text::{self, FastMap};
use crate::types::*;
#[cfg(not(target_arch = "wasm32"))]
use crate::{excel, pq};
use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Files of at least this many bytes are read in batches.
const LARGE: u64 = 1 << 30;
const BATCH: usize = 128 << 20;
const LONGEST_ROW: usize = 1 << 30;

/// For testing: `QUARTILE_BATCH` reads every file in batches of so many bytes.
fn batch_for_testing() -> Option<usize> {
    std::env::var("QUARTILE_BATCH").ok()?.parse().ok().filter(|n| *n > 0)
}

#[derive(Debug)]
pub struct Large {
    path: PathBuf,
    /// The header of a CSV file; `None` for a Parquet file.
    layout: Option<Layout>,
    bases: Vec<Base>,
    size: u64,
}

pub fn is_large(path: &Path) -> bool {
    if !matches!(Format::of(path), Format::Csv | Format::Parquet) {
        return false;
    }
    let size = std::fs::metadata(path).ok().filter(|m| m.is_file()).map(|m| m.len());
    size.is_some_and(|n| n >= LARGE || batch_for_testing().is_some())
}

/// Reads a file for its schema.
pub fn open(path: &Path) -> Result<Table, String> {
    #[cfg(not(target_arch = "wasm32"))]
    if Format::of(path) == Format::Parquet {
        let size = std::fs::metadata(path).map_or(0, |m| m.len());
        let (schema, rows) = pq::scan(path)?;
        let large = Large { path: path.into(), layout: None, bases: vec![], size };
        let large = Some(Arc::new(large));
        return Ok(Table { schema: Arc::new(schema), columns: vec![], rows, large });
    }
    let mut batches = Batches::new(path)?;
    let size = batches.file.metadata().map_err(|e| batches.failed(e))?.len();
    let Some(first) = batches.next()? else { return Err("the file is empty".into()) };
    let (layout, start) = Layout::read(first, csv::separator(path))?;
    let mut scan = csv::Scan::new(&layout);
    scan.add(&first[start..], 1 + csv::lines(&first[..start]), &layout)?;
    loop {
        let line = batches.line;
        let Some(text) = batches.next()? else { break };
        scan.add(text, line, &layout)?;
    }
    let (schema, rows) = scan.finish(&layout);
    let bases = schema.iter().map(|f| f.ty.base).collect();
    let large = Large { path: path.into(), layout: Some(layout), bases, size };
    Ok(Table { schema: Arc::new(schema), columns: vec![], rows, large: Some(Arc::new(large)) })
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

/// Calls `f` with every batch until it returns false. Columns that are not
/// needed are left empty.
fn each_batch(table: &Table, needed: &[bool], mut f: impl FnMut(Table) -> bool) {
    let large = table.large.as_ref().unwrap();
    let name = large.path.display();
    let changed = || -> ! { stop(&format!("{name} changed while the script was running")) };
    let size = std::fs::metadata(&large.path).map_or(0, |m| m.len());
    if size != large.size {
        changed();
    }
    let Some(layout) = &large.layout else {
        #[cfg(not(target_arch = "wasm32"))]
        pq::each_group(&large.path, &table.schema, needed, |columns, rows| {
            f(Table { schema: table.schema.clone(), columns, rows, large: None })
        })
        .unwrap_or_else(|e| stop(&e));
        return;
    };
    let mut batches = Batches::new(&large.path).unwrap_or_else(|e| stop(&e));
    let mut is_first = true;
    loop {
        let text = match batches.next() {
            Ok(Some(text)) => text,
            Ok(None) => return,
            Err(e) => stop(&e),
        };
        let start = if is_first {
            Layout::read(text, csv::separator(&large.path)).map_or(0, |l| l.1)
        } else {
            0
        };
        is_first = false;
        let read = csv::read_known(&text[start..], layout, &large.bases, needed);
        let Some((columns, rows)) = read else { changed() };
        let batch = Table { schema: table.schema.clone(), columns, rows, large: None };
        if !f(batch) {
            return;
        }
    }
}

/// Puts batches together again.
#[derive(Default)]
struct Collected {
    columns: Vec<Vec<i64>>,
    rows: usize,
}

impl Collected {
    fn add(&mut self, batch: &Table, limit: usize) {
        self.columns.resize_with(batch.columns.len(), Vec::new);
        let n = batch.rows.min(limit);
        for (all, new) in self.columns.iter_mut().zip(&batch.columns) {
            all.extend_from_slice(&new[..n.min(new.len())]);
        }
        self.rows += n;
    }
    fn table(self, schema: Arc<Schema>) -> Table {
        let mut columns: Vec<Column> = self.columns.into_iter().map(Arc::new).collect();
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
    each_batch(table, &vec![true; table.schema.len()], |batch| {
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
        each_batch(table, &needed, |batch| look(&batch.columns[column]));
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
    /// Does as many steps of a plan as work batch by batch.
    pub fn start_large(
        &self,
        number: usize,
        plan: &Plan,
        table: &Table,
        captures: *const i64,
    ) -> Start {
        let kernel = match &plan.steps[0] {
            PlanStep::Kernel(k) => Some(k),
            _ => None,
        };
        let compiled = self.kernels.as_ref().and_then(|k| k[number].first());
        let needed = match kernel {
            Some(k) => (0..table.schema.len()).map(|i| k.reads.contains(&i)).collect(),
            None => vec![true; table.schema.len()],
        };
        let schema = kernel.map_or(&table.schema, |k| &k.schema).clone();
        let mut passed = vec![0; kernel.map_or(0, |k| k.filters.len())];
        let mut read = 0;
        let mut each = |f: &mut dyn FnMut(Table) -> bool| {
            each_batch(table, &needed, |batch| {
                read += batch.rows;
                f(match kernel {
                    Some(k) => {
                        let (t, kept) = run_kernel(k, compiled, &self.funcs, &batch, captures);
                        passed.iter_mut().zip(kept).for_each(|(a, b)| *a += b);
                        t
                    }
                    None => batch,
                })
            })
        };

        let mut steps = kernel.is_some() as usize;
        let mut value = None;
        let mut extra = Vec::new();
        let rest = &plan.steps[steps..];
        let only_output = rest.iter().all(|s| matches!(s, PlanStep::Show | PlanStep::Save(_)));
        let table = match rest.first() {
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
                extra.push(format!("take: kept {} rows and stopped reading", all.rows));
                all.table(schema)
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
                steps = plan.steps.len();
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
        let mut notes = vec![format!("read {read} rows in batches")];
        let mut left = read as i64;
        for (label, n) in kernel.iter().flat_map(|k| &k.filters).zip(passed) {
            notes.push(format!("{label}: kept {n} of {left} rows"));
            left = n;
        }
        notes.extend(extra);
        Start { table, steps, value, notes }
    }
}

/// Aggregates that grow with every batch.
struct Groups<'a> {
    keys: usize,
    aggs: &'a [AggCall],
    numbers: FastMap<Vec<i64>, u32>,
    /// The keys of each group, by column.
    columns: Vec<Vec<i64>>,
    /// `None` counts rows.
    states: Vec<Option<Box<dyn Running>>>,
    counts: Vec<i64>,
    rows: usize,
}

impl<'a> Groups<'a> {
    fn new(keys: usize, aggs: &'a [AggCall]) -> Self {
        Groups {
            keys,
            aggs,
            numbers: FastMap::default(),
            columns: vec![Vec::new(); keys],
            states: aggs.iter().map(|a| a.input.map(|_| (a.start)())).collect(),
            counts: vec![0; (keys == 0) as usize],
            rows: 0,
        }
    }

    fn add(&mut self, batch: &Table) -> bool {
        if batch.rows == 0 {
            return true;
        }
        self.rows += batch.rows;
        let mut ids = vec![0; batch.rows];
        if self.keys > 0 {
            let first;
            (ids, first) = group_ids(&batch.columns[..self.keys], batch.rows);
            let new = pick(&batch.columns[..self.keys], &first);
            let global: Vec<u32> = (0..first.len())
                .map(|g| {
                    let key: Vec<i64> = new.iter().map(|c| c[g]).collect();
                    let next = self.numbers.len() as u32;
                    *self.numbers.entry(key).or_insert_with_key(|key| {
                        self.columns.iter_mut().zip(key).for_each(|(c, v)| c.push(*v));
                        next
                    })
                })
                .collect();
            ids.iter_mut().for_each(|g| *g = global[*g as usize]);
            self.counts.resize(self.numbers.len(), 0);
        }
        ids.iter().for_each(|g| self.counts[*g as usize] += 1);
        for (state, agg) in self.states.iter_mut().zip(self.aggs) {
            if let (Some(state), Some(i)) = (state, agg.input) {
                state.add(&batch.columns[i], &ids, self.counts.len());
            }
        }
        true
    }

    fn table(self, schema: Arc<Schema>, line: usize) -> Table {
        let mut columns: Vec<Column> = self.columns.into_iter().map(Arc::new).collect();
        for (state, agg) in self.states.into_iter().zip(self.aggs) {
            columns.push(Arc::new(match state {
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
    }
}

fn failed(path: &Path, e: impl std::fmt::Display) -> ! {
    stop(&format!("cannot save {}: {e}", path.display()))
}
