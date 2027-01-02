//! What `--watch` keeps from one run to the next: loaded tables, and the tables that the steps of
//! pipelines made. Most changes of a script leave most of its steps as they are.
//!
//! Each has a key, which is made of all that it depends on: the files with their sizes and times, and
//! every step before it with the values that it uses. So nothing old is ever taken for something
//! new; there is only no entry for a new key.
use crate::column::{Codes, Column, How};
use crate::files::{self, Wish};
use crate::host;
use crate::ir::*;
use crate::large::Large;
use crate::loose;
use crate::many;
use crate::table::{Table, value_text};
use crate::text;
use crate::types::*;
use crate::units::Unit;
use crate::window::WindowCall;
use crate::{ast::Part, expect::RuleKind};
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::fs::{self, File};
use std::hash::{DefaultHasher, Hasher};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

/// Where entries are, if they are kept at all.
fn folder() -> Option<&'static Path> {
    static FOLDER: OnceLock<Option<PathBuf>> = OnceLock::new();
    FOLDER.get_or_init(|| std::env::var_os("QUARTILE_KEEP").map(PathBuf::from)).as_deref()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Key(u128);

impl Key {
    fn of(before: Option<Key>, text: &str) -> Key {
        let half = |start: u8| {
            let mut hasher = DefaultHasher::new();
            hasher.write_u8(start);
            hasher.write_u128(before.map_or(0, |k| k.0));
            hasher.write(text.as_bytes());
            hasher.finish() as u128
        };
        Key(half(1) << 64 | half(2))
    }

    fn path(self) -> Option<PathBuf> {
        Some(folder()?.join(format!("{:032x}", self.0)))
    }
}

/// The key of files that a script loads, or `None` if that cannot be told.
pub fn key_of_load(path: &Path, part: &Part, wish: &Wish) -> Option<Key> {
    folder()?;
    if files::is_address(&path.to_string_lossy()) {
        return None;
    }
    let found = if many::is_pattern(path) { many::find(path) } else { vec![path.to_path_buf()] };
    let mut all = format!("{} {part:?} {:?}", env!("CARGO_PKG_VERSION"), wish.types);
    for file in found {
        let about = fs::metadata(&file).ok()?;
        let changed = about.modified().ok()?;
        // Another change right after this one could leave the time as it is.
        if SystemTime::now().duration_since(changed).ok()? < Duration::from_secs(2) {
            return None;
        }
        write!(all, "\n{:?} {} {changed:?}", file.canonicalize().ok()?, about.len()).unwrap();
    }
    // Units are numbers that another run may give to others.
    wish.types.iter().all(|t| t.ty.unit == Unit::NONE).then(|| Key::of(None, &all))
}

/// The key of a small table in the script itself.
pub fn key_of_literal(table: &Table) -> Option<Key> {
    folder()?;
    let mut all = about(&table.schema);
    for (field, column) in table.schema.iter().zip(&table.columns) {
        column.iter().for_each(|v| write!(all, " {:?}", value_text(field.ty.base, *v)).unwrap());
    }
    Some(Key::of(None, &all))
}

fn about(schema: &Schema) -> String {
    let mut out = String::new();
    for f in schema {
        write!(out, "{:?} {:?} {}, ", f.name, f.ty.base, f.ty.maybe).unwrap();
    }
    out
}

/// Describes steps so that two of them have the same description only if they do the same.
struct Describer<'a> {
    funcs: &'a [TFunc],
    captures: &'a dyn Fn(usize) -> i64,
    tables: &'a dyn Fn(i64) -> Option<Key>,
    out: String,
    /// The functions that are used.
    called: Vec<usize>,
    /// New numbers for the variables, as other parts of the script change the old ones.
    slots: HashMap<usize, usize>,
    /// Something is different each time.
    unsure: bool,
}

