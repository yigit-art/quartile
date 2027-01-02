//! Files that are not kept in memory. Checking the script reads such a file
//! once for its schema; every pipeline on it then reads it again, a batch of
//! rows at a time, and only the columns that it uses.
use crate::aggregates::Running;
use crate::ast::{Part, Promise};
use crate::csv::{self, Layout};
#[cfg(not(target_arch = "wasm32"))]
use crate::disk;
use crate::encoding::{self, Decoder};
use crate::engine::{
    Engine, KernelFn, filter_notes, join, join_note, pick, run_kernel, show, stop_at_matches,
    stop_at_no_rows,
};
use crate::expect::{Check, Matches, RuleKind};
use crate::few;
use crate::files::{self, Format, Wish};
use crate::host::{Clock, stop};
#[cfg(not(target_arch = "wasm32"))]
use crate::import;
use crate::ir::{AggCall, Kernel, Plan, PlanStep, TFunc};
use crate::json;
use crate::kept;
use crate::keys::{self, group_ids};
use crate::later;
use crate::loose;
use crate::many::Piece;
#[cfg(not(target_arch = "wasm32"))]
use crate::memory;
use crate::page;
use crate::parallel;
use crate::skip::{self, Rule, Seen, Skip};
use crate::table::{Column, SHOWN, Table};
use crate::text::{self, FastMap};
use crate::types::*;
#[cfg(not(target_arch = "wasm32"))]
use crate::{excel, pq};
use encoding_rs::Encoding;
use std::cell::Cell;
use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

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
    /// Not large, but not read yet.
    Kept(later::Columns),
}

impl Large {
    /// Describes files for the next run.
    pub fn note(&self, notes: &mut kept::Notes) {
        match self {
            Large::File(path, stamp, layout) => {
                notes.number(0);
                notes.text(&path.to_string_lossy());
                notes.number(stamp.size as i64);
                let time =
                    stamp.modified.and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok());
                notes.number(time.map_or(-1, |t| t.as_nanos() as i64));
                notes.number(layout.is_some() as i64);
                if let Some((layout, bases)) = layout {
                    layout.note(notes);
                    bases.iter().for_each(|b| notes.number(kept::number_of(*b)));
                }
            }
            Large::Pieces(pieces) => {
                notes.number(1);
                notes.number(pieces.len() as i64);
                pieces.iter().for_each(|p| p.note(notes));
            }
            // These do not come from `load`.
            _ => notes.number(2),
        }
    }

    pub fn from_notes(notes: &mut kept::Reading) -> Option<Large> {
        Some(match notes.number()? {
            0 => {
                let path = PathBuf::from(notes.text()?);
                let size = notes.number()? as u64;
                let time = notes.number()?;
                let time = u64::try_from(time).ok().map(Duration::from_nanos);
                let modified = time.map(|t| SystemTime::UNIX_EPOCH + t);
                let layout = match notes.number()? {
                    0 => None,
                    _ => {
                        let layout = Layout::from_notes(notes)?;
                        let bases = (0..layout.len()).map(|_| notes.base()).collect::<Option<_>>();
                        Some((layout, bases?))
                    }
                };
                let stamp = Stamp { size, modified };
                // The time may have been finer than the notes.
                if Stamp::of(&path).as_ref() != Some(&stamp) {
                    return None;
                }
                Large::File(path, stamp, layout)
            }
            1 => {
                let count = notes.size()?;
                Large::Pieces((0..count).map(|_| Piece::from_notes(notes)).collect::<Option<_>>()?)
            }
            _ => return None,
        })
    }
}