impl Describer<'_> {
    fn add(&mut self, text: impl std::fmt::Display) {
        write!(self.out, "{text} ").unwrap();
    }

    fn slot(&mut self, slot: usize) {
        let next = self.slots.len();
        let number = *self.slots.entry(slot).or_insert(next);
        self.add(format_args!("v{number}"));
    }

    fn expr(&mut self, e: &TExpr) {
        let TExpr { ty, kind, line: _ } = e;
        let base = match ty {
            Type::Value(ty) => Some(ty.base),
            _ => None,
        };
        self.add(format_args!("({base:?}"));
        match kind {
            TKind::Const(v) => self.value(base, *v),
            TKind::Capture(i) => self.value(base, (self.captures)(*i)),
            TKind::Local(slot) => self.slot(*slot),
            TKind::Bind(slot, a, b) => {
                self.add("bind");
                self.slot(*slot);
                self.all([&**a, &**b]);
            }
            TKind::Column(source) => self.add(format_args!("{source:?}")),
            TKind::Neg(a) => self.named("neg", [a]),
            TKind::Not(a) => self.named("not", [a]),
            TKind::ToFloat(a) => self.named("float", [a]),
            TKind::ToTime(a) => self.named("time", [a]),
            TKind::IsMissing(a, not) => self.named(&format!("missing {not}"), [a]),
            TKind::Arith(op, a, b) => self.named(&format!("arith {op:?}"), [a, b]),
            TKind::Compare(op, a, b) => self.named(&format!("compare {op:?}"), [a, b]),
            TKind::MoveDate(op, a, b) => self.named(&format!("move {op:?}"), [a, b]),
            TKind::And(a, b) => self.named("and", [a, b]),
            TKind::Or(a, b) => self.named("or", [a, b]),
            TKind::Default(a, b) => self.named("default", [a, b]),
            TKind::Call(id, args) => {
                let known = self.called.iter().position(|c| c == id);
                let number = known.unwrap_or_else(|| {
                    self.called.push(*id);
                    self.called.len() - 1
                });
                self.add(format_args!("f{number}"));
                self.all(args);
            }
            TKind::Builtin(function, args) => {
                self.add(format_args!("{function:?}"));
                self.all(args);
            }
            TKind::If(a, yes, no) => {
                self.named("if", [a]);
                self.block(yes);
                no.iter().for_each(|b| self.block(b));
            }
            // Not in the calculations of a step.
            TKind::Print(_) | TKind::ConstTable(_) | TKind::Run { .. } => self.unsure = true,
        }
        self.add(")");
    }

    fn named<'e>(&mut self, name: &str, parts: impl IntoIterator<Item = &'e Box<TExpr>>) {
        self.add(name);
        self.all(parts.into_iter().map(|e| &**e));
    }

    fn all<'e>(&mut self, parts: impl IntoIterator<Item = &'e TExpr>) {
        parts.into_iter().for_each(|e| self.expr(e));
    }

    fn value(&mut self, base: Option<Base>, v: i64) {
        match base {
            Some(Base::Str) if !Base::Str.is_missing(v) => {
                self.add(format_args!("{:?}", text::get(v)))
            }
            _ => self.add(v),
        }
    }

    fn block(&mut self, block: &TBlock) {
        let TBlock { stmts, tail, ty: _ } = block;
        self.add("{");
        for stmt in stmts {
            match stmt {
                TStmt::Set(slot, e) => {
                    self.add("set");
                    self.slot(*slot);
                    self.expr(e);
                }
                TStmt::While(e, body) => {
                    self.add("while");
                    self.expr(e);
                    self.block(body);
                }
                TStmt::For { var, limit, from, to, body } => {
                    self.add("for");
                    self.slot(*var);
                    self.slot(*limit);
                    self.all([from, to]);
                    self.block(body);
                }
                TStmt::Break => self.add("break"),
                TStmt::Continue => self.add("continue"),
                TStmt::Return(e) => {
                    self.add("return");
                    self.all(e);
                }
                TStmt::Assert(e, _) => {
                    self.add("assert");
                    self.expr(e);
                }
                TStmt::Expr(e) => self.expr(e),
                TStmt::Keep(_) => self.unsure = true,
            }
        }
        self.all(tail.as_deref());
        self.add("}");
    }

    fn functions(&mut self) {
        let mut i = 0;
        while let Some(id) = self.called.get(i) {
            let TFunc { params, ret: _, body, on_tables: _ } = &self.funcs[*id];
            self.slots.clear();
            params.iter().for_each(|p| self.slot(p.0));
            self.block(body);
            i += 1;
        }
    }

    fn aggregate(&mut self, agg: &AggCall) {
        let AggCall { start: _, share, input, name, gives } = agg;
        self.add(format_args!("{name} {share} {input:?} {gives:?}"));
    }

    /// `before` is the schema of the table that the step gets, and the result is the next one.
    fn step(
        &mut self,
        step: &PlanStep,
        next: Option<&PlanStep>,
        before: &Arc<Schema>,
    ) -> Arc<Schema> {
        let after = match step {
            PlanStep::Kernel(k) => {
                let Kernel { inputs, stages, outputs, schema, reads: _, for_stages: _, filters: _ } =
                    k;
                self.add(format_args!("kernel {inputs} {outputs:?}"));
                for stage in stages {
                    match stage {
                        Stage::Where(e) => {
                            self.add("where");
                            self.expr(e);
                        }
                        Stage::Derive(i, e) => {
                            self.add(format_args!("derive {i}"));
                            self.expr(e);
                        }
                    }
                }
                self.functions();
                schema
            }
            PlanStep::Sort(by) => {
                // Then only the first rows are there.
                let limit = match next {
                    Some(PlanStep::Take { capture }) => Some((self.captures)(*capture)),
                    _ => None,
                };
                self.add(format_args!("sort {by:?} {limit:?}"));
                before
            }
            PlanStep::Distinct(by) => {
                self.add(format_args!("distinct {by:?}"));
                before
            }
            PlanStep::Take { capture } => {
                self.add(format_args!("take {}", (self.captures)(*capture)));
                before
            }
            PlanStep::Group { keys, aggs, schema } => {
                self.add(format_args!("group {keys}"));
                aggs.iter().for_each(|a| self.aggregate(a));
                schema
            }
            PlanStep::Compute(agg) => {
                self.add("compute");
                self.aggregate(agg);
                before
            }
            PlanStep::Window { keys, calls, schema } => {
                self.add(format_args!("window {keys:?}"));
                for call in calls {
                    match call {
                        WindowCall::Aggregate(agg) => self.aggregate(agg),
                        WindowCall::Window { window, input, rows } => {
                            let rows = rows.map(|r| (self.captures)(r));
                            self.add(format_args!("{} {input:?} {rows:?}", window.name));
                        }
                    }
                }
                schema
            }
            PlanStep::Pivot { keys, values, agg, schema } => {
                self.add(format_args!("pivot {keys}"));
                values.iter().for_each(|v| self.value(Some(before[*keys].ty.base), *v));
                self.aggregate(agg);
                schema
            }
            PlanStep::Unpivot { keep, names, schema } => {
                self.add(format_args!("unpivot {keep}"));
                names.iter().for_each(|v| self.value(Some(Base::Str), *v));
                schema
            }
            PlanStep::Complete { column, every, by, ends, schema } => {
                let ends = ends.map(|(a, b)| ((self.captures)(a), (self.captures)(b)));
                self.add(format_args!("complete {column} {every:?} {by:?} {ends:?}"));
                schema
            }
            PlanStep::Stat(stat, schema) => {
                self.add(format_args!("{stat:?}"));
                schema
            }
            PlanStep::Join {
                kind,
                capture,
                left,
                right,
                take,
                schema,
                label: _,
                promise,
                line: _,
                latest,
            } => {
                match (self.tables)((self.captures)(*capture)) {
                    Some(key) => self.add(format_args!("join {:x}", key.0)),
                    None => self.unsure = true,
                }
                self.add(format_args!("{kind:?} {left:?} {right:?} {take:?} {promise:?} {latest}"));
                schema
            }
            PlanStep::Expect { rules, schema, numbered, line: _, save } => {
                self.add(format_args!("expect {numbered} {save:?}"));
                for rule in rules {
                    match &rule.kind {
                        RuleKind::True(column, _) => self.add(format_args!("true {column}")),
                        RuleKind::Unique(columns) => self.add(format_args!("unique {columns:?}")),
                        RuleKind::In(columns, capture, right) => {
                            match (self.tables)((self.captures)(*capture)) {
                                Some(key) => self.add(format_args!("in {:x}", key.0)),
                                None => self.unsure = true,
                            }
                            self.add(format_args!("{columns:?} {right:?}"));
                        }
                    }
                }
                schema
            }
            PlanStep::Chart(..) | PlanStep::Show | PlanStep::Save(_) => before,
        };
        let text = about(after);
        self.add(text);
        after.clone()
    }
}

/// The keys of what a pipeline has after each of its steps, up to the first that shows or saves it,
/// with the schema.
pub fn keys_of_steps(
    plan: &Plan,
    source: Option<Key>,
    schema: &Arc<Schema>,
    funcs: &[TFunc],
    captures: &dyn Fn(usize) -> i64,
    tables: &dyn Fn(i64) -> Option<Key>,
) -> Vec<(Key, Arc<Schema>)> {
    let Some(mut key) = source else { return Vec::new() };
    let is_output =
        |s: &PlanStep| matches!(s, PlanStep::Chart(..) | PlanStep::Show | PlanStep::Save(_));
    let mut describer = Describer {
        funcs,
        captures,
        tables,
        // Columns that no step needs can be empty.
        out: about(schema) + &format!("{:?} ", plan.needs),
        called: Vec::new(),
        slots: HashMap::new(),
        unsure: false,
    };
    let (mut schema, mut keys) = (schema.clone(), Vec::new());
    for (i, step) in plan.steps.iter().take_while(|s| !is_output(s)).enumerate() {
        describer.called.clear();
        describer.slots.clear();
        schema = describer.step(step, plan.steps.get(i + 1), &schema);
        if describer.unsure {
            break;
        }
        key = Key::of(Some(key), &std::mem::take(&mut describer.out));
        keys.push((key, schema.clone()));
    }
    keys
}