/// A table that was kept, with the columns that are needed in memory. Others stay as they are.
pub fn at_hand(table: &Arc<Table>, needed: impl FnOnce() -> Vec<bool>) -> Arc<Table> {
    match table.large.as_deref() {
        Some(Large::Kept(kept)) => {
            let columns = kept.read(&needed());
            Arc::new(Table { schema: table.schema.clone(), columns, rows: table.rows, large: None })
        }
        _ => table.clone(),
    }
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
pub fn open(path: &Path, part: &Part, wish: &Wish) -> Result<Table, String> {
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
    let mut file = File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut start = Vec::new();
    let read = (&mut file).take(4).read_to_end(&mut start);
    read.map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let encoding = encoding::of(&start, part)?;
    let mut batches = Batches::new(path, encoding)?;
    let Some(first) = batches.next()? else { return Err("the file is empty".into()) };
    let (mut layout, start) = Layout::read(first, csv::separator(path))?;
    layout.encoding = encoding;
    let mut scan = csv::Scan::new(&mut layout, wish.types);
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
    /// For files that are not UTF-8.
    decoder: Option<Decoder>,
    size: usize,
    ended: bool,
    /// The line on which the next batch starts, counted from 1.
    line: usize,
}

impl<'a> Batches<'a> {
    fn new(path: &'a Path, encoding: Option<&'static Encoding>) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let size = batch_for_testing().unwrap_or(BATCH);
        let sep = csv::separator(path);
        let decoder = encoding.map(Decoder::new);
        Ok(Batches {
            path,
            sep,
            file,
            buffer: Vec::new(),
            used: 0,
            decoder,
            size,
            ended: false,
            line: 1,
        })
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
                let mut raw = Vec::new();
                let to = if self.decoder.is_some() { &mut raw } else { &mut self.buffer };
                let n = more.read_to_end(to);
                self.ended = n.map_err(|e| self.failed(e))? < self.size;
                if let Some(decoder) = &mut self.decoder {
                    decoder.add(&raw, self.ended, &mut self.buffer)?;
                }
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
            encoding::not_utf8(&self.buffer[..self.used], e.valid_up_to(), self.line)
        })?;
        self.line += csv::lines(text);
        Ok(Some(text))
    }
}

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
        Large::Kept(kept) => {
            let (schema, columns) = (table.schema.clone(), kept.read(needed));
            f(Table { schema, columns, rows: table.rows, large: None });
            return;
        }
    };
    let check = || {
        if Stamp::of(path).as_ref() != Some(stamp) {
            stop(&changed(path));
        }
    };
    check();
    let Some((layout, bases)) = layout else {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let of_rows = skip.rows.map(|(columns, none_stays)| {
                let schema = &table.schema;
                let f = move |columns, rows| {
                    none_stays(&Table { schema: schema.clone(), columns, rows, large: None })
                };
                (columns.to_vec(), Box::new(f) as _)
            });
            let source = pq::Source {
                path,
                schema: &table.schema,
                needed: needed.to_vec(),
                skip: Box::new(skip.part),
                rows: of_rows,
            };
            pq::each_group(vec![source], |_, columns, rows| {
                check();
                f(Table { schema: table.schema.clone(), columns, rows, large: None })
            })
            .unwrap_or_else(|(_, e)| {
                check();
                stop(&e)
            });
        }
        return;
    };
    let mut batches = Batches::new(path, layout.encoding).unwrap_or_else(|e| stop(&e));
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
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(files) = pieces.iter().map(parquet).collect::<Option<Vec<_>>>() {
        return each_file(table, pieces, &files, needed, skip, f);
    }
    let mut more = true;
    for piece in pieces {
        let of_piece = |rows: usize, seen: &dyn Fn(usize) -> Seen| {
            (skip.part)(rows, &|c| piece.seen(c, &table.schema, seen))
        };
        // A file without a column has nothing for a filter on it.
        if of_piece(piece.table.rows, &|_| Seen::Unknown) {
            continue;
        }
        each_batch(
            &piece.table,
            &piece.needed(needed),
            Skip { part: &of_piece, rows: None },
            &mut |batch: Table| {
                more = f(piece.fit(&batch, &table.schema, needed));
                more
            },
        );
        if !more {
            return;
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn parquet(piece: &Piece) -> Option<(&PathBuf, &Stamp)> {
    match piece.table.large.as_deref() {
        Some(Large::File(path, stamp, None)) => Some((path, stamp)),
        _ => None,
    }
}

/// Like `each_piece`, for Parquet. Several files are read at once.
#[cfg(not(target_arch = "wasm32"))]
fn each_file(
    table: &Table,
    pieces: &[Piece],
    files: &[(&PathBuf, &Stamp)],
    needed: &[bool],
    skip: Skip,
    f: &mut dyn FnMut(Table) -> bool,
) {
    let check = |i: usize| {
        let (path, stamp) = files[i];
        if Stamp::of(path).as_ref() != Some(stamp) {
            stop(&changed(path));
        }
    };
    let mut sources = Vec::new();
    for (piece, (path, _)) in pieces.iter().zip(files) {
        sources.push(pq::Source {
            path,
            schema: &piece.table.schema,
            needed: piece.needed(needed),
            skip: Box::new(move |rows, seen| {
                (skip.part)(rows, &|c| piece.seen(c, &table.schema, seen))
            }),
            rows: skip.rows.map(|(needed, none_stays)| {
                let f = move |columns, rows| {
                    let schema = piece.table.schema.clone();
                    let batch = Table { schema, columns, rows, large: None };
                    none_stays(&piece.fit(&batch, &table.schema, needed))
                };
                (piece.needed(needed), Box::new(f) as _)
            }),
        });
    }
    pq::each_group(sources, |i, columns, rows| {
        check(i);
        let schema = pieces[i].table.schema.clone();
        let batch = Table { schema, columns, rows, large: None };
        f(pieces[i].fit(&batch, &table.schema, needed))
    })
    .unwrap_or_else(|(i, e)| {
        check(i);
        stop(&e)
    });
}

/// Puts batches together again.
#[derive(Default)]
pub struct Collected {
    /// What each batch had.
    columns: Vec<Vec<Column>>,
    rows: usize,
}

#[cfg(target_arch = "wasm32")]
fn check_memory(_: usize, _: Option<&PlanStep>, _: usize) {}

/// Stops before the system ends the program, which would not say why. `size` is how much a step
/// keeps until now, if that is known.
#[cfg(not(target_arch = "wasm32"))]
fn check_memory(size: usize, step: Option<&PlanStep>, line: usize) {
    // Joining the pieces of a column needs some more.
    let Some(free) = memory::is_short(size / 8) else { return };
    let what = match step.and_then(verb) {
        Some(verb) => format!("`{verb}` on {}", import::at(line)),
        None => "this script".into(),
    };
    let size = match size {
        0 => String::new(),
        n => format!(", {} until now", memory::text(n as u64)),
    };
    stop(&format!(
        "there is not enough memory: {what} keeps what it needs there{size}, and only {} are free; \
         use `where` and `select` first to give it fewer rows and columns",
        memory::text(free)
    ))
}

/// How a script calls a step that keeps rows.
#[cfg(not(target_arch = "wasm32"))]
pub fn verb(step: &PlanStep) -> Option<&'static str> {
    Some(match step {
        PlanStep::Window { .. } => "window",
        PlanStep::Pivot { .. } => "pivot",
        PlanStep::Unpivot { .. } => "unpivot",
        PlanStep::Complete { .. } => "complete",
        PlanStep::Distinct(_) => "distinct",
        PlanStep::Sort(_) => "sort",
        PlanStep::Join { .. } => "join",
        PlanStep::Group { .. } => "group",
        PlanStep::Compute(_) => "compute",
        PlanStep::Stat(stat, _) => stat.name(),
        PlanStep::Expect { .. } => "expect",
        _ => return None,
    })
}

impl Collected {
    fn size(&self) -> usize {
        self.columns.iter().flatten().map(Column::size).sum()
    }

    pub fn add(&mut self, batch: &Table, limit: usize) {
        self.columns.resize_with(batch.columns.len(), Vec::new);
        let n = batch.rows.min(limit);
        for (all, new) in self.columns.iter_mut().zip(&batch.columns) {
            all.push(new.first(n));
        }
        self.rows += n;
    }
    pub fn table(self, schema: Arc<Schema>) -> Table {
        let join = |(parts, field): (Vec<Column>, &Field)| Column::join(parts, field.ty.base);
        let mut columns: Vec<Column> = self.columns.into_iter().zip(&*schema).map(join).collect();
        // Without any batch there are no columns yet.
        columns.resize_with(schema.len(), Default::default);
        Table { schema, columns, rows: self.rows, large: None }
    }
}

/// The whole table in memory, for a step that cannot do without.
pub fn whole(table: &Arc<Table>) -> Arc<Table> {
    let table = &at_hand(table, || vec![true; table.schema.len()]);
    if table.large.is_none() {
        return table.clone();
    }
    let mut all = Collected::default();
    each_batch(table, &vec![true; table.schema.len()], Skip::NOTHING, &mut |batch| {
        all.add(&batch, usize::MAX);
        check_memory(all.size(), None, 0);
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
        let usual = loose::column(&table.columns[column], base);
        look(usual.as_ref().unwrap_or(&table.columns[column]));
    } else {
        let needed: Vec<bool> = (0..table.schema.len()).map(|i| i == column).collect();
        each_batch(table, &needed, Skip::NOTHING, &mut |batch| look(&batch.columns[column]));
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
    Expect(Check<'a>),
}

/// The first steps of a pipeline on a large file.
pub struct Start {
    pub table: Table,
    /// How many steps are done.
    pub steps: usize,
    /// The single value of a finished `compute`.
    pub value: Option<i64>,
    pub notes: Vec<String>,
    /// Complete files that do not have their names yet.
    files: Vec<Output>,
    /// How often to show the table.
    shows: usize,
    /// How long it would have taken alone, or a little more.
    pub took: Duration,
}

impl Start {
    /// Gives files their names, and shows the table.
    pub fn publish(&mut self) {
        self.files.drain(..).for_each(Output::publish);
        (0..std::mem::take(&mut self.shows)).for_each(|_| show(&self.table));
    }
}

/// Whether a step works on any rows, so that it can be done for each batch.
pub fn is_for_any_rows(step: &PlanStep) -> bool {
    match step {
        PlanStep::Kernel(_) | PlanStep::Join { .. } => true,
        // Only the end shows which rows are not unique, and then they are needed again.
        PlanStep::Expect { rules, save: Some(_), .. } => {
            !rules.iter().any(|r| matches!(r.kind, RuleKind::Unique(_)))
        }
        PlanStep::Expect { .. } => true,
        _ => false,
    }
}

pub fn is_output(step: &PlanStep) -> bool {
    matches!(step, PlanStep::Show | PlanStep::Save(_))
}

/// What has to be true of all rows needs a look at all of them.
fn looks_at_all(steps: &[PlanStep]) -> bool {
    let all = |s: &PlanStep| match s {
        PlanStep::Expect { .. } => true,
        PlanStep::Join { promise, .. } => *promise != Promise::default(),
        _ => false,
    };
    steps.iter().take_while(|s| is_for_any_rows(s)).any(all)
}

/// Whether a pipeline never stops reading early.
#[cfg(not(target_arch = "wasm32"))]
pub fn gives_all_rows(plan: &Plan) -> bool {
    let next = plan.steps.iter().find(|s| !is_for_any_rows(s));
    !matches!(next, Some(PlanStep::Take { .. })) || looks_at_all(&plan.steps)
}

/// The columns that a plan needs from a table, after the first `from` steps.
pub fn needed(plan: &Plan, from: usize, table: &Table) -> Vec<bool> {
    let needs = |i| from > 0 || plan.needs.as_ref().is_none_or(|n| n.contains(&i));
    (0..table.schema.len()).map(needs).collect()
}

/// What the filters at the start need. A file may say that a part of it does not have that.
pub fn rules(plan: &Plan, from: usize, capture: &dyn Fn(usize) -> i64) -> Vec<Rule> {
    match plan.steps.get(from) {
        Some(PlanStep::Kernel(k)) => skip::rules(k, capture),
        _ => Vec::new(),
    }
}

/// What becomes of the rows after the steps that are done for each batch.
enum End<'a> {
    Group(Groups<'a>, Arc<Schema>),
    Compute(Groups<'a>),
    Take(Collected, usize),
    #[cfg(not(target_arch = "wasm32"))]
    Sort(disk::Sorter, usize),
    Output {
        top: Collected,
        limit: usize,
        rows: usize,
        files: Vec<Output>,
        shows: usize,
    },
    Collect(Collected),
}

/// The first steps of a pipeline, which gets its rows batch by batch.
pub struct Stream<'a> {
    plan: &'a Plan,
    /// The steps before this one are done.
    from: usize,
    needed: Vec<bool>,
    works: Vec<Work<'a>>,
    end: End<'a>,
    /// Of the rows that get to the end.
    schema: Arc<Schema>,
    funcs: &'a [TFunc],
    captures: *const i64,
    /// Whether to go on if the end has enough rows.
    look_at_all: bool,
    /// How many rows it got.
    read: usize,
}

impl<'a> Stream<'a> {
    /// The steps of a plan after the first `from`. `other` gives the tables of joins.
    pub fn new(
        plan: &'a Plan,
        from: usize,
        kernels: Option<&'a [KernelFn]>,
        funcs: &'a [TFunc],
        table: &Table,
        captures: *const i64,
        other: &dyn Fn(i64) -> Arc<Table>,
    ) -> Self {
        let capture = |i: usize| unsafe { *captures.add(i) };
        let is_kernel = |s: &&PlanStep| matches!(s, PlanStep::Kernel(_));
        let mut compiled =
            kernels.into_iter().flatten().skip(plan.steps[..from].iter().filter(is_kernel).count());
        let all = &plan.steps[from..];
        let works: Vec<Work> = all
            .iter()
            .take_while(|s| is_for_any_rows(s))
            .map(|step| match step {
                PlanStep::Kernel(k) => {
                    Work::Kernel(k, compiled.next(), vec![0; k.filters.len()], 0)
                }
                PlanStep::Join { capture: c, .. } => {
                    Work::Join(step, whole(&other(capture(*c))), Matches::default(), 0)
                }
                PlanStep::Expect { .. } => Work::Expect(Check::new(step, &|c| other(capture(c)))),
                _ => unreachable!(),
            })
            .collect();
        let schema = match all[..works.len()].last() {
            Some(PlanStep::Kernel(k)) => &k.schema,
            Some(PlanStep::Join { schema, .. } | PlanStep::Expect { schema, .. }) => schema,
            _ => &table.schema,
        };
        let schema = schema.clone();
        let rest = &all[works.len()..];
        #[cfg(not(target_arch = "wasm32"))]
        memory::set_step(rest.first().and_then(verb).unwrap_or_default(), plan.line);
        let end = match rest.first() {
            Some(PlanStep::Group { keys, aggs, schema }) => {
                End::Group(Groups::new(*keys, aggs), schema.clone())
            }
            Some(PlanStep::Compute(agg)) => End::Compute(Groups::new(0, std::slice::from_ref(agg))),
            Some(PlanStep::Take { capture: c }) => {
                End::Take(Collected::default(), capture(*c).max(0) as usize)
            }
            #[cfg(not(target_arch = "wasm32"))]
            Some(PlanStep::Sort(by)) => {
                let limit = match rest.get(1) {
                    Some(PlanStep::Take { capture: c }) => capture(*c).max(0) as usize,
                    _ => usize::MAX,
                };
                End::Sort(disk::Sorter::new(schema.clone(), by, limit), limit)
            }
            _ if plan.unused && rest.iter().all(is_output) => End::Output {
                top: Collected::default(),
                limit: if page::is_on() { page::ROWS } else { SHOWN },
                rows: 0,
                files: rest
                    .iter()
                    .filter_map(|s| match s {
                        PlanStep::Save(path) => Some(Output::new(path, &schema)),
                        _ => None,
                    })
                    .collect(),
                shows: rest.iter().filter(|s| matches!(s, PlanStep::Show)).count(),
            },
            _ => End::Collect(Collected::default()),
        };
        Stream {
            plan,
            from,
            needed: needed(plan, from, table),
            works,
            end,
            schema,
            funcs,
            captures,
            look_at_all: looks_at_all(all),
            read: 0,
        }
    }

    /// Counts rows that the first filters do not let through.
    fn pass(&mut self, rows: usize) {
        self.read += rows;
        if let Some(Work::Kernel(.., before)) = self.works.first_mut() {
            *before += rows;
        }
    }

    /// Whether it needs more.
    pub fn add(&mut self, mut batch: Table) -> bool {
        self.read += batch.rows;
        // Others may need more columns.
        for (column, needed) in batch.columns.iter_mut().zip(&self.needed) {
            if !needed {
                *column = Column::default();
            }
        }
        for work in &mut self.works {
            batch = match work {
                Work::Kernel(k, compiled, passed, before) => {
                    *before += batch.rows;
                    let (t, kept) = run_kernel(k, *compiled, self.funcs, &batch, self.captures);
                    passed.iter_mut().zip(kept).for_each(|(a, b)| *a += b);
                    t
                }
                Work::Join(step, other, all, after) => {
                    let (t, matches) = join(&batch, other, step);
                    if let PlanStep::Join { left, .. } = step {
                        all.add(matches, &batch, left);
                    }
                    *after += t.rows;
                    t
                }
                Work::Expect(check) => check.add(&batch, false),
            };
        }
        let next = self.plan.steps.get(self.from + self.works.len());
        let more = match &mut self.end {
            End::Group(groups, _) | End::Compute(groups) => {
                let more = groups.add(&batch);
                check_memory(0, next, self.plan.line);
                more
            }
            End::Take(all, n) => {
                all.add(&batch, *n - all.rows);
                all.rows < *n
            }
            #[cfg(not(target_arch = "wasm32"))]
            End::Sort(sorter, _) => {
                sorter.add(&batch);
                true
            }
            End::Output { top, limit, rows, files, .. } => {
                top.add(&batch, *limit - top.rows);
                *rows += batch.rows;
                files.iter_mut().for_each(|f| f.add(&batch));
                true
            }
            End::Collect(all) => {
                all.add(&batch, usize::MAX);
                check_memory(all.size(), next, self.plan.line);
                true
            }
        };
        more || self.look_at_all
    }

    /// Call it after the last batch. What it did is only to be seen after `publish`.
    pub fn finish(mut self) -> Start {
        let mut checked = Vec::new();
        for work in &mut self.works {
            match work {
                Work::Join(step, _, matches, _) => stop_at_matches(step, matches),
                Work::Expect(check) => {
                    checked.push(check.finish().unwrap_or_else(|e| stop(&e)));
                }
                _ => {}
            }
        }
        let mut steps = self.works.len();
        let mut value = None;
        let mut extra = Vec::new();
        let (mut done, mut shown) = (Vec::new(), 0);
        let schema = self.schema;
        let table = match self.end {
            End::Group(groups, schema) => {
                steps += 1;
                let t = groups.table(schema, self.plan.line);
                extra.push(format!("group: became {} rows", t.rows));
                t
            }
            End::Compute(groups) => {
                steps += 1;
                let t = groups.table(schema, self.plan.line);
                value = Some(t.columns[0][0]);
                t
            }
            End::Take(all, _) => {
                steps += 1;
                let end = if self.look_at_all { "" } else { " and stopped reading" };
                extra.push(format!("take: kept {} rows{end}", all.rows));
                all.table(schema)
            }
            #[cfg(not(target_arch = "wasm32"))]
            End::Sort(sorter, limit) => {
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
            End::Output { top, rows, mut files, shows, .. } => {
                files.iter_mut().for_each(Output::finish);
                steps += files.len() + shows;
                (done, shown) = (files, shows);
                Table { rows, ..top.table(schema) }
            }
            End::Collect(all) => {
                #[cfg(not(target_arch = "wasm32"))]
                if let Some(verb) = self.plan.steps.get(self.from + self.works.len()).and_then(verb)
                {
                    let (rows, size) = (all.rows, memory::text(all.size() as u64));
                    extra.push(format!(
                        "{verb}: needs all {rows} rows in memory, which take {size}"
                    ));
                }
                all.table(schema)
            }
        };
        let mut notes = Vec::new();
        let mut checked = checked.into_iter();
        for work in &self.works {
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
        Start { table, steps, value, notes, files: done, shows: shown, took: Duration::ZERO }
    }
}

impl Engine {
    /// Does as many steps of a plan as work batch by batch, after the first `from`. Later pipelines
    /// of the script on the same file get the batches as well.
    pub fn start_large(
        &mut self,
        number: usize,
        plan: &Plan,
        from: usize,
        table: &Arc<Table>,
        captures: *const i64,
    ) -> Start {
        #[cfg(not(target_arch = "wasm32"))]
        if from == 0
            && let Some(mut start) = self.ready.remove(&number)
        {
            stop_if_changed(table);
            start.notes.insert(0, "read the file together with an earlier pipeline".into());
            return start;
        }
        let clock = Clock::start();
        #[cfg(not(target_arch = "wasm32"))]
        let followers = if from == 0 { self.followers(number, table) } else { vec![] };
        let kernels = self.kernels.as_ref().map(|k| &k[number][..]);
        let other = |id: i64| loose::whole(self.tables[id as usize].clone());
        let mut stream = Stream::new(plan, from, kernels, &self.funcs, table, captures, &other);
        let rules = rules(plan, from, &|i| unsafe { *captures.add(i) });
        #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
        let mut all_needed = stream.needed.clone();
        let skipped = Cell::new(0);
        let skip = |rows: usize, seen: &dyn Fn(usize) -> Seen| {
            let can_skip = |rules: &[Rule]| !rules.iter().all(|r| r.can_be_true(seen));
            let skip = can_skip(&rules);
            #[cfg(not(target_arch = "wasm32"))]
            let skip = skip && followers.iter().all(|f| can_skip(&f.rules));
            skipped.update(|all| all + if skip { rows } else { 0 });
            skip
        };
        #[cfg(not(target_arch = "wasm32"))]
        for follower in &followers {
            all_needed.iter_mut().zip(&follower.needed).for_each(|(a, b)| *a |= b);
        }
        // Followers need other rows.
        #[cfg(not(target_arch = "wasm32"))]
        let alone = followers.is_empty();
        #[cfg(target_arch = "wasm32")]
        let alone = true;
        let mut in_rules = vec![false; all_needed.len()];
        rules.iter().for_each(|r| r.columns(&mut in_rules));
        let more = all_needed.iter().zip(&in_rules).any(|(needed, rule)| *needed && !rule);
        let looked = Cell::new(0);
        let none_stays = |t: &Table| {
            let none = skip::none_fits(&rules, t);
            looked.update(|all| all + if none { t.rows } else { 0 });
            none
        };
        let rows =
            (alone && more && !rules.is_empty()).then_some((&in_rules[..], &none_stays as _));
        let skip = Skip { part: &skip, rows };
        each_batch(table, &all_needed, skip, &mut |batch| {
            #[cfg(not(target_arch = "wasm32"))]
            followers.iter().for_each(|f| f.give(&batch));
            stream.add(batch)
        });
        stream.pass(looked.get());
        let read = stream.read;
        let note = match (table.large.as_deref(), skipped.get()) {
            #[cfg(not(target_arch = "wasm32"))]
            (Some(Large::Sorted(s)), _) => {
                format!("read {read} rows in order from {} sorted parts", s.parts())
            }
            (_, 0) => format!("read {read} rows in batches"),
            (_, n) => {
                format!("read {read} rows in batches; the file says that no other {n} can fit")
            }
        };
        let mut start = stream.finish();
        start.notes.insert(0, note);
        #[cfg(not(target_arch = "wasm32"))]
        if !followers.is_empty() {
            let n = followers.len();
            let word = if n == 1 { "pipeline" } else { "pipelines" };
            start.notes[0] += &format!(", also for {n} later {word}");
            self.collect(followers, clock.took());
        }
        start.took = clock.took();
        start
    }
}

/// Stops if a file is not as it was when the script was checked.
#[cfg(not(target_arch = "wasm32"))]
fn stop_if_changed(table: &Table) {
    match table.large.as_deref() {
        Some(Large::File(path, stamp, _)) if Stamp::of(path).as_ref() != Some(stamp) => {
            stop(&changed(path))
        }
        Some(Large::Pieces(pieces)) => pieces.iter().for_each(|p| stop_if_changed(&p.table)),
        _ => {}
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
            states: aggs.iter().map(|a| a.input.map(|_| (a.start)(a.share))).collect(),
            counts: vec![0; (keys == 0) as usize],
            rows: 0,
        }
    }

    pub fn add(&mut self, batch: &Table) -> bool {
        if batch.rows == 0 {
            return true;
        }
        let keys = &batch.columns[..self.keys];
        if let Some(parts) = few::group(keys, self.aggs, &batch.columns, batch.rows) {
            self.add_parts(keys, parts, batch.rows);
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
            self.counts.resize(self.numbers.hashes.len(), 0);
            for (g, n) in global.iter().zip(keys::counts(&ids, first.len())) {
                self.counts[*g as usize] += n;
            }
            if !global.iter().enumerate().all(|(i, g)| i == *g as usize) {
                let parts = parallel::parts(ids.len());
                let size = ids.len().div_ceil(parts);
                parallel::each(ids.chunks_mut(size).collect(), |ids| {
                    ids.iter_mut().for_each(|g| *g = global[*g as usize]);
                });
            }
        } else {
            self.counts[0] += batch.rows as i64;
        }
        for (state, agg) in self.states.iter_mut().zip(self.aggs) {
            if let (Some(state), Some(i)) = (state, agg.input) {
                state.add(batch.columns[i].values(), &ids, self.counts.len());
            }
        }
        true
    }

    /// Adds what the parts of some rows gave.
    pub fn add_parts(&mut self, keys: &[Column], parts: Vec<few::Part>, rows: usize) {
        self.rows += rows;
        for part in parts {
            let new = pick(keys, &part.first);
            let to: Vec<u32> = (0..part.first.len())
                .map(|g| self.numbers.of(&mut self.columns, &new, g))
                .collect();
            self.counts.resize(self.numbers.hashes.len(), 0);
            to.iter().zip(part.counts).for_each(|(g, n)| self.counts[*g as usize] += n);
            for (state, later) in self.states.iter_mut().zip(part.states) {
                if let (Some(state), Some(later)) = (state, later) {
                    state.merge(later, &to, self.counts.len());
                }
            }
        }
    }

    /// The keys, and how many rows have each.
    pub fn counted(self, schema: Arc<Schema>) -> (Table, Vec<i64>) {
        let columns = self.columns.into_iter().map(Into::into).collect();
        (Table { schema, columns, rows: self.counts.len(), large: None }, self.counts)
    }

    pub fn table(self, schema: Arc<Schema>, line: usize) -> Table {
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
    /// `None` once it is complete.
    to: Option<Target>,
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

    fn finish(self) -> std::io::Result<()> {
        match self {
            Self::Plain(mut file) => file.flush(),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Gzip(encoder) => encoder.finish()?.flush(),
        }
    }
}

impl Write for TextWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Plain(file) => file.write(bytes),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Gzip(encoder) => encoder.write(bytes),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Plain(file) => file.flush(),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Gzip(encoder) => encoder.flush(),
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
        let unfinished = unfinished(&path);
        let gzip = files::gzip_name(&path).unwrap_or_else(|e| failed(&path, e));
        let name = gzip.unwrap_or(&path);
        let format = Format::of(name);
        #[cfg(not(target_arch = "wasm32"))]
        if let Format::Parquet | Format::Excel = format {
            let start = || match format {
                Format::Parquet => pq::Writer::new(&unfinished, schema).map(Target::Parquet),
                _ => files::can_write_excel(&path)
                    .and_then(|_| excel::Writer::new(schema))
                    .map(|w| Target::Excel(Box::new(w))),
            };
            let to = files::start(&unfinished, start).unwrap_or_else(|e| failed(&path, e));
            return Output { path, unfinished, to: Some(to) };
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
        let start: &dyn Fn() -> std::io::Result<Target> = &start;
        let to = files::start(&unfinished, start).unwrap_or_else(|e| failed(&path, e));
        Output { path, unfinished, to: Some(to) }
    }

    fn add(&mut self, batch: &Table) {
        let done = match self.to.as_mut().expect("an open file") {
            Target::Json(file, in_list, started) => {
                let rows = json::rows(batch, *in_list, !*started);
                *started |= batch.rows > 0;
                file.write_all(rows.as_bytes()).map_err(|e| e.to_string())
            }
            Target::Csv(file, name) => {
                csv::write_rows(batch, name, file).map_err(|e| e.to_string())
            }
            #[cfg(not(target_arch = "wasm32"))]
            Target::Parquet(writer) => writer.add(batch),
            #[cfg(not(target_arch = "wasm32"))]
            Target::Excel(writer) => writer.add(batch),
        };
        done.unwrap_or_else(|e| failed(&self.path, e));
    }

    /// Writes what is left. The file then waits for its name.
    fn finish(&mut self) {
        let Some(to) = self.to.take() else { return };
        let done = match to {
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
        done.unwrap_or_else(|e| failed(&self.path, e));
    }

    fn publish(self) {
        std::fs::rename(&self.unfinished, &self.path).unwrap_or_else(|e| failed(&self.path, e));
        files::is_finished(&self.unfinished);
    }
}

/// Where a file is until it is complete.
fn unfinished(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".unfinished");
    name.into()
}

/// Removes what was written of a file, so that it can be written again.
#[cfg(not(target_arch = "wasm32"))]
pub fn forget_output(path: &str) {
    files::remove_if_unfinished(&unfinished(path.as_ref()));
}

fn failed(path: &Path, e: impl std::fmt::Display) -> ! {
    stop(&format!("cannot save {}: {e}", path.display()))
}