/// What an entry holds.
pub enum Entry {
    /// What a script loads, and which of the columns it names.
    Load(Table, Vec<bool>),
    /// What a step made.
    Table(Table),
    /// Of a `compute`.
    Value(Base, i64),
}

/// What is to be kept, once the script is done.
static WAITING: Mutex<Vec<(Key, Entry)>> = Mutex::new(Vec::new());

/// Keeps a table that a script loads. Of a large file, the columns that the script names are looked
/// at more closely, so it only serves for scripts that name the same ones.
pub fn keep_load(key: Key, table: Table, took: Duration, words: Option<&HashSet<String>>) {
    let named = table.schema.iter().map(|f| is_named(f, words)).collect();
    keep(key, || Entry::Load(table, named), took);
}

fn is_named(field: &Field, words: Option<&HashSet<String>>) -> bool {
    words.is_none_or(|w| w.contains(&field.name))
}

/// Keeps something if that takes clearly less time than it took to make it.
pub fn keep(key: Key, entry: impl FnOnce() -> Entry, took: Duration) -> bool {
    let ms = took.as_millis() as usize;
    // For testing: keeps everything.
    let all = || std::env::var_os("QUARTILE_KEEP_ALL").is_some();
    if folder().is_none() || ms < 5 && !all() {
        return false;
    }
    let entry = entry();
    let size = match &entry {
        // It is on disk already.
        Entry::Table(t) if t.large.is_some() => return false,
        Entry::Load(t, _) | Entry::Table(t) => t.columns.iter().map(Column::size).sum(),
        Entry::Value(..) => 0,
    };
    let fits = size < ms * 300_000 || all();
    if fits {
        WAITING.lock().unwrap().push((key, entry));
    }
    fits
}

/// Writes what is to be kept. Called at the very end, as the results are there already.
pub fn finish() {
    let Ok(mut waiting) = WAITING.try_lock() else { return };
    for (key, entry) in waiting.drain(..) {
        let Some(path) = key.path() else { continue };
        let unfinished = path.with_extension("unfinished");
        let done = File::create(&unfinished)
            .and_then(|f| write(BufWriter::with_capacity(1 << 20, f), &entry))
            .and_then(|_| fs::rename(&unfinished, &path));
        if done.is_err() {
            let _ = fs::remove_file(unfinished);
        }
    }
}

const MARK: u64 = 0x7174_6c6b_6570_7401;

/// Numbers and texts for the start of an entry.
#[derive(Default)]
pub struct Notes(Vec<u8>);

impl Notes {
    pub fn number(&mut self, v: i64) {
        self.0.extend(v.to_le_bytes());
    }
    pub fn text(&mut self, s: &str) {
        self.number(s.len() as i64);
        self.0.extend(s.as_bytes());
    }
    fn value(&mut self, base: Base, v: i64) {
        self.number(number_of(base));
        match base == Base::Str && !base.is_missing(v) {
            true => {
                self.number(1);
                self.text(text::get(v));
            }
            false => {
                self.number(0);
                self.number(v);
            }
        }
    }
    pub fn schema(&mut self, schema: &Schema) {
        self.number(schema.len() as i64);
        for f in schema {
            self.text(&f.name);
            self.number(number_of(f.ty.base));
            self.number(f.ty.maybe as i64);
            let (missing, rows) = f.seen.map_or((-1, 0), |s| (s.0 as i64, s.1 as i64));
            self.number(missing);
            self.number(rows);
        }
    }
}

/// Reads notes in the same order. Gives `None` at the end.
pub struct Reading<'a>(&'a [u8]);

impl Reading<'_> {
    pub fn number(&mut self) -> Option<i64> {
        let (v, rest) = self.0.split_first_chunk()?;
        self.0 = rest;
        Some(i64::from_le_bytes(*v))
    }
    pub fn size(&mut self) -> Option<usize> {
        self.number()?.try_into().ok()
    }
    pub fn text(&mut self) -> Option<String> {
        let size = self.size()?;
        let (s, rest) = self.0.split_at_checked(size)?;
        self.0 = rest;
        String::from_utf8(s.to_vec()).ok()
    }
    pub fn base(&mut self) -> Option<Base> {
        BASES.get(self.size()?).copied()
    }
    fn value(&mut self) -> Option<i64> {
        self.base()?;
        match self.number()? {
            0 => self.number(),
            _ => Some(text::intern(&self.text()?)),
        }
    }
    pub fn schema(&mut self) -> Option<Schema> {
        let width = self.size()?;
        let field = |_| {
            let (name, base, maybe) = (self.text()?, self.base()?, self.number()? != 0);
            let (missing, rows) = (self.number()?, self.size()?);
            let seen = usize::try_from(missing).ok().map(|m| (m, rows));
            Some(Field { name, ty: Ty::new(base, maybe), seen, origin: None, made: 0 })
        };
        (0..width).map(field).collect()
    }
}

const BASES: [Base; 6] = [Base::Int, Base::Float, Base::Bool, Base::Str, Base::Date, Base::Time];

pub fn number_of(base: Base) -> i64 {
    BASES.iter().position(|b| *b == base).unwrap() as i64
}

/// The bytes of plain numbers, as they are in memory. Only this computer reads them.
fn bytes<T: Copy>(values: &[T]) -> &[u8] {
    // SAFETY: only used for whole numbers, which have no gaps.
    unsafe { std::slice::from_raw_parts(values.as_ptr().cast(), size_of_val(values)) }
}

/// A text column with numbers of its own, as those of `text` differ from run to run.
struct Texts {
    codes: Vec<u32>,
    sizes: Vec<u32>,
    all: Vec<u8>,
}

impl Texts {
    fn of(column: &Column) -> Texts {
        let usual = loose::column(column, Base::Str);
        let column = usual.as_ref().unwrap_or(column);
        let mut numbers = vec![u32::MAX; text::count()];
        let (mut codes, mut sizes) = (Vec::with_capacity(column.len()), Vec::new());
        let mut all = Vec::new();
        column.values().each(0..column.len(), |_, values| {
            for v in values {
                if Base::Str.is_missing(*v) {
                    codes.push(u32::MAX);
                    continue;
                }
                let number = &mut numbers[*v as usize];
                if *number == u32::MAX {
                    *number = sizes.len() as u32;
                    let text = text::get(*v);
                    sizes.push(text.len() as u32);
                    all.extend(text.as_bytes());
                }
                codes.push(*number);
            }
        });
        Texts { codes, sizes, all }
    }
}

const WIDE: i64 = 0;
const TEXTS: i64 = 3;

/// An entry is a mark, the size of the notes, the notes, and then the columns.
fn write(mut out: impl Write, entry: &Entry) -> io::Result<()> {
    let mut notes = Notes::default();
    let mut texts = Vec::new();
    match entry {
        Entry::Value(base, v) => notes.value(*base, *v),
        Entry::Load(table, _) | Entry::Table(table) => {
            if let Entry::Load(_, named) = entry {
                notes.schema(&table.schema);
                named.iter().for_each(|n| notes.number(*n as i64));
            }
            notes.number(table.rows as i64);
            match &table.large {
                Some(large) => {
                    notes.number(1);
                    large.note(&mut notes);
                }
                None => notes.number(0),
            }
            for (field, column) in table.schema.iter().zip(&table.columns) {
                notes.number(column.len() as i64);
                if field.ty.base == Base::Str {
                    let t = Texts::of(column);
                    notes.number(TEXTS);
                    notes.number(t.sizes.len() as i64);
                    notes.number(t.all.len() as i64);
                    texts.push(t);
                    continue;
                }
                match column.narrow() {
                    None => notes.number(WIDE),
                    Some(n) => {
                        notes.number(n.codes.width() as i64);
                        n.how.numbers().into_iter().for_each(|v| notes.number(v));
                    }
                }
            }
        }
    }
    out.write_all(&MARK.to_le_bytes())?;
    out.write_all(&(notes.0.len() as u64).to_le_bytes())?;
    out.write_all(&notes.0)?;
    if let Entry::Load(table, _) | Entry::Table(table) = entry {
        let mut texts = texts.iter();
        for (field, column) in table.schema.iter().zip(&table.columns) {
            if field.ty.base == Base::Str {
                let t = texts.next().unwrap();
                out.write_all(bytes(&t.codes))?;
                out.write_all(bytes(&t.sizes))?;
                out.write_all(&t.all)?;
                continue;
            }
            match column.narrow().map(|n| &n.codes) {
                None => out.write_all(bytes(column))?,
                Some(Codes::One(c)) => out.write_all(bytes(c))?,
                Some(Codes::Two(c)) => out.write_all(bytes(c))?,
                Some(Codes::Four(c)) => out.write_all(bytes(c))?,
            }
        }
    }
    out.flush()
}

/// Where a column is in an entry, and how.
#[derive(Debug)]
struct Place {
    at: u64,
    len: usize,
    form: Form,
}

#[derive(Debug)]
enum Form {
    Wide,
    Codes(usize, How),
    Texts { count: usize, size: usize },
}

/// The columns of an entry, which are read when something needs them.
#[derive(Debug)]
pub struct Columns {
    file: File,
    places: Vec<Place>,
    read: Vec<OnceLock<Column>>,
}

impl Columns {
    /// Columns that are not needed are left empty.
    pub fn read(&self, needed: &[bool]) -> Vec<Column> {
        let wanted: Vec<usize> = (0..needed.len()).filter(|i| needed[*i]).collect();
        crate::parallel::queue(wanted.len(), crate::parallel::cores(), |i| {
            let i = wanted[i];
            self.read[i].get_or_init(|| {
                let failed = |e| host::stop(&format!("cannot read what `--watch` kept: {e}"));
                self.column(&self.places[i]).unwrap_or_else(failed)
            });
        });
        let one = |(i, needed): (usize, &bool)| match needed {
            true => self.read[i].get().unwrap().clone(),
            false => Column::default(),
        };
        needed.iter().enumerate().map(one).collect()
    }

    fn column(&self, place: &Place) -> io::Result<Column> {
        let Place { at, len, ref form } = *place;
        Ok(match form {
            Form::Wide => self.numbers::<i64>(at, len)?.into(),
            Form::Codes(1, how) => Column::coded(Codes::One(self.numbers(at, len)?), *how),
            Form::Codes(2, how) => Column::coded(Codes::Two(self.numbers(at, len)?), *how),
            Form::Codes(_, how) => Column::coded(Codes::Four(self.numbers(at, len)?), *how),
            Form::Texts { count, size } => {
                let codes: Vec<u32> = self.numbers(at, len)?;
                let at = at + 4 * len as u64;
                let sizes: Vec<u32> = self.numbers(at, *count)?;
                let all: Vec<u8> = self.numbers(at + 4 * *count as u64, *size)?;
                let bad = |_| io::Error::from(io::ErrorKind::InvalidData);
                let mut rest = std::str::from_utf8(&all).map_err(bad)?;
                let mut texts = Vec::with_capacity(*count);
                for size in sizes {
                    let (one, more) = rest.split_at(size as usize);
                    texts.push(one);
                    rest = more;
                }
                let ids = text::intern_all(&texts, crate::parallel::cores());
                let value = |row: usize| match codes[row] {
                    u32::MAX => MISSING,
                    code => ids[code as usize],
                };
                Column::packed(crate::parallel::fill(len, value), Base::Str)
            }
        })
    }

    fn numbers<T: Copy + Default>(&self, at: u64, len: usize) -> io::Result<Vec<T>> {
        let mut out = vec![T::default(); len];
        // SAFETY: any bytes make a whole number.
        let bytes = unsafe {
            std::slice::from_raw_parts_mut(out.as_mut_ptr().cast::<u8>(), len * size_of::<T>())
        };
        read_at(&self.file, bytes, at)?;
        Ok(out)
    }
}

#[cfg(unix)]
fn read_at(file: &File, out: &mut [u8], at: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, out, at)
}

#[cfg(windows)]
fn read_at(file: &File, mut out: &mut [u8], mut at: u64) -> io::Result<()> {
    while !out.is_empty() {
        let n = std::os::windows::fs::FileExt::seek_read(file, out, at)?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        (out, at) = (&mut out[n..], at + n as u64);
    }
    Ok(())
}

#[cfg(not(any(unix, windows)))]
fn read_at(_: &File, _: &mut [u8], _: u64) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

fn open(key: Key) -> Option<(File, Vec<u8>, u64)> {
    let mut file = File::open(key.path()?).ok()?;
    let mut start = [[0; 8]; 2];
    file.read_exact(start.as_flattened_mut()).ok()?;
    let size = u64::from_le_bytes(start[1]);
    if u64::from_le_bytes(start[0]) != MARK || size > file.metadata().ok()?.len() {
        return None;
    }
    let mut notes = vec![0; size as usize];
    file.read_exact(&mut notes).ok()?;
    // A new date says that it is still in use.
    let _ = file.set_modified(SystemTime::now());
    Some((file, notes, 16 + size))
}

/// A table of an entry. Its columns are read when something needs them.
fn table(key: Key, schema: Option<&Arc<Schema>>, words: Option<&HashSet<String>>) -> Option<Table> {
    let (file, notes, mut at) = open(key)?;
    let mut notes = Reading(&notes);
    let is_load = schema.is_none();
    let schema = match schema {
        Some(schema) => schema.clone(),
        None => Arc::new(notes.schema()?),
    };
    let named: Vec<bool> = match is_load {
        true => schema.iter().map(|_| Some(notes.number()? != 0)).collect::<Option<_>>()?,
        false => Vec::new(),
    };
    let rows = notes.size()?;
    if notes.number()? == 1 {
        if !schema.iter().zip(named).all(|(f, named)| named == is_named(f, words)) {
            return None;
        }
        let large = Some(Arc::new(Large::from_notes(&mut notes)?));
        return Some(Table { schema, columns: vec![], rows, large });
    }
    let mut places = Vec::new();
    for _ in schema.iter() {
        let len = notes.size()?;
        let (form, size) = match notes.number()? {
            WIDE => (Form::Wide, 8 * len),
            TEXTS => {
                let (count, size) = (notes.size()?, notes.size()?);
                (Form::Texts { count, size }, 4 * len + 4 * count + size)
            }
            width => {
                let numbers = [notes.number()?, notes.number()?, notes.number()?, notes.number()?];
                (Form::Codes(width as usize, How::from_numbers(numbers)), width as usize * len)
            }
        };
        places.push(Place { at, len, form });
        at += size as u64;
    }
    let read = places.iter().map(|_| OnceLock::new()).collect();
    let large = Some(Arc::new(Large::Kept(Columns { file, places, read })));
    Some(Table { schema, columns: vec![], rows, large })
}

/// A table that was loaded before.
pub fn loaded(key: Key, words: Option<&HashSet<String>>) -> Option<Table> {
    table(key, None, words)
}

/// What a step made before.
pub fn made(key: Key, schema: &Arc<Schema>, is_value: bool) -> Option<Entry> {
    if is_value {
        let (_, notes, _) = open(key)?;
        return Some(Entry::Value(Base::Int, Reading(&notes).value()?));
    }
    table(key, Some(schema), None).map(Entry::Table)
}

pub fn has(key: Key) -> bool {
    key.path().is_some_and(|p| p.exists())
}

/// So many bytes stay at most.
#[cfg(not(target_arch = "wasm32"))]
const MOST: u64 = 2 << 30;

/// The entries of one `--watch`. They are removed when it ends, or if it is stopped, by the next
/// run of anything.
#[cfg(not(target_arch = "wasm32"))]
pub struct Session {
    pub folder: PathBuf,
    /// Locked as long as this program runs, however it ends.
    _lock: File,
}

#[cfg(not(target_arch = "wasm32"))]
impl Session {
    pub fn start() -> io::Result<Session> {
        let all = crate::web::folder().ok_or(io::ErrorKind::NotFound)?;
        let folder = all.join(format!("live-{}", std::process::id()));
        crate::web::make(&folder)?;
        let lock = File::create(folder.join("lock"))?;
        lock.try_lock()?;
        Ok(Session { folder, _lock: lock })
    }

    /// Removes the entries that were not used for the longest time, if there are too many.
    pub fn tidy(&self) {
        let entries = fs::read_dir(&self.folder).into_iter().flatten().flatten();
        let mut entries: Vec<(SystemTime, u64, PathBuf)> = entries
            .filter(|e| e.file_name() != "lock")
            .filter_map(|e| {
                let about = e.metadata().ok()?;
                Some((about.modified().ok()?, about.len(), e.path()))
            })
            .collect();
        entries.sort();
        let mut size: u64 = entries.iter().map(|e| e.1).sum();
        for (_, bytes, path) in entries {
            if size > MOST && fs::remove_file(path).is_ok() {
                size -= bytes;
            }
        }
    }
}

/// Removes what a `--watch` left that was stopped.
#[cfg(not(target_arch = "wasm32"))]
pub fn clean_up() {
    let Some(all) = crate::web::folder() else { return };
    for entry in fs::read_dir(all).into_iter().flatten().flatten() {
        if !entry.file_name().to_string_lossy().starts_with("live-") {
            continue;
        }
        let Ok(lock) = File::open(entry.path().join("lock")) else { continue };
        if lock.try_lock().is_ok() {
            drop(lock);
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}
