//! Name resolution and type checking, against the real data files.
use crate::aggregates::{self, Kind};
use crate::ast::{self, *};
use crate::chart::Chart;
use crate::complete::{MARKER, Offer};
use crate::date;
use crate::diag::{Error, Result, Span, closest, err, err_help, line_of};
use crate::expect::{Rule, RuleKind};
use crate::explain::{Stories, Used};
use crate::files::{self, Format, Wish};
use crate::forms::Form;
use crate::functions;
use crate::gaps::Every;
use crate::hints;
use crate::host::Clock;
use crate::ir::*;
use crate::json::quote;
use crate::kept::{self, Key};
use crate::large;
use crate::lexer::{Tok, lex};
use crate::pattern;
use crate::schema::{self, Described, Load};
use crate::stats::Stat;
use crate::table;
use crate::table::Table;
use crate::text;
use crate::typed::{self, Problem, Wanted};
use crate::types::*;
use crate::units::{self, Change, Effect, Unit};
use crate::window::{self, Fold, WindowCall};
use crate::zone;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone)]
struct Var {
    slot: usize,
    ty: Type,
    mutable: bool,
}

#[derive(Clone)]
struct Col {
    field: Field,
    source: Source,
}

/// State while checking the steps of a pipeline.
struct Rows {
    cols: Vec<Col>,
    captures: Vec<TExpr>,
    /// The input columns that the kernel being built uses.
    reads: Vec<usize>,
    /// Slots from here on belong to the kernel, earlier ones are captured.
    first_slot: usize,
    /// Whether an expression over columns is being checked.
    active: bool,
}

struct Checker<'a> {
    src: &'a str,
    dir: PathBuf,
    /// The functions by file and name.
    sigs: HashMap<(usize, String), usize>,
    starts: &'a [usize],
    /// The names in the script, if no others matter.
    words: Option<HashSet<String>>,
    funcs: &'a [Func],
    /// For each function: whether it prints, and which functions it calls.
    prints: Vec<bool>,
    calls: Vec<Vec<usize>>,
    kernel_calls: Vec<(usize, Span)>,
    current: Option<usize>,
    scopes: Vec<HashMap<String, Var>>,
    slots: usize,
    loops: usize,
    in_test: bool,
    rows: Option<Rows>,
    plans: Vec<Plan>,
    tables: Vec<Arc<Table>>,
    /// What `--watch` keeps tables by.
    keys: HashMap<usize, Key>,
    files: HashMap<FileKey, usize>,
    /// Checked functions. Those on tables come after the others, once for
    /// each kind of table they are used with.
    done: Vec<TFunc>,
    copies: Vec<Copy>,
    /// The functions on tables that are being checked.
    open: Vec<usize>,
    /// The columns of the table that the current function gives.
    result: Option<Arc<Schema>>,
    /// Set when an editor asks what can be written at the marker.
    offers: Option<Vec<Offer>>,
    /// What files are taken to be, without reading them.
    described: Option<&'a [Described]>,
    /// What files have to be.
    expected: Option<&'a [Described]>,
    loads: Vec<Load>,
    /// The variables that are a table just as it is in a file.
    as_loaded: HashMap<usize, usize>,
    joins: Vec<JoinLook>,
    /// The values of columns that `pivot` looked up, by table and column.
    values: HashMap<(usize, usize), Vec<i64>>,
    /// Set for a cell of a notebook.
    given: Option<&'a [Given]>,
    kept: Vec<(String, bool, Type)>,
    /// Set for `quartile explain`, with what the current step used and the stories of variables.
    stories: Option<Stories>,
    used: Used,
    told: HashMap<usize, u32>,
}

/// A file, the part of it, and the types that the script gives to its columns.
type FileKey = (PathBuf, Part, Vec<Wanted>);

/// A function on tables, checked for tables with these columns.
struct Copy {
    func: usize,
    tables: Vec<Arc<Schema>>,
    id: usize,
    ty: Type,
}

/// One side of an operator: its type, what it is and where.
type Side<'a> = (&'a Ty, &'a TExpr, Span);

/// Whether two tables have the same columns.
fn alike(a: &Schema, b: &Schema) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.name == b.name && a.ty == b.ty)
}

/// What is known of a table that comes from one of two places.
fn either(a: &Schema, b: &Schema, stories: Option<&Stories>) -> Schema {
    let field = |(a, b): (&Field, &Field)| Field {
        origin: a.origin.filter(|o| b.origin == Some(*o)),
        made: match stories {
            Some(s) if a.made != b.made => s.either(a.made, b.made),
            _ => a.made,
        },
        ..a.clone()
    };
    a.iter().zip(b).map(field).collect()
}

fn same_origins(a: &Schema, b: &Schema) -> bool {
    a.iter().zip(b).all(|(a, b)| a.origin == b.origin)
}

fn columns(schema: &Schema) -> String {
    let columns: Vec<String> = schema.iter().map(|f| format!("{}: {}", f.name, f.ty)).collect();
    columns.join(", ")
}

/// Files have to be as `described`. Without `data` they are not read, but taken
/// to be that way. `whole` is for a description of the files: otherwise, columns of large files
/// that the script does not name are not looked at.
pub fn check(
    program: &Program,
    src: &str,
    dir: &Path,
    described: Option<&[Described]>,
    data: bool,
    whole: bool,
) -> Result<Module> {
    let mut c = Checker::new(program, src, dir)?;
    if !whole && described.is_none() {
        c.words = Some(words(src));
    }
    c.described = described.filter(|_| !data);
    c.expected = described.filter(|_| data);
    c.check(program)
}

/// Where all that a script makes comes from.
pub fn stories(
    program: &Program,
    src: &str,
    dir: &Path,
    described: Option<&[Described]>,
) -> Result<Stories> {
    let mut c = Checker::new(program, src, dir)?;
    c.words = Some(words(src));
    c.described = described;
    c.stories = Some(Stories::default());
    c.check(program)?;
    Ok(c.stories.unwrap())
}

/// A variable from an earlier cell of a notebook.
#[derive(Clone)]
pub struct Given {
    pub name: String,
    pub mutable: bool,
    pub value: GivenValue,
}

#[derive(Clone)]
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub enum GivenValue {
    Plain(Ty, i64),
    Table(Arc<Table>),
}

/// Checks a cell of a notebook, which goes on with the variables of earlier cells.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub fn cell(program: &Program, src: &str, dir: &Path, given: &[Given]) -> Result<Module> {
    let mut c = Checker::new(program, src, dir)?;
    c.given = Some(given);
    c.check(program)
}

/// What can stand where the marker is, and the tables that were read.
pub fn offers(
    program: &Program,
    src: &str,
    dir: &Path,
    given: &[Given],
) -> (Vec<Offer>, Vec<Arc<Table>>) {
    let Ok(mut c) = Checker::new(program, src, dir) else { return Default::default() };
    c.offers = Some(Vec::new());
    c.words = Some(words(src));
    c.given = Some(given);
    // Nearly always stops with an error at the marker.
    let _ = c.check(program);
    (c.offers.unwrap(), c.tables)
}

/// All names in a script.
fn words(src: &str) -> HashSet<String> {
    let name = |t| match t {
        (Tok::Ident(s) | Tok::Quoted(s), _) => Some(s),
        _ => None,
    };
    lex(src).unwrap_or_default().into_iter().filter_map(name).collect()
}

/// Which file a place is in, if they start at `starts` after the script.
fn file_at(starts: &[usize], span: Span) -> usize {
    starts.partition_point(|s| *s <= span.start)
}

impl<'a> Checker<'a> {
    fn new(program: &'a Program, src: &'a str, dir: &Path) -> Result<Checker<'a>> {
        let mut sigs = HashMap::new();
        let mut found = Vec::new();
        let two =
            |name: &Name| err(name.span, format!("there are two functions named `{}`", name.text));
        for (i, f) in program.funcs.iter().enumerate() {
            if functions::all().any(|b| b.name == f.name.text) || f.name.text == "print" {
                return err(
                    f.name.span,
                    format!("`{}` is already a built-in function", f.name.text),
                );
            }
            if sigs
                .insert((file_at(&program.starts, f.name.span), f.name.text.clone()), i)
                .is_some()
            {
                return two(&f.name);
            }
        }
        for (import, name) in
            program.imports.iter().flat_map(|i| i.names.iter().map(move |n| (i, n)))
        {
            let Some(&id) = sigs.get(&(import.from, name.text.clone())) else {
                let all = sigs.keys().filter(|k| k.0 == import.from).map(|k| k.1.as_str());
                let message =
                    format!("there is no function `{}` in \"{}\"", name.text, import.file);
                return match closest(&name.text, all) {
                    Some(near) => err_help(name.span, message, format!("did you mean `{near}`?")),
                    None => err(name.span, message),
                };
            };
            found.push(((file_at(&program.starts, name.span), name), id));
        }
        for ((file, name), id) in found {
            if sigs.insert((file, name.text.clone()), id).is_some_and(|old| old != id) {
                return two(name);
            }
        }
        let n = program.funcs.len();
        Ok(Checker {
            src,
            dir: dir.to_path_buf(),
            sigs,
            starts: &program.starts,
            words: None,
            funcs: &program.funcs,
            prints: vec![false; n],
            calls: vec![Vec::new(); n],
            kernel_calls: Vec::new(),
            current: None,
            scopes: Vec::new(),
            slots: 0,
            loops: 0,
            in_test: false,
            rows: None,
            plans: Vec::new(),
            tables: Vec::new(),
            keys: HashMap::new(),
            files: HashMap::new(),
            done: Vec::new(),
            copies: Vec::new(),
            open: Vec::new(),
            result: None,
            offers: None,
            described: None,
            expected: None,
            loads: Vec::new(),
            as_loaded: HashMap::new(),
            joins: Vec::new(),
            values: HashMap::new(),
            given: None,
            kept: Vec::new(),
            stories: None,
            used: Used::default(),
            told: HashMap::new(),
        })
    }

    fn check(&mut self, program: &'a Program) -> Result<Module> {
        let c = self;
        for (i, f) in program.funcs.iter().enumerate() {
            c.current = Some(i);
            let func = if f.on_tables() {
                // Only its copies are used.
                let body = TBlock { stmts: Vec::new(), tail: None, ty: Type::Unit };
                TFunc { params: Vec::new(), ret: None, body, on_tables: true }
            } else {
                c.func(f, &[])?.0
            };
            c.done.push(func);
        }
        c.current = None;
        let main = match c.given {
            Some(given) => c.cell(&program.main, given)?,
            None => c.top(&program.main)?,
        };
        c.in_test = true;
        let mut tests = Vec::new();
        for (name, body) in &program.tests {
            tests.push((name.clone(), c.top(body)?));
        }
        c.no_printing_in_kernels()?;
        let (funcs, plans) = (std::mem::take(&mut c.done), std::mem::take(&mut c.plans));
        let (tables, loads) = (std::mem::take(&mut c.tables), std::mem::take(&mut c.loads));
        let values = std::mem::take(&mut c.values);
        let (kept, joins) = (std::mem::take(&mut c.kept), std::mem::take(&mut c.joins));
        let keys = std::mem::take(&mut c.keys);
        Ok(Module { funcs, main, tests, plans, tables, keys, loads, values, joins, kept })
    }
}

fn unit_of(e: &TExpr) -> Unit {
    if let Type::Value(ty) = e.ty { ty.unit } else { Unit::NONE }
}

/// Takes the unit off.
fn bare(e: TExpr) -> (TExpr, Unit) {
    let unit = unit_of(&e);
    match e.ty {
        Type::Value(ty) => (TExpr { ty: Type::Value(ty.plain()), ..e }, unit),
        _ => (e, unit),
    }
}

/// Whether this is a number that is written out, such as the `100` in `price > 100`. It has the
/// unit of what it is used with.
fn is_plain_number(e: &TExpr) -> bool {
    unit_of(e) == Unit::NONE
        && match &e.kind {
            TKind::Const(_) => true,
            TKind::Neg(a) | TKind::ToFloat(a) => is_plain_number(a),
            TKind::Arith(_, a, b) => is_plain_number(a) && is_plain_number(b),
            _ => false,
        }
}

/// A unit the way it is written after `as`.
fn in_brackets(unit: Unit) -> String {
    let text = unit.to_string();
    if text.contains(['*', '/']) { format!("({text})") } else { text }
}

fn money_help(text: &str, from: Unit, to: Unit) -> String {
    let rate = units::times(to, from, -1).unwrap_or_default();
    format!(
        "rates change, so multiply by yours: `{} * (rate as {})`",
        in_one(text),
        in_brackets(rate)
    )
}

/// An expression that `as` or `*` can follow.
fn in_one(text: &str) -> String {
    let inside = text.strip_prefix('(').and_then(|t| t.strip_suffix(')'));
    let done = inside.is_some_and(|t| !t.contains(['(', ')']));
    if text.contains(char::is_whitespace) && !done { format!("({text})") } else { text.into() }
}

/// How to make a plain number of `text`.
fn plain_help(text: &str, unit: Unit) -> String {
    let (text, unit) = (in_one(text), in_brackets(unit));
    format!("say how many {unit} it is: `{text} / (1 as {unit})`")
}

/// How to get `text` from one unit to another.
fn unit_help(text: &str, from: Unit, to: Unit) -> String {
    let as_to = format!("`{} as {}`", in_one(text), in_brackets(to));
    match (from, to) {
        (Unit::NONE, _) => format!("if it is in {to}, write {as_to}"),
        (_, Unit::NONE) => plain_help(text, from),
        _ if units::change(from, to).is_some() => format!("convert it with {as_to}"),
        _ if units::is_money(from) && units::is_money(to) => money_help(text, from, to),
        _ => "only numbers that measure the same can be added or compared".into(),
    }
}

fn value(ty: Ty, kind: TKind, line: usize) -> TExpr {
    TExpr { ty: Type::Value(ty), kind, line }
}

impl Checker<'_> {
    fn line(&self, span: Span) -> usize {
        line_of(self.src, span.start)
    }

    fn no_printing_in_kernels(&mut self) -> Result<()> {
        let mut changed = true;
        while changed {
            changed = false;
            for i in 0..self.prints.len() {
                if !self.prints[i] && self.calls[i].iter().any(|c| self.prints[*c]) {
                    self.prints[i] = true;
                    changed = true;
                }
            }
        }
        for (f, span) in &self.kernel_calls {
            if self.prints[*f] {
                return err_help(
                    *span,
                    format!(
                        "`{}` prints, so it cannot be used inside a pipeline",
                        self.funcs[*f].name.text
                    ),
                    "rows are processed on several cores at once, in no fixed order",
                );
            }
        }
        Ok(())
    }

    fn top(&mut self, body: &Block) -> Result<TBlock> {
        self.scopes.clear();
        self.slots = 0;
        self.block(body, false)
    }

    /// Like `top`, but between the variables of earlier cells and those for
    /// later ones, and with the last value shown.
    fn cell(&mut self, body: &Block, given: &[Given]) -> Result<TBlock> {
        self.scopes = vec![HashMap::new()];
        self.slots = 0;
        let mut out = TBlock { stmts: Vec::new(), tail: None, ty: Type::Unit };
        for g in given {
            let e = match &g.value {
                GivenValue::Plain(ty, raw) => value(*ty, TKind::Const(*raw), 0),
                GivenValue::Table(table) => {
                    self.tables.push(table.clone());
                    self.const_table(self.tables.len() - 1, 0)
                }
            };
            let name = Name { text: g.name.clone(), span: Span::default() };
            let slot = self.declare(&name, e.ty.clone(), g.mutable);
            out.stmts.push(TStmt::Set(slot, e));
        }
        self.scopes.push(HashMap::new());
        self.stmts(body, true, &mut out)?;
        if let Some(tail) = out.tail.take() {
            let (ty, line) = (tail.ty.clone(), tail.line);
            let kind = match ty {
                Type::Table(_) => {
                    self.plans.push(Plan::new(vec![PlanStep::Show], line, true));
                    TKind::Run { plan: self.plans.len() - 1, source: tail, captures: Vec::new() }
                }
                Type::Missing => {
                    let span = body.last().unwrap().span;
                    return err(span, "`missing` alone does not say which type it is");
                }
                _ => TKind::Print(vec![*tail]),
            };
            out.stmts.push(TStmt::Expr(TExpr { ty, kind, line }));
        }
        let mut vars = self.scopes.remove(0);
        vars.extend(self.scopes.remove(0));
        let mut vars: Vec<_> = vars.into_iter().collect();
        vars.sort_by_key(|(_, var)| var.slot);
        for (name, var) in vars {
            let e = TExpr { ty: var.ty.clone(), kind: TKind::Local(var.slot), line: 0 };
            out.stmts.push(TStmt::Keep(e));
            self.kept.push((name, var.mutable, var.ty));
        }
        out.ty = Type::Unit;
        Ok(out)
    }

    /// Checks a function; `tables` has the columns of its tables. Also gives
    /// the type of its result.
    fn func(&mut self, f: &Func, tables: &[Arc<Schema>]) -> Result<(TFunc, Type)> {
        self.scopes = vec![HashMap::new()];
        self.slots = 0;
        self.result = None;
        let mut params = Vec::new();
        let mut tables = tables.iter();
        for (name, shape) in &f.params {
            if self.scopes[0].contains_key(&name.text) {
                return err(name.span, format!("there are two parameters named `{}`", name.text));
            }
            let (ty, stored) = match shape {
                Shape::Value(ty) => (Type::Value(*ty), *ty),
                Shape::Table => (Type::Table(tables.next().unwrap().clone()), INT),
            };
            params.push((self.declare(name, ty, false), stored));
        }
        let mut body = self.block(&f.body, f.ret.is_some())?;
        let mut stored = None;
        let mut ty = Type::Unit;
        if let Some(ret) = f.ret {
            match (body.tail.take(), &body.ty) {
                (_, Type::Never) => {}
                (Some(tail), _) => {
                    let span = f.body.last().unwrap().span;
                    let tail = self.give(*tail, ret, span)?;
                    body.ty = tail.ty.clone();
                    body.tail = Some(Box::new(tail));
                }
                (None, _) => {
                    return err_help(
                        f.name.span,
                        format!(
                            "`{}` promises to return {}, but can end without a value",
                            f.name.text,
                            match ret {
                                Shape::Value(ty) => ty.to_string(),
                                Shape::Table => "a table".into(),
                            }
                        ),
                        "make the value the last line of the function, or use `return`",
                    );
                }
            }
            (stored, ty) = match (ret, self.result.take()) {
                (Shape::Value(ty), _) => (Some(ty), Type::Value(ty)),
                (Shape::Table, Some(schema)) => (Some(INT), Type::Table(schema)),
                (Shape::Table, None) => {
                    return err(f.name.span, format!("`{}` never gives a table", f.name.text));
                }
            };
        }
        Ok((TFunc { params, ret: stored, body, on_tables: f.on_tables() }, ty))
    }

    /// Checks a result of the current function.
    fn give(&mut self, e: TExpr, shape: Shape, span: Span) -> Result<TExpr> {
        let ty = match shape {
            Shape::Value(ty) => return self.coerce(e, ty, span, "the result"),
            Shape::Table => &e.ty,
        };
        let Type::Table(schema) = ty else {
            return err(span, "the result must be a table, but this is not one");
        };
        match &self.result {
            Some(other) if !alike(other, schema) => err_help(
                span,
                "all results of a function must have the same columns",
                format!("this has {}; another result has {}", columns(schema), columns(other)),
            ),
            other => {
                self.result = Some(match other {
                    Some(other) => Arc::new(either(other, schema, self.stories.as_ref())),
                    None => schema.clone(),
                });
                Ok(e)
            }
        }
    }

    /// The checked copy of a function on tables for these arguments.
    fn copy(&mut self, func: usize, tables: Vec<Arc<Schema>>, span: Span) -> Result<(usize, Type)> {
        let same = |c: &&Copy| {
            c.func == func
                && c.tables.iter().zip(&tables).all(|(a, b)| alike(a, b) && same_origins(a, b))
        };
        if let Some(c) = self.copies.iter().find(same) {
            return Ok((c.id, c.ty.clone()));
        }
        let f = &self.funcs[func];
        let name = &f.name.text;
        if self.open.contains(&func) {
            return err_help(
                span,
                format!("`{name}` works with tables, so it cannot call itself"),
                "repeat the work with `for` or `while`",
            );
        }
        let scopes = std::mem::take(&mut self.scopes);
        let outer = (self.slots, self.loops, self.current, self.in_test, self.result.take());
        let rows = self.rows.take();
        (self.loops, self.current, self.in_test) = (0, Some(func), false);
        self.open.push(func);
        let checked = self.func(f, &tables);
        self.open.pop();
        self.scopes = scopes;
        self.rows = rows;
        (self.slots, self.loops, self.current, self.in_test, self.result) = outer;
        let (checked, ty) = checked.map_err(|mut e| {
            let with = if tables.is_empty() { "" } else { " with " };
            let list: Vec<String> =
                tables.iter().map(|t| format!("a table of {}", columns(t))).collect();
            let line = crate::import::at(self.line(span));
            e.notes.push(format!("{line} calls `{name}`{with}{}", list.join(" and ")));
            e
        })?;
        self.done.push(checked);
        let id = self.done.len() - 1;
        self.copies.push(Copy { func, tables, id, ty: ty.clone() });
        Ok((id, ty))
    }

    fn declare(&mut self, name: &Name, ty: Type, mutable: bool) -> usize {
        let slot = self.slots;
        self.slots += 1;
        self.scopes.last_mut().unwrap().insert(name.text.clone(), Var { slot, ty, mutable });
        slot
    }

    /// `wants` says whether the last expression is the value of the block.
    fn block(&mut self, body: &Block, wants: bool) -> Result<TBlock> {
        self.scopes.push(HashMap::new());
        let mut out = TBlock { stmts: Vec::new(), tail: None, ty: Type::Unit };
        self.stmts(body, wants, &mut out)?;
        self.scopes.pop();
        Ok(out)
    }

    fn stmts(&mut self, body: &Block, wants: bool, out: &mut TBlock) -> Result<()> {
        for (i, s) in body.iter().enumerate() {
            if matches!(out.ty, Type::Never) {
                return err(s.span, "this line can never run");
            }
            if let (StmtKind::Expr(e), true) = (&s.kind, wants && i + 1 == body.len()) {
                let e = self.expr(e, true)?;
                out.ty = e.ty.clone();
                if matches!(e.ty, Type::Unit | Type::Never) {
                    out.stmts.push(TStmt::Expr(e));
                } else {
                    out.tail = Some(Box::new(e));
                }
            } else {
                let (stmt, never) = self.stmt(s)?;
                out.stmts.push(stmt);
                if never {
                    out.ty = Type::Never;
                }
            }
        }
        Ok(())
    }

    fn in_kernel(&self) -> bool {
        self.rows.as_ref().is_some_and(|r| r.active)
    }

    fn stmt(&mut self, s: &Stmt) -> Result<(TStmt, bool)> {
        let mut never = false;
        let out = match &s.kind {
            StmtKind::Let { name, mutable, value } => {
                self.used = Used::default();
                let e = self.expr(value, true)?;
                match e.ty {
                    Type::Value(_) => {}
                    Type::Table(_) if !*mutable => {}
                    Type::Table(_) => {
                        return err_help(
                            name.span,
                            "a table variable cannot be `mut`",
                            "give each new table its own name",
                        );
                    }
                    Type::Missing => {
                        return err(value.span, "`missing` alone does not say which type it is");
                    }
                    _ => return err(value.span, "this does not give a value"),
                }
                if self
                    .rows
                    .as_ref()
                    .is_some_and(|r| r.cols.iter().any(|c| c.field.name == name.text))
                {
                    return err(name.span, format!("`{}` is already a column here", name.text));
                }
                let slot = self.declare(name, e.ty.clone(), *mutable);
                self.tell_of_variable(name, slot, &e.ty, s.span);
                if let TKind::ConstTable(id) = e.kind {
                    self.as_loaded.insert(slot, id);
                }
                TStmt::Set(slot, e)
            }
            StmtKind::Assign { name, value } => {
                let Some(var) = self.lookup(&name.text) else {
                    return err_help(
                        name.span,
                        format!("there is no variable `{}`", name.text),
                        format!("create it with `let mut {} = ...`", name.text),
                    );
                };
                if self.rows.as_ref().is_some_and(|r| var.slot < r.first_slot) {
                    return err(name.span, "a pipeline cannot change variables outside it");
                }
                if !var.mutable {
                    return err_help(
                        name.span,
                        format!("`{}` cannot be changed", name.text),
                        format!("create it with `let mut {}` to allow changes", name.text),
                    );
                }
                let e = self.expr(value, true)?;
                let Type::Value(ty) = var.ty else { unreachable!() };
                TStmt::Set(var.slot, self.coerce(e, ty, value.span, "this variable")?)
            }
            StmtKind::While { cond, body } => {
                let cond = self.want(cond, BOOL, "a condition")?;
                TStmt::While(cond, self.loop_body(body)?)
            }
            StmtKind::For { var, from, to, body } => {
                let from = self.want(from, INT, "a range")?;
                let to = self.want(to, INT, "a range")?;
                self.scopes.push(HashMap::new());
                let limit = self.slots;
                self.slots += 1;
                let var = self.declare(var, Type::Value(INT), false);
                let body = self.loop_body(body)?;
                self.scopes.pop();
                TStmt::For { var, limit, from, to, body }
            }
            StmtKind::Break | StmtKind::Continue => {
                if self.loops == 0 {
                    return err(s.span, "this only works inside a loop");
                }
                never = true;
                if matches!(s.kind, StmtKind::Break) { TStmt::Break } else { TStmt::Continue }
            }
            StmtKind::Return(e) => {
                let Some(f) = self.current.filter(|_| !self.in_kernel()) else {
                    return err(s.span, "`return` only works inside a function");
                };
                never = true;
                TStmt::Return(match (e, self.funcs[f].ret) {
                    (None, None) => None,
                    (Some(e), Some(shape)) => {
                        let t = self.expr(e, true)?;
                        Some(self.give(t, shape, e.span)?)
                    }
                    (None, Some(ty)) => {
                        return err(
                            s.span,
                            match ty {
                                Shape::Value(ty) => format!("this function must return {ty}"),
                                Shape::Table => "this function must return a table".into(),
                            },
                        );
                    }
                    (Some(e), None) => {
                        return err_help(
                            e.span,
                            "this function does not say that it returns a value",
                            "add the type after the parameters, such as `-> float`",
                        );
                    }
                })
            }
            StmtKind::Assert(e) => {
                if !self.in_test || self.in_kernel() {
                    return err(s.span, "`assert` only works inside a `test`");
                }
                TStmt::Assert(self.want(e, BOOL, "an assertion")?, self.line(s.span))
            }
            StmtKind::Expr(e) => {
                if let (ExprKind::Pipe(_, steps), None) = (&e.kind, &self.offers) {
                    let last = steps.last().unwrap();
                    if !matches!(
                        last.kind,
                        StepKind::Show
                            | StepKind::Save(_)
                            | StepKind::Chart(..)
                            | StepKind::Expect(..)
                    ) {
                        return err_help(
                            last.span,
                            "the result of this pipeline is never used",
                            "end it with `|> show`, or keep it with `let name = ...`",
                        );
                    }
                }
                let span = e.span;
                let e = self.expr(e, false)?;
                if matches!((&e.kind, &e.ty), (TKind::Call(..), Type::Table(_))) {
                    return err_help(
                        span,
                        "the table that this gives is never used",
                        "add `|> show`, or keep it with `let name = ...`",
                    );
                }
                if let TKind::Run { plan, .. } = &e.kind {
                    self.plans[*plan].unused = true;
                }
                never = matches!(e.ty, Type::Never);
                TStmt::Expr(e)
            }
        };
        Ok((out, never))
    }

    fn loop_body(&mut self, body: &Block) -> Result<TBlock> {
        self.loops += 1;
        let out = self.block(body, false);
        self.loops -= 1;
        out
    }

    fn lookup(&self, name: &str) -> Option<Var> {
        self.scopes.iter().rev().find_map(|s| s.get(name)).cloned()
    }

    fn want(&mut self, e: &Expr, ty: Ty, what: &str) -> Result<TExpr> {
        let t = self.expr(e, true)?;
        self.coerce(t, ty, e.span, what)
    }

    /// Converts to `want` if that loses nothing, or explains why it cannot.
    fn coerce(&self, e: TExpr, want: Ty, span: Span, what: &str) -> Result<TExpr> {
        let line = e.line;
        let have = match e.ty {
            Type::Never => {
                return err(span, format!("{what} must be {want}, but this gives no value"));
            }
            Type::Missing if want.maybe => {
                return Ok(value(want, TKind::Const(want.base.missing()), line));
            }
            Type::Missing => {
                return err_help(
                    span,
                    format!("{what} must be {want}, which cannot be missing"),
                    format!("write the type as `{want}?` if it may be missing"),
                );
            }
            Type::Value(t) => t,
            Type::Table(_) => {
                return err(span, format!("{what} must be {want}, but this is a table"));
            }
            Type::Unit => {
                return err(span, format!("{what} must be {want}, but this gives no value"));
            }
        };
        if have.maybe && !want.maybe {
            return self.may_be_missing(&e, span);
        }
        if have.unit != want.unit && !is_plain_number(&e) {
            return self.wrong_unit(have, want, span, what);
        }
        if have.base == want.base {
            return Ok(TExpr { ty: Type::Value(want), ..e });
        }
        if have.base == Base::Int && want.base == Base::Float {
            let ty = Ty { maybe: have.maybe, ..want };
            return Ok(value(ty, TKind::ToFloat(Box::new(e)), line));
        }
        if have.base == Base::Date && want.base == Base::Time {
            let ty = Ty { maybe: have.maybe, ..TIME };
            let kind = match e.kind {
                TKind::Const(v) if v != MISSING => TKind::Const(v * date::DAY),
                _ => TKind::ToTime(Box::new(e)),
            };
            return Ok(value(ty, kind, line));
        }
        err(span, format!("{what} must be {want}, but this is {have}"))
    }

    fn wrong_unit<T>(&self, have: Ty, want: Ty, span: Span, what: &str) -> Result<T> {
        let text = &self.src[span.start..span.end];
        let message = match (have.unit, want.unit) {
            (Unit::NONE, to) => format!("{what} must be in {to}, but this has no unit"),
            (from, Unit::NONE) => {
                format!("{what} must be a plain number, but this is in {from}")
            }
            (from, to) => format!("{what} must be in {to}, but this is in {from}"),
        };
        err_help(span, message, unit_help(text, have.unit, want.unit))
    }

    /// `e` in another unit, for `as`.
    fn convert(&self, e: TExpr, to: Unit, span: Span) -> Result<TExpr> {
        let line = e.line;
        let Type::Value(ty) = e.ty else { return err(span, "only a number can have a unit") };
        if !matches!(ty.base, Base::Int | Base::Float) {
            return err(span, format!("only a number can have a unit, but this is {ty}"));
        }
        let new = Ty { unit: to, ..ty };
        // A plain number is only given its name.
        if ty.unit == Unit::NONE {
            return Ok(TExpr { ty: Type::Value(new), ..e });
        }
        let Some(change) = units::change(ty.unit, to) else {
            let text = &self.src[span.start..span.end];
            let (message, help) = match to {
                Unit::NONE => (
                    format!("this is in {}, which is more than a number", ty.unit),
                    plain_help(text, ty.unit),
                ),
                _ => (
                    format!("{} cannot become {to}", ty.unit),
                    match units::is_money(ty.unit) && units::is_money(to) {
                        true => money_help(text, ty.unit, to),
                        false => "they measure different things".into(),
                    },
                ),
            };
            return err_help(span, message, help);
        };
        let (op, by) = match change {
            Change::Same => return Ok(TExpr { ty: Type::Value(new), ..e }),
            Change::Times(by) => (Op::Mul, by),
            Change::Over(by) => (Op::Div, by),
        };
        let new = Ty { base: Base::Float, ..new };
        let e = self.coerce(bare(e).0, new.plain(), span, "this")?;
        let by = value(FLOAT, TKind::Const(by.to_bits() as i64), line);
        Ok(value(new, TKind::Arith(op, Box::new(e), Box::new(by)), line))
    }

    fn may_be_missing<T>(&self, e: &TExpr, span: Span) -> Result<T> {
        let text = &self.src[span.start..span.end];
        let mut help = format!("give a replacement with `{text} ?? ...`");
        if let (TKind::Column(s), Some(rows)) = (&e.kind, &self.rows) {
            let col = rows.cols.iter().find(|c| c.source == *s).unwrap();
            help += &format!(", or remove those rows first with `|> drop missing {text}`");
            if let Some((missing, all)) = col.field.seen.filter(|s| s.0 > 0) {
                help = format!("{missing} of {all} rows have no `{}`; {help}", col.field.name);
            }
        }
        err_help(span, format!("`{text}` may be missing here"), help)
    }

    fn number(&mut self, e: &Expr, what: &str) -> Result<(TExpr, Ty)> {
        let t = self.expr(e, true)?;
        match t.ty {
            Type::Value(ty) if ty.maybe => self.may_be_missing(&t, e.span),
            Type::Value(ty) if matches!(ty.base, Base::Int | Base::Float) => Ok((t, ty)),
            Type::Value(ty) => err(e.span, format!("{what} needs numbers, but this is {ty}")),
            _ => err(e.span, format!("{what} needs numbers")),
        }
    }

    fn expr(&mut self, e: &Expr, wants: bool) -> Result<TExpr> {
        let line = self.line(e.span);
        Ok(match &e.kind {
            ExprKind::Int(v) => value(INT, TKind::Const(*v), line),
            ExprKind::Float(v) => value(FLOAT, TKind::Const(v.to_bits() as i64), line),
            ExprKind::Date(v) => value(DATE, TKind::Const(*v), line),
            ExprKind::Time(v) => value(TIME, TKind::Const(*v), line),
            ExprKind::Bool(v) => value(BOOL, TKind::Const(*v as i64), line),
            ExprKind::Str(s) => value(STR, TKind::Const(text::intern(s)), line),
            ExprKind::Missing => TExpr { ty: Type::Missing, kind: TKind::Const(0), line },
            ExprKind::Name(name) => self.name(name, e.span)?,
            ExprKind::Neg(a) => {
                let (a, ty) = self.number(a, "`-`")?;
                value(ty, TKind::Neg(Box::new(a)), line)
            }
            ExprKind::Not(a) => {
                value(BOOL, TKind::Not(Box::new(self.want(a, BOOL, "`not`")?)), line)
            }
            ExprKind::Bin(op, a, b) => self.bin(*op, a, b, line)?,
            ExprKind::InList(a, items, not) => self.in_list(a, items, *not, line)?,
            ExprKind::Default(a, b) => {
                let left = self.expr(a, true)?;
                let right = self.expr(b, true)?;
                let (left, right, ty) = self.unify(left, right, a.span, b.span)?;
                let maybe = matches!(right.ty, Type::Value(t) if t.maybe);
                value(Ty { maybe, ..ty }, TKind::Default(Box::new(left), Box::new(right)), line)
            }
            ExprKind::IsMissing(a, not) => {
                let t = self.expr(a, true)?;
                if !matches!(t.ty, Type::Value(_)) {
                    return err(a.span, "only a value can be missing");
                }
                value(BOOL, TKind::IsMissing(Box::new(t), *not), line)
            }
            ExprKind::As(a, unit) => {
                let t = self.expr(a, true)?;
                self.convert(t, *unit, a.span)?
            }
            ExprKind::Call(name, args) => self.call(name, args, e.span, line)?,
            ExprKind::If(cond, then, other) => {
                let cond = self.want(cond, BOOL, "a condition")?;
                let Some(other) = other else {
                    if wants {
                        return err_help(
                            e.span,
                            "this `if` has no value when its condition is false",
                            "add an `else`",
                        );
                    }
                    let then = self.block(then, false)?;
                    return Ok(TExpr {
                        ty: Type::Unit,
                        kind: TKind::If(Box::new(cond), then, None),
                        line,
                    });
                };
                let (last_a, last_b) = (then.last().map(|s| s.span), other.last().map(|s| s.span));
                let mut a = self.block(then, wants)?;
                let mut b = self.block(other, wants)?;
                let ty = match (a.tail.take(), b.tail.take()) {
                    (Some(x), Some(y))
                        if matches!((&x.ty, &y.ty), (Type::Table(_), Type::Table(_))) =>
                    {
                        if let (Type::Table(p), Type::Table(q)) = (&x.ty, &y.ty)
                            && !alike(p, q)
                        {
                            return err_help(
                                last_b.unwrap(),
                                "both sides of this `if` must give the same columns",
                                format!("this has {}; the other has {}", columns(q), columns(p)),
                            );
                        }
                        let ty = match (&x.ty, &y.ty) {
                            (Type::Table(p), Type::Table(q)) => {
                                Type::Table(Arc::new(either(p, q, self.stories.as_ref())))
                            }
                            _ => unreachable!(),
                        };
                        (a.tail, b.tail) = (Some(x), Some(y));
                        ty
                    }
                    (Some(x), Some(y)) => {
                        let (x, y, ty) = self.unify(*x, *y, last_a.unwrap(), last_b.unwrap())?;
                        a.tail = Some(Box::new(x));
                        b.tail = Some(Box::new(y));
                        Type::Value(ty)
                    }
                    (Some(x), None) if matches!(b.ty, Type::Never) => {
                        let ty = x.ty.clone();
                        a.tail = Some(x);
                        ty
                    }
                    (None, Some(y)) if matches!(a.ty, Type::Never) => {
                        let ty = y.ty.clone();
                        b.tail = Some(y);
                        ty
                    }
                    (None, None) if matches!((&a.ty, &b.ty), (Type::Never, Type::Never)) => {
                        Type::Never
                    }
                    (None, None) if !wants => Type::Unit,
                    (None, None) => return err(e.span, "neither side of this `if` gives a value"),
                    _ => return err(e.span, "only one side of this `if` gives a value"),
                };
                a.ty = ty.clone();
                b.ty = ty.clone();
                TExpr { ty, kind: TKind::If(Box::new(cond), a, Some(b)), line }
            }
            ExprKind::Load(file, part, types) => {
                self.tables_allowed(e.span)?;
                let path = files::place(&self.dir, file);
                let wanted: Vec<_> = types
                    .iter()
                    .map(|(n, ty, form)| Wanted {
                        name: n.text.clone(),
                        ty: *ty,
                        form: form.clone(),
                    })
                    .collect();
                let key = (path.clone(), part.clone(), wanted.clone());
                let id = match self.files.get(&key) {
                    Some(id) => *id,
                    None => {
                        let id = self.tables.len();
                        let mut wish = Wish {
                            words: self.words.as_ref(),
                            types: &wanted,
                            ..Default::default()
                        };
                        // Tests run, so they need the data itself.
                        let described = self.described.filter(|_| !self.in_test);
                        let keep = match described {
                            Some(_) => None,
                            None => kept::key_of_load(&path, part, &wish),
                        };
                        // What is kept has to be read, and the cells of a notebook can use a table
                        // long after the file has changed.
                        #[cfg(not(target_arch = "wasm32"))]
                        let in_cell = crate::cell::is_on();
                        #[cfg(target_arch = "wasm32")]
                        let in_cell = false;
                        wish.loose = keep.is_none() && !in_cell && !cfg!(target_arch = "wasm32");
                        wish.later = wish.loose
                            && wish.words.is_some()
                            && wanted.is_empty()
                            && !crate::many::is_pattern(&path);
                        let start = Clock::start();
                        let before = keep.and_then(|k| kept::loaded(k, self.words.as_ref()));
                        let table = match before {
                            Some(table) => table,
                            None => {
                                let table = match described {
                                    Some(all) => self.described(all, file, part, e.span)?,
                                    None => self.read_file(file, &path, part, &wish, e.span)?,
                                };
                                let table = self.typed(table, types, &wanted, (&path, part))?;
                                if let Some(key) = keep {
                                    let words = self.words.as_ref();
                                    kept::keep_load(key, table.clone(), start.took(), words);
                                }
                                table
                            }
                        };
                        if let Some(files) = self.expected {
                            let wrong = schema::differences(files, file, part, &table.schema);
                            if !wrong.is_empty() {
                                let file = schema::title(file, part);
                                return err_help(
                                    e.span,
                                    format!("{file} is not as the schema file says"),
                                    wrong.join("; "),
                                );
                            }
                        }
                        if let Some(key) = keep {
                            self.keys.insert(id, key);
                        }
                        self.tables.push(Arc::new(table));
                        self.files.insert(key, id);
                        let (file, part) = (file.clone(), part.clone());
                        let typed = wanted.into_iter().map(|w| w.name).collect();
                        self.loads.push(Load { file, part, typed, table: id });
                        id
                    }
                };
                let mut table = self.const_table(id, line);
                if let (Some(stories), Type::Table(schema)) = (&self.stories, &mut table.ty) {
                    let title = schema::title(file, part);
                    for field in Arc::make_mut(schema) {
                        field.made = stories.file(line, &title, &field.name);
                    }
                }
                table
            }
            ExprKind::Table(cols) => {
                self.tables_allowed(e.span)?;
                let table = self.table_literal(cols, e.span)?;
                if let Some(key) = kept::key_of_literal(&table) {
                    self.keys.insert(self.tables.len(), key);
                }
                self.tables.push(Arc::new(table));
                self.const_table(self.tables.len() - 1, line)
            }
            ExprKind::Pipe(source, steps) => {
                self.tables_allowed(e.span)?;
                self.pipe(source, steps, line)?
            }
        })
    }

    /// A table with the types that the script gives to its columns.
    fn typed(
        &self,
        table: Table,
        types: &[(Name, Ty, Option<Form>)],
        wanted: &[Wanted],
        (path, part): (&Path, &Part),
    ) -> Result<Table> {
        let mut columns: Vec<(usize, &Wanted)> = Vec::new();
        for ((n, ..), wanted) in types.iter().zip(wanted) {
            let Some(c) = table.schema.iter().position(|f| f.name == n.text) else {
                let near = closest(&n.text, table.schema.iter().map(|f| f.name.as_str()));
                let help = no_column_help(&n.text, &inputs(&table.schema), near);
                return err_help(n.span, format!("the file has no column `{}`", n.text), help);
            };
            if columns.iter().any(|(other, _)| *other == c) {
                return err(n.span, format!("`{}` is listed twice", n.text));
            }
            columns.push((c, wanted));
        }
        let rows = table.rows;
        let for_hints = table.clone();
        typed::apply(table, &columns).or_else(|(column, problem)| {
            let (name, ty, form) = &types[columns.iter().position(|c| c.0 == column).unwrap()];
            let n = &name.text;
            let (message, help) = match problem {
                Problem::Type(have) if ty.base == Base::Str => (
                    format!("`{n}` is {have} in the file, not text"),
                    format!("turn it into text with `|> derive {n} = str({n})`"),
                ),
                Problem::Type(have) => (
                    format!("`{n}` is {have} in the file, not {ty}"),
                    format!("write `{n}: {have}`, or leave it out"),
                ),
                Problem::Text(row, text, count) => (
                    format!(
                        "`{n}` should be {}, but {} it is {}",
                        ty.sure(),
                        typed::place(path, part, row),
                        quote(&text)
                    ),
                    match (form, typed::forms(&for_hints, column, ty.base)) {
                        (None, fit) if !fit.is_empty() => say_form(n, *ty, &fit),
                        (form, _) => {
                            let said = form.as_ref().map(|f| {
                                let text = quote(&f.text);
                                format!(" not written like {text}; correct them")
                            });
                            format!(
                                "{count} of {rows} rows are{} in the file, or load the column \
                                 with `{n}: str` and turn it into what you need",
                                said.as_deref().unwrap_or(" like that; correct them")
                            )
                        }
                    },
                ),
                Problem::Missing(row, count) => (
                    format!(
                        "`{n}` should be {ty}, but {} it is missing",
                        typed::place(path, part, row)
                    ),
                    format!(
                        "{count} of {rows} rows have no `{n}`; write `{n}: {ty}?` if that is fine"
                    ),
                ),
            };
            err_help(name.span, message, help)
        })
    }

    /// Adds to an error that a text column has almost only numbers, if that may be the cause.
    fn with_cause(&self, mut e: Error, steps: &[Step]) -> Error {
        let about_types = ["str", "text"].iter().any(|w| e.message.contains(w));
        let inside = |s: &&Step| s.span.start <= e.span.start && e.span.end <= s.span.end;
        let (Some(step), Some(rows)) = (steps.iter().find(inside), &self.rows) else { return e };
        if !about_types || self.offers.is_some() {
            return e;
        }
        for (token, _) in lex(&self.src[step.span.start..step.span.end]).unwrap_or_default() {
            let (Tok::Ident(name) | Tok::Quoted(name)) = token else { continue };
            let Some((id, c)) = rows
                .cols
                .iter()
                .find(|c| c.field.name == name && c.field.ty.base == Base::Str)
                .and_then(|c| c.field.origin)
            else {
                continue;
            };
            let Some(load) = self.loads.iter().find(|l| l.table == id) else { continue };
            // Then the script itself says so.
            if load.typed.contains(&name) {
                continue;
            }
            let table = &self.tables[id];
            let Some((what, row, text, n, all)) = typed::mostly(table, c) else {
                let fit = [Base::Float, Base::Date, Base::Time].map(|base| {
                    (
                        base,
                        if table.rows > 50_000_000 { vec![] } else { typed::forms(table, c, base) },
                    )
                });
                let Some((base, fit)) = fit.iter().find(|f| !f.1.is_empty()) else { continue };
                let cause = say_form(&name, Ty::new(*base, table.schema[c].ty.maybe), fit);
                let cause =
                    format!("`{name}` is text because of the way its values are written; {cause}");
                // Reading the text with a function would not know how it is written.
                let help = e.help.filter(|h| !h.starts_with("`to_"));
                e.help = Some(help.map_or(cause.clone(), |help| format!("{cause}; {help}")));
                break;
            };
            let place = typed::place(&files::place(&self.dir, &load.file), &load.part, row);
            let cause = if crate::csv::is_code(&text) {
                format!(
                    "`{name}` is text because values such as {} would lose their zeros",
                    quote(&text)
                )
            } else {
                format!(
                    "`{name}` is text because {n} of its {all} values {} not {what}, such as {} {place}",
                    if n == 1 { "is" } else { "are" },
                    quote(&text)
                )
            };
            e.help = Some(match e.help {
                Some(help) => format!("{cause}; {help}"),
                None => cause,
            });
            break;
        }
        e
    }

    fn read_file(
        &self,
        file: &String,
        path: &Path,
        part: &Part,
        wish: &Wish,
        span: Span,
    ) -> Result<Table> {
        files::read_for(path, part, wish).or_else(|message| {
            let message = format!("cannot load \"{file}\": {message}");
            if !path.exists() && crate::files_in(self.src).saves.contains(file) {
                return err_help(
                    span,
                    message,
                    "this script saves it, but a script is checked before it \
                     runs; use the table itself, with a name from `let`",
                );
            }
            err(span, message)
        })
    }

    /// A file that is not read, as an empty table.
    fn described(
        &mut self,
        all: &[Described],
        file: &str,
        part: &Part,
        span: Span,
    ) -> Result<Table> {
        let Some(d) = all.iter().find(|d| d.file == file && d.part == *part) else {
            return err_help(
                span,
                format!("the schema file does not describe {}", schema::title(file, part)),
                "`quartile schema` makes a schema file with all files of a script",
            );
        };
        let id = self.tables.len();
        for (column, values) in &d.values {
            self.values.insert((id, *column), values.clone());
        }
        let columns = d.schema.iter().map(|_| Default::default()).collect();
        Ok(Table { schema: Arc::new(d.schema.clone()), columns, rows: 0, large: None })
    }

    fn const_table(&self, id: usize, line: usize) -> TExpr {
        let mut schema = Schema::clone(&self.tables[id].schema);
        for (c, field) in schema.iter_mut().enumerate() {
            field.origin = Some((id, c));
        }
        TExpr { ty: Type::Table(Arc::new(schema)), kind: TKind::ConstTable(id), line }
    }

    fn tables_allowed(&self, span: Span) -> Result<()> {
        if self.rows.is_some() {
            err_help(
                span,
                "a pipeline cannot contain another pipeline",
                "store it first with `let`",
            )
        } else if let Some(f) = self.current.filter(|f| !self.funcs[*f].on_tables()) {
            err_help(
                span,
                format!("`{}` works on values, not on tables", self.funcs[f].name.text),
                "give it a parameter such as `orders: table`, or let it return `table`",
            )
        } else {
            Ok(())
        }
    }

    fn table_literal(&mut self, cols: &[(Name, Vec<Expr>)], span: Span) -> Result<Table> {
        let Some(first) = cols.first() else {
            return err(span, "a table needs at least one column");
        };
        let rows = first.1.len();
        let mut schema: Schema = Vec::new();
        let mut columns = Vec::new();
        for (name, cells) in cols {
            if schema.iter().any(|f| f.name == name.text) {
                return err(name.span, format!("there are two columns named `{}`", name.text));
            }
            if cells.len() != rows {
                return err(
                    name.span,
                    format!(
                        "`{}` has {} values, but `{}` has {rows}",
                        name.text,
                        cells.len(),
                        first.0.text
                    ),
                );
            }
            let mut ty: Option<Ty> = None;
            let mut maybe = false;
            for c in cells {
                let t = match c.kind {
                    ExprKind::Missing => {
                        maybe = true;
                        continue;
                    }
                    ExprKind::Int(_) => INT,
                    ExprKind::Float(_) => FLOAT,
                    ExprKind::Bool(_) => BOOL,
                    ExprKind::Str(_) => STR,
                    ExprKind::Date(_) => DATE,
                    ExprKind::Time(_) => TIME,
                    _ => return err(c.span, "a table can only contain plain values"),
                };
                ty = Some(match ty {
                    None => t,
                    Some(o) => match o.base.common(t.base) {
                        Some(base) => Ty::new(base, false),
                        None => {
                            let message = format!("`{}` holds {o}, but this is {t}", name.text);
                            return err(c.span, message);
                        }
                    },
                });
            }
            let ty = Ty { maybe, ..ty.unwrap_or(STR) };
            let mut col = Vec::with_capacity(rows);
            for c in cells {
                let e = self.want(c, ty, "this value")?;
                col.push(match e.kind {
                    TKind::Const(v) => v,
                    TKind::ToFloat(inner) => match inner.kind {
                        TKind::Const(v) => (v as f64).to_bits() as i64,
                        _ => unreachable!(),
                    },
                    _ => unreachable!(),
                });
            }
            let missing = col.iter().filter(|v| maybe && ty.base.is_missing(**v)).count();
            schema.push(Field {
                name: name.text.clone(),
                ty,
                seen: Some((missing, rows)),
                origin: None,
                made: 0,
            });
            columns.push(col.into());
        }
        Ok(Table { schema: Arc::new(schema), columns, rows, large: None })
    }

    /// What to do when a text meets a number.
    fn text_or_number(&self, text: Side, number: Side) -> Option<String> {
        let written = |s: Span| Some(self.src[s.start..s.end].trim()).filter(|t| !t.contains('\n'));
        let (to, zero) = match number.0.base {
            Base::Int => ("to_int", "0"),
            Base::Float => ("to_float", "0.0"),
            _ => return None,
        };
        let is_const = |side: Side| matches!(side.1.kind, TKind::Const(_));
        if text.0.base != Base::Str || is_const(text) {
            return None;
        }
        let t = written(text.2).filter(|t| !t.starts_with('"'))?;
        let n = written(number.2)?;
        let read = format!(
            "`{to}({t}) ?? {zero}` reads the text as a number, with {zero} for what is not one"
        );
        Some(match is_const(number) {
            true => format!("{read}; `\"{n}\"` in quotes is a text"),
            false => read,
        })
    }

    /// Brings two expressions to one type.
    fn unify(&self, a: TExpr, b: TExpr, sa: Span, sb: Span) -> Result<(TExpr, TExpr, Ty)> {
        let ty = match (&a.ty, &b.ty) {
            (Type::Value(x), Type::Value(y)) => {
                let Some(base) = x.base.common(y.base) else {
                    let message = format!("this is {y}, but the other side is {x}");
                    let (sides, text) = ([(x, &a, sa), (y, &b, sb)], x.base == Base::Str);
                    return match self.text_or_number(sides[!text as usize], sides[text as usize]) {
                        Some(help) => err_help(sb, message, help),
                        None => err(sb, message),
                    };
                };
                let unit = match (x.unit, y.unit) {
                    (u, v) if u == v => u,
                    (_, v) if is_plain_number(&a) => v,
                    (u, _) if is_plain_number(&b) => u,
                    (u, v) => return self.units_differ(u, v, sa, sb),
                };
                Ty { base, maybe: x.maybe || y.maybe, unit }
            }
            (Type::Value(x), Type::Missing) | (Type::Missing, Type::Value(x)) => x.maybe(),
            (Type::Missing, Type::Missing) => {
                return err(sa, "`missing` alone does not say which type it is");
            }
            (Type::Value(_), _) => return err(sb, "this does not give a value"),
            _ => return err(sa, "this does not give a value"),
        };
        // Keep each side as strict as it was, so `??` knows what it removes.
        let side = |e: &TExpr| Ty { maybe: !matches!(e.ty, Type::Value(t) if !t.maybe), ..ty };
        let (ta, tb) = (side(&a), side(&b));
        Ok((self.coerce(a, ta, sa, "this")?, self.coerce(b, tb, sb, "this")?, ty))
    }

    fn units_differ<T>(&self, u: Unit, v: Unit, sa: Span, sb: Span) -> Result<T> {
        let text = |s: Span| &self.src[s.start..s.end];
        // What has no unit yet, or else the second, is what changes.
        let (message, help) = match (u, v) {
            (Unit::NONE, v) => (
                format!("this is in {v}, but the other side has no unit"),
                unit_help(text(sa), u, v),
            ),
            (u, Unit::NONE) => (
                format!("this has no unit, but the other side is in {u}"),
                unit_help(text(sb), v, u),
            ),
            (u, v) => {
                (format!("this is in {v}, but the other side is in {u}"), unit_help(text(sb), v, u))
            }
        };
        err_help(sb, message, help)
    }

    fn bin(&mut self, op: Op, a: &Expr, b: &Expr, line: usize) -> Result<TExpr> {
        if matches!(op, Op::And | Op::Or) {
            let what = if op == Op::And { "`and`" } else { "`or`" };
            let x = Box::new(self.want(a, BOOL, what)?);
            let y = Box::new(self.want(b, BOOL, what)?);
            return Ok(value(
                BOOL,
                if op == Op::And { TKind::And(x, y) } else { TKind::Or(x, y) },
                line,
            ));
        }
        let left = self.expr(a, true)?;
        let right = self.expr(b, true)?;
        self.bin_values(op, (left, a), (right, b), line)
    }

    fn in_list(&mut self, a: &Expr, items: &[Expr], not: bool, line: usize) -> Result<TExpr> {
        let left = self.expr(a, true)?;
        match left.ty {
            Type::Value(ty) if ty.maybe => return self.may_be_missing(&left, a.span),
            Type::Value(_) => {}
            Type::Missing => return err(a.span, "`missing` alone does not say which type it is"),
            _ => return err(a.span, "this does not give a value"),
        }
        let slot = self.slots;
        self.slots += 1;
        let local = TExpr { ty: left.ty.clone(), kind: TKind::Local(slot), line: left.line };
        let mut result = None;
        for b in items {
            let right = self.expr(b, true)?;
            let cmp = self.bin_values(Op::Eq, (local.clone(), a), (right, b), line).map_err(
                |mut e| {
                    if e.span == a.span.to(b.span) {
                        e.span = b.span;
                    }
                    e
                },
            )?;
            result = Some(match result {
                None => cmp,
                Some(prev) => value(BOOL, TKind::Or(Box::new(prev), Box::new(cmp)), line),
            });
        }
        let mut result = result.unwrap_or_else(|| value(BOOL, TKind::Const(0), line));
        if not {
            result = value(BOOL, TKind::Not(Box::new(result)), line);
        }
        Ok(value(BOOL, TKind::Bind(slot, Box::new(left), Box::new(result)), line))
    }

    fn bin_values(
        &self,
        op: Op,
        (left, a): (TExpr, &Expr),
        (right, b): (TExpr, &Expr),
        line: usize,
    ) -> Result<TExpr> {
        let compare = matches!(op, Op::Eq | Op::Ne | Op::Lt | Op::Le | Op::Gt | Op::Ge);
        let sides = [(&left, a, b), (&right, b, a)];
        for (t, e, other) in sides {
            if matches!(t.ty, Type::Missing) && compare {
                let text = &self.src[other.span.start..other.span.end];
                return err_help(
                    e.span,
                    "nothing equals `missing`",
                    format!("write `{text} is missing`"),
                );
            }
        }
        for (t, e, _) in sides {
            if matches!(t.ty, Type::Value(ty) if ty.maybe) {
                return self.may_be_missing(t, e.span);
            }
        }
        let is_str = |t: &TExpr| matches!(t.ty, Type::Value(STR));
        if op == Op::Add && is_str(&left) != is_str(&right) {
            let other = if is_str(&left) { b } else { a };
            let text = &self.src[other.span.start..other.span.end];
            return err_help(
                other.span,
                "text can only be joined to text",
                format!("convert it with `str({text})`"),
            );
        }
        let base = |t: &TExpr| if let Type::Value(t) = t.ty { Some(t.base) } else { None };
        let right = match (base(&left), right.ty.clone()) {
            (Some(Base::Date | Base::Time), Type::Value(ty)) if ty.unit != Unit::NONE => {
                if Some(ty.unit) != units::find("day") {
                    return err_help(
                        b.span,
                        format!("only days can be added to a date, but this is in {}", ty.unit),
                        "use `add_hours`, `add_minutes` or `add_seconds` for less than a day",
                    );
                }
                bare(right).0
            }
            _ => right,
        };
        match (base(&left), base(&right)) {
            (Some(Base::Date), Some(Base::Int)) if matches!(op, Op::Add | Op::Sub) => {
                let kind = TKind::MoveDate(op, Box::new(left), Box::new(right));
                return Ok(value(DATE, kind, line));
            }
            (Some(Base::Date), Some(Base::Date)) if op == Op::Sub => {
                let kind = TKind::Arith(op, Box::new(left), Box::new(right));
                return Ok(value(INT, kind, line));
            }
            (Some(Base::Time), Some(Base::Int)) if matches!(op, Op::Add | Op::Sub) => {
                let day = Box::new(value(INT, TKind::Const(date::DAY), line));
                let days = value(INT, TKind::Arith(Op::Mul, Box::new(right), day), line);
                let kind = TKind::MoveDate(op, Box::new(left), Box::new(days));
                return Ok(value(TIME, kind, line));
            }
            (Some(Base::Date | Base::Time), Some(Base::Date | Base::Time)) if op == Op::Sub => {
                let left = Box::new(self.coerce(left, TIME, a.span, "this")?);
                let right = Box::new(self.coerce(right, TIME, b.span, "this")?);
                let apart = Box::new(value(INT, TKind::Arith(op, left, right), line));
                let apart = Box::new(value(FLOAT, TKind::ToFloat(apart), line));
                let day = (date::DAY as f64).to_bits() as i64;
                let day = Box::new(value(FLOAT, TKind::Const(day), line));
                return Ok(value(FLOAT, TKind::Arith(Op::Div, apart, day), line));
            }
            (Some(Base::Date | Base::Time), Some(Base::Float))
                if matches!(op, Op::Add | Op::Sub) =>
            {
                return err_help(
                    b.span,
                    "only whole days can be added to a date",
                    "use `add_hours`, `add_minutes` or `add_seconds` for less than a day",
                );
            }
            (Some(Base::Time), Some(Base::Str)) | (Some(Base::Str), Some(Base::Time)) => {
                return err_help(
                    a.span.to(b.span),
                    "a date with a time and a text cannot be used together",
                    "write the time as `@2026-12-31 14:30`, or turn text into one with `to_datetime`",
                );
            }
            (Some(Base::Date), Some(Base::Str)) | (Some(Base::Str), Some(Base::Date)) => {
                return err_help(
                    a.span.to(b.span),
                    "a date and a text cannot be used together",
                    "write a date as `@2026-12-31`, or turn text into one with `to_date`",
                );
            }
            _ => {}
        }
        let (left, right, new) = match op {
            Op::Mul | Op::Div | Op::IntDiv => {
                let ((left, u), (right, v)) = (bare(left), bare(right));
                let new = units::times(u, v, if op == Op::Mul { 1 } else { -1 });
                let Some(new) = new else {
                    return err(a.span.to(b.span), "the unit of this has too many parts");
                };
                (left, right, Some(new))
            }
            _ => (left, right, None),
        };
        let (x, y, ty) = self.unify(left, right, a.span, b.span)?;
        let ty = Ty { unit: new.unwrap_or(ty.unit), ..ty };
        let (x, y) = (Box::new(x), Box::new(y));
        if compare {
            if ty.base == Base::Bool && !matches!(op, Op::Eq | Op::Ne) {
                return err(a.span.to(b.span), "true and false have no order");
            }
            return Ok(value(BOOL, TKind::Compare(op, x, y), line));
        }
        match ty.base {
            Base::Str if op == Op::Add => return Ok(value(STR, TKind::Arith(op, x, y), line)),
            Base::Date | Base::Time => {
                return err_help(
                    a.span.to(b.span),
                    "this is not something dates can do",
                    "add or subtract a number of days, or subtract two dates",
                );
            }
            Base::Str | Base::Bool => {
                return err(a.span.to(b.span), format!("cannot do arithmetic with {ty}"));
            }
            Base::Float if op == Op::IntDiv => {
                return err_help(
                    a.span.to(b.span),
                    "`//` divides whole numbers",
                    "use `/`, or `floor(a / b)`",
                );
            }
            _ => {}
        }
        if op == Op::Div && ty.base == Base::Int {
            let f = |e: Box<TExpr>| Box::new(value(FLOAT, TKind::ToFloat(e), line));
            let ty = Ty { base: Base::Float, ..ty };
            return Ok(value(ty, TKind::Arith(op, f(x), f(y)), line));
        }
        Ok(value(ty, TKind::Arith(op, x, y), line))
    }

    /// If `name` is the marker, collects what could stand there.
    fn offer(&mut self, name: &str, list: impl FnOnce(&Self) -> Vec<Offer>) {
        if self.offers.is_some() && name == MARKER {
            self.offers = Some(list(self));
        }
    }

    fn value_offers(&self) -> Vec<Offer> {
        let columns = if self.in_kernel() { self.column_offers() } else { Vec::new() };
        let variables = self.variable_offers(!self.in_kernel());
        columns.into_iter().chain(variables).chain(self.function_offers()).collect()
    }

    fn column_offers(&self) -> Vec<Offer> {
        self.rows.iter().flat_map(|r| &r.cols).map(|c| Offer::column(&c.field)).collect()
    }

    fn variable_offers(&self, tables: bool) -> Vec<Offer> {
        let vars = self.scopes.iter().flatten();
        let mut offers: Vec<Offer> = vars
            .filter(|(_, v)| tables || !matches!(v.ty, Type::Table(_)))
            .map(|(name, v)| match &v.ty {
                Type::Value(ty) => Offer::new("variable", name, &ty.to_string(), ""),
                Type::Table(schema) => {
                    Offer::new("table", name, "table", &format!("with {}", columns(schema)))
                }
                _ => Offer::new("variable", name, "", ""),
            })
            .collect();
        offers.sort_by(|a, b| a.name.cmp(&b.name));
        offers
    }

    fn function_offers(&self) -> Vec<Offer> {
        let in_reach = |f: &&Func| self.sigs.contains_key(&(0, f.name.text.clone()));
        let fits = |f: &&Func| !self.in_kernel() || !f.on_tables();
        let own = self.funcs.iter().filter(in_reach).filter(fits).map(|f| {
            let params: Vec<&str> = f.params.iter().map(|p| p.0.text.as_str()).collect();
            let form = format!("{}({})", f.name.text, params.join(", "));
            Offer::new("function", &f.name.text, &form, "")
        });
        let mut offers: Vec<Offer> = own.collect();
        for f in functions::all() {
            if offers.iter().all(|o| o.name != f.name) {
                offers.push(Offer::new("function", f.name, f.example, f.about));
            }
        }
        offers
    }

    fn aggregate_offers(&self) -> Vec<Offer> {
        aggregates::all().map(|a| Offer::new("function", a.name, &a.form(), a.about)).collect()
    }

    fn name(&mut self, name: &str, span: Span) -> Result<TExpr> {
        self.offer(name, |c| c.value_offers());
        let line = self.line(span);
        let var = self.lookup(name);
        if self.in_kernel() {
            let rows = self.rows.as_mut().unwrap();
            let col = rows.cols.iter().find(|c| c.field.name == name);
            match (col, &var) {
                // A table is never a value, so then the column is meant.
                (Some(_), Some(Var { ty: Type::Value(_), .. })) => {
                    return err_help(
                        span,
                        format!("`{name}` is both a column and a variable"),
                        "rename the variable so that it is clear which one you mean",
                    );
                }
                (Some(c), _) => {
                    let (ty, source) = (c.field.ty, c.source);
                    self.used.values.push(c.field.made);
                    rows.read(source);
                    return Ok(value(ty, TKind::Column(source), line));
                }
                (None, Some(v)) if v.slot < rows.first_slot => {
                    if !matches!(v.ty, Type::Value(_)) {
                        return err_help(
                            span,
                            format!("`{name}` is a table"),
                            "combine tables with `join`",
                        );
                    }
                    self.used.values.extend(self.told.get(&v.slot));
                    let e = TExpr { ty: v.ty.clone(), kind: TKind::Local(v.slot), line };
                    return Ok(TExpr {
                        ty: v.ty.clone(),
                        kind: TKind::Capture(rows.capture(e)),
                        line,
                    });
                }
                _ => {}
            }
        }
        if let Some(v) = var {
            self.used.values.extend(self.told.get(&v.slot));
            return Ok(TExpr { ty: v.ty, kind: TKind::Local(v.slot), line });
        }
        let vars = self.scopes.iter().flat_map(|s| s.keys()).map(String::as_str);
        if self.in_kernel() {
            let cols = &self.rows.as_ref().unwrap().cols;
            let names = cols.iter().map(|c| c.field.name.as_str());
            let help = no_column_help(name, cols, closest(name, names.chain(vars)));
            let help = hints::value(name).map_or(help, str::to_string);
            return err_help(span, format!("there is no column or variable `{name}`"), help);
        }
        let message = format!("there is no variable `{name}`");
        match (hints::value(name), closest(name, vars)) {
            (Some(hint), _) => err_help(span, message, hint),
            (None, Some(s)) => err_help(span, message, format!("did you mean `{s}`?")),
            (None, None) => err(span, message),
        }
    }

    fn call(&mut self, name: &Name, args: &[Expr], span: Span, line: usize) -> Result<TExpr> {
        if name.text == "print" {
            if self.in_kernel() {
                return err_help(
                    span,
                    "`print` cannot be used inside a pipeline",
                    "use `|> show` to print a table",
                );
            }
            if let Some(f) = self.current {
                self.prints[f] = true;
            }
            let mut out = Vec::new();
            for a in args {
                let t = self.expr(a, true)?;
                match t.ty {
                    Type::Value(_) => out.push(t),
                    Type::Table(_) => {
                        return err_help(
                            a.span,
                            "`print` prints values",
                            "print a table with `|> show`",
                        );
                    }
                    Type::Missing => out.push(self.coerce(t, STR.maybe(), a.span, "")?),
                    _ => return err(a.span, "this does not give a value"),
                }
            }
            return Ok(TExpr { ty: Type::Unit, kind: TKind::Print(out), line });
        }
        let file = file_at(self.starts, name.span);
        if let Some(&id) = self.sigs.get(&(file, name.text.clone())) {
            let f = &self.funcs[id];
            if args.len() != f.params.len() {
                return err(
                    span,
                    format!(
                        "`{}` takes {} arguments, but got {}",
                        name.text,
                        f.params.len(),
                        args.len()
                    ),
                );
            }
            if f.on_tables() {
                if self.rows.is_some() {
                    return err_help(
                        span,
                        format!("`{}` works with whole tables, not inside a step", name.text),
                        "call it first, and store the result with `let`",
                    );
                }
                self.tables_allowed(span)?;
            }
            if self.in_kernel() {
                self.kernel_calls.push((id, span));
            }
            if let Some(c) = self.current {
                self.calls[c].push(id);
            }
            let mut out = Vec::new();
            let mut tables = Vec::new();
            for (a, (p, shape)) in args.iter().zip(&f.params) {
                let what = format!("`{}`", p.text);
                let Shape::Value(ty) = shape else {
                    let t = self.expr(a, true)?;
                    let Type::Table(schema) = &t.ty else {
                        return err(a.span, format!("{what} must be a table"));
                    };
                    tables.push(schema.clone());
                    out.push(t);
                    continue;
                };
                out.push(self.want(a, *ty, &what)?);
            }
            if f.on_tables() {
                let (id, ty) = self.copy(id, tables, span)?;
                return Ok(TExpr { ty, kind: TKind::Call(id, out), line });
            }
            let ty = match f.ret {
                Some(Shape::Value(ty)) => Type::Value(ty),
                _ => Type::Unit,
            };
            return Ok(TExpr { ty, kind: TKind::Call(id, out), line });
        }
        let versions: Vec<_> = functions::all().filter(|f| f.name == name.text).collect();
        let counts = |f: &&functions::Function| f.code.signature().0.len() == args.len();
        let is_aggregate = aggregates::all().any(|a| a.name == name.text);
        if versions.is_empty() || is_aggregate && !versions.iter().any(counts) {
            let message = format!("there is no function `{}`", name.text);
            if let Some(w) = window::find(&name.text) {
                return err_help(
                    span,
                    format!("`{}` looks at other rows, so it cannot be used here", name.text),
                    format!("use it in `window`, such as `|> window {{ x = {} }}`", w.form),
                );
            }
            if is_aggregate {
                let two = match versions.first() {
                    Some(f) => format!("; for two numbers, write `{}`", f.example),
                    None => String::new(),
                };
                return err_help(
                    span,
                    format!("`{}` summarizes many rows, so it cannot be used here", name.text),
                    format!(
                        "use it in `group`, `summarize` or `compute`, such as `|> compute {}(...)`{two}",
                        name.text
                    ),
                );
            }
            let names = functions::all()
                .map(|f| f.name)
                .chain(self.sigs.keys().filter(|k| k.0 == file).map(|k| k.1.as_str()));
            return match (closest(&name.text, names), hints::function(&name.text)) {
                (_, Some(hint)) => err_help(name.span, message, hint),
                (Some(s), None) => err_help(name.span, message, format!("did you mean `{s}`?")),
                (None, None) => {
                    err_help(name.span, message, "`quartile functions` lists the built-in ones")
                }
            };
        }
        let mut typed = Vec::new();
        for a in args {
            typed.push(self.expr(a, true)?);
        }
        let fits = |f: &&&functions::Function, exact: bool| {
            let (params, _) = f.code.signature();
            params.len() == typed.len()
                && params.iter().zip(&typed).all(|(p, t)| match t.ty {
                    Type::Value(t) => t.base == p.base || !exact && t.base.fits(p.base),
                    _ => false,
                })
        };
        let found = versions
            .iter()
            .find(|f| fits(f, true))
            .or_else(|| versions.iter().find(|f| fits(f, false)));
        let Some(f) = found else {
            let forms: Vec<String> = versions
                .iter()
                .map(|f| {
                    let params: Vec<String> =
                        f.code.signature().0.iter().map(Ty::to_string).collect();
                    format!("{}({})", f.name, params.join(", "))
                })
                .collect();
            return err_help(
                span,
                format!("`{}` does not take these arguments", name.text),
                format!("it is used as {}", forms.join(" or ")),
            );
        };
        if pattern::USERS.contains(&f.name)
            && let TKind::Const(text) = typed[1].kind
            && let Some(why) = pattern::problem(text::get(text))
        {
            return err_help(
                args[1].span,
                format!("this pattern does not work: {why}"),
                "signs such as `( [ { . * + ? ^ $ |` have a meaning in patterns; put `\\` in front of one that is meant as it is, as in r\"\\$5\"",
            );
        }
        if zone::USERS.contains(&f.name)
            && let TKind::Const(name) = typed[1].kind
            && let Some(help) = zone::problem(text::get(name))
        {
            let name = quote(text::get(name));
            return err_help(args[1].span, format!("there is no time zone {name}"), help);
        }
        let (params, ret) = f.code.signature();
        let unit = self.unit_of_call(f.name, &mut typed, args, span)?;
        let mut out = Vec::new();
        for ((t, a), p) in typed.into_iter().zip(args).zip(params) {
            out.push(self.coerce(t, *p, a.span, "this argument")?);
        }
        let ret = Ty { unit, ..ret };
        Ok(value(ret, TKind::Builtin(f, out), line))
    }

    /// The unit that a built-in function gives. Takes the units off the arguments that may have them.
    fn unit_of_call(
        &self,
        name: &str,
        given: &mut [TExpr],
        args: &[Expr],
        span: Span,
    ) -> Result<Unit> {
        let first = given.iter().map(unit_of).find(|u| *u != Unit::NONE);
        let Some(mut unit) = first else { return Ok(Unit::NONE) };
        let effect = units::of_function(name);
        if effect == Effect::Plain {
            let at = given.iter().position(|t| unit_of(t) == unit).unwrap();
            let text = &self.src[args[at].span.start..args[at].span.end];
            return err_help(
                args[at].span,
                format!("`{name}` takes a plain number, but this is in {unit}"),
                plain_help(text, unit),
            );
        }
        if effect == Effect::Keeps {
            // All of them are compared, so they need the same one.
            for i in 1..given.len() {
                let (a, b) = (given[0].clone(), given[i].clone());
                unit = self.unify(a, b, args[0].span, args[i].span)?.2.unit;
            }
            given.iter_mut().for_each(|t| *t = bare(t.clone()).0);
            return Ok(unit);
        }
        unit = unit_of(&given[0]);
        given[0] = bare(given[0].clone()).0;
        match effect {
            Effect::Drops => Ok(Unit::NONE),
            Effect::Root => units::root(unit)
                .map_or_else(|| err(span, format!("the square root of {unit} is not a unit")), Ok),
            Effect::Power if unit != Unit::NONE => {
                let n = match &args[1].kind {
                    ExprKind::Int(n) => Some(*n as f64),
                    ExprKind::Float(n) => Some(*n),
                    _ => None,
                };
                let n = n.filter(|n| n.fract() == 0.0 && n.abs() < 100.0).map(|n| n as i32);
                match n.and_then(|n| units::times(Unit::NONE, unit, n)) {
                    Some(unit) => Ok(unit),
                    None => err_help(
                        args[1].span,
                        format!("with a number in {unit}, this has to be a whole number"),
                        "write it out, such as `2.0`, so that the unit of the result is known",
                    ),
                }
            }
            _ => Ok(unit),
        }
    }

    // Pipelines.

    fn pipe(&mut self, source: &Expr, steps: &[Step], line: usize) -> Result<TExpr> {
        let from = self.expr(source, true)?;
        let Type::Table(schema) = from.ty.clone() else {
            return err(source.span, "a pipeline starts from a table");
        };
        self.rows = Some(Rows {
            cols: inputs(&schema),
            captures: Vec::new(),
            reads: Vec::new(),
            first_slot: self.slots,
            active: false,
        });
        let result = self.steps(steps, schema).map_err(|e| self.with_cause(e, steps));
        let rows = self.rows.take().unwrap();
        let (plan_steps, ty) = result?;
        self.plans.push(Plan::new(plan_steps, line, false));
        let kind = TKind::Run {
            plan: self.plans.len() - 1,
            source: Box::new(from),
            captures: rows.captures,
        };
        Ok(TExpr { ty, kind, line })
    }

    /// For `quartile explain`: a step made a column of what it used.
    fn tell(&self, before: &str, text: Span) -> u32 {
        let Some(stories) = &self.stories else { return 0 };
        let used = self.used.clone();
        let line = self.line(text);
        let text = format!("{before}{}", &self.src[text.start..text.end]);
        match ["derive ", "rename ", "units ", "window"].iter().any(|s| text.starts_with(s)) {
            true => stories.column(line, &text, used),
            false => stories.rows(line, &text, used),
        }
    }

    /// The same for a variable that holds a table or a value.
    fn tell_of_variable(&mut self, name: &Name, slot: usize, ty: &Type, text: Span) {
        let Some(stories) = self.stories.as_ref().filter(|_| !self.in_test) else { return };
        let line = self.line(text);
        let result = format!("let {}", name.text);
        match ty {
            Type::Table(schema) => {
                stories.result(line, &result, Some(&name.text), Schema::clone(schema));
            }
            Type::Value(ty) => {
                let made = stories.column(line, &self.src[text.start..text.end], self.used.clone());
                let field =
                    Field { name: name.text.clone(), ty: *ty, seen: None, origin: None, made };
                stories.result(line, &result, Some(&name.text), vec![field]);
                self.told.insert(slot, made);
            }
            _ => {}
        }
    }

    /// The same for a step that changes which rows there are, or that shows or saves them.
    fn tell_of_rows(&mut self, step: &Step) {
        if self.stories.is_none() {
            return;
        }
        let (line, text) = (self.line(step.span), &self.src[step.span.start..step.span.end]);
        let stories = self.stories.as_ref().unwrap();
        let cols = &mut self.rows.as_mut().unwrap().cols;
        match &step.kind {
            StepKind::Where(_)
            | StepKind::DropMissing(_)
            | StepKind::Sort(_)
            | StepKind::Distinct(_)
            | StepKind::Take(_)
            | StepKind::Join(..) => {
                for c in cols {
                    let used = Used { values: vec![c.field.made], rows: Vec::new() };
                    c.field.made = stories.rows(line, text, used);
                }
            }
            StepKind::Show | StepKind::Save(_) | StepKind::Chart(..) if !self.in_test => {
                let fields = cols.iter().map(|c| c.field.clone()).collect();
                stories.result(line, text, None, fields);
            }
            _ => {}
        }
    }

    fn cols(&mut self) -> &mut Vec<Col> {
        &mut self.rows.as_mut().unwrap().cols
    }

    /// The position of a column among the current ones.
    fn col(&mut self, name: &Name) -> Result<usize> {
        self.offer(&name.text, |c| c.column_offers());
        let cols = &self.rows.as_ref().unwrap().cols;
        match cols.iter().position(|c| c.field.name == name.text) {
            Some(i) => {
                self.used.values.push(cols[i].field.made);
                Ok(i)
            }
            None => {
                let near = closest(&name.text, cols.iter().map(|c| c.field.name.as_str()));
                let help = no_column_help(&name.text, cols, near);
                err_help(name.span, format!("there is no column `{}`", name.text), help)
            }
        }
    }

    /// Checks an expression over columns. `within` is the part of the script
    /// where the same columns can be used, for editors.
    fn row_expr(
        &mut self,
        within: Span,
        f: impl FnOnce(&mut Self) -> Result<TExpr>,
    ) -> Result<TExpr> {
        self.rows.as_mut().unwrap().active = true;
        let loops = std::mem::take(&mut self.loops);
        let out = f(self);
        self.loops = loops;
        // An earlier mistake in the expression does not keep an editor from
        // offering columns.
        if out.is_err()
            && self.offers.as_ref().is_some_and(Vec::is_empty)
            && self.src[within.start..within.end].contains(MARKER)
        {
            self.offer(MARKER, |c| c.value_offers());
        }
        self.rows.as_mut().unwrap().active = false;
        out
    }

    fn steps(&mut self, steps: &[Step], schema: Arc<Schema>) -> Result<(Vec<PlanStep>, Type)> {
        let mut out: Vec<PlanStep> = Vec::new();
        // The kernel being built: row-by-row steps are added to it until a
        // step needs the whole table.
        let mut kernel = Building { inputs: schema.len(), ..Default::default() };
        for (i, step) in steps.iter().enumerate() {
            let line = self.line(step.span);
            self.used = Used::default();
            match &step.kind {
                StepKind::Where(e) => {
                    let cond = self.row_expr(e.span, |c| c.want(e, BOOL, "`where`"))?;
                    kernel.filter(cond, format!("where {}", &self.src[e.span.start..e.span.end]));
                }
                StepKind::Derive(cols) => {
                    for (name, e) in cols {
                        self.used = Used::default();
                        let t = self.row_expr(step.span, |c| c.expr(e, true))?;
                        let ty = match t.ty {
                            Type::Value(ty) => ty,
                            Type::Missing => {
                                return err(
                                    e.span,
                                    "`missing` alone does not say which type it is",
                                );
                            }
                            _ => return err(e.span, "this does not give a value"),
                        };
                        let source = kernel.derive(t);
                        let made = self.tell("derive ", name.span.to(e.span));
                        let col = Col {
                            field: Field {
                                name: name.text.clone(),
                                ty,
                                seen: None,
                                origin: None,
                                made,
                            },
                            source,
                        };
                        let cols = self.cols();
                        match cols.iter_mut().find(|c| c.field.name == name.text) {
                            Some(old) => *old = col,
                            None => cols.push(col),
                        }
                    }
                }
                StepKind::Select(names) => {
                    let mut keep: Vec<Col> = Vec::new();
                    for n in names {
                        let i = self.col(n)?;
                        if keep.iter().any(|c| c.field.name == n.text) {
                            return err(n.span, format!("`{}` is selected twice", n.text));
                        }
                        keep.push(self.cols()[i].clone());
                    }
                    *self.cols() = keep;
                    kernel.changed = true;
                }
                StepKind::Drop(names) => {
                    for n in names {
                        let i = self.col(n)?;
                        self.cols().remove(i);
                    }
                    if self.cols().is_empty() {
                        return err(step.span, "this would leave no columns");
                    }
                    kernel.changed = true;
                }
                StepKind::DropMissing(names) => {
                    // Without names, it is about all columns that can be missing.
                    let all: Vec<Name> = match names.is_empty() {
                        true => {
                            let can = |f: &&Col| f.field.ty.maybe || f.field.ty.base == Base::Float;
                            let name =
                                |c: &Col| Name { text: c.field.name.clone(), span: step.span };
                            self.cols().iter().filter(can).map(name).collect()
                        }
                        false => Vec::new(),
                    };
                    for n in names.iter().chain(&all) {
                        let i = self.col(n)?;
                        let col = &mut self.cols()[i];
                        let e = value(col.field.ty, TKind::Column(col.source), line);
                        col.field.ty = col.field.ty.sure();
                        col.field.seen = None;
                        // A float can also be missing because a calculation has no answer.
                        if matches!(e.ty, Type::Value(t) if t.maybe || t.base == Base::Float) {
                            let source = col.source;
                            self.rows.as_mut().unwrap().read(source);
                            let cond = value(BOOL, TKind::IsMissing(Box::new(e), true), line);
                            kernel.filter(cond, format!("drop missing {}", n.text));
                        }
                    }
                    kernel.changed = true;
                }
                StepKind::Rename(pairs) => {
                    for (new, old) in pairs {
                        let i = self.col(old)?;
                        if self.cols().iter().any(|c| c.field.name == new.text) {
                            return err(
                                new.span,
                                format!("there already is a column `{}`", new.text),
                            );
                        }
                        self.cols()[i].field.name = new.text.clone();
                        self.used = Used::default();
                        self.used.values.push(self.rows.as_ref().unwrap().cols[i].field.made);
                        self.cols()[i].field.made = self.tell("rename ", new.span.to(old.span));
                    }
                    kernel.changed = true;
                }
                StepKind::Units(given) => {
                    for (name, unit) in given {
                        let i = self.col(name)?;
                        let ty = self.cols()[i].field.ty;
                        let n = &name.text;
                        if !matches!(ty.base, Base::Int | Base::Float) {
                            return err(
                                name.span,
                                format!("only a number can have a unit, but `{n}` is {ty}"),
                            );
                        }
                        if ty.unit != Unit::NONE && ty.unit != *unit {
                            return err_help(
                                name.span,
                                format!("`{n}` is in {} already", ty.unit),
                                match units::change(ty.unit, *unit) {
                                    Some(_) => format!(
                                        "convert it with `|> derive {n} = {n} as {}`",
                                        in_brackets(*unit)
                                    ),
                                    None => {
                                        "`units` only says what the numbers of a file are".into()
                                    }
                                },
                            );
                        }
                        self.cols()[i].field.ty.unit = *unit;
                        self.used = Used::default();
                        self.used.values.push(self.rows.as_ref().unwrap().cols[i].field.made);
                        self.cols()[i].field.made = self.tell("", step.span);
                    }
                    kernel.changed = true;
                }
                StepKind::Sort(keys) => {
                    let mut by = Vec::new();
                    for (n, descending) in keys {
                        by.push((self.col(n)?, *descending));
                    }
                    self.flush(&mut kernel, &mut out);
                    out.push(PlanStep::Sort(by));
                }
                StepKind::Distinct(names) => {
                    let mut by = Vec::new();
                    for n in names {
                        by.push(self.col(n)?);
                    }
                    if names.is_empty() {
                        by.extend(0..self.cols().len());
                    }
                    self.flush(&mut kernel, &mut out);
                    out.push(PlanStep::Distinct(by));
                }
                StepKind::Take(n) => {
                    let e = self.outside(n)?;
                    let e = self.coerce(e, INT, n.span, "`take`")?;
                    self.flush(&mut kernel, &mut out);
                    out.push(PlanStep::Take { capture: self.rows.as_mut().unwrap().capture(e) });
                }
                StepKind::Group(keys, aggs) => {
                    let mut kept: Vec<Col> = Vec::new();
                    for n in keys {
                        let i = self.col(n)?;
                        let col = self.cols()[i].clone();
                        self.fits_group(n, col.field.ty)?;
                        if kept.iter().any(|c| c.field.name == n.text) {
                            return err(n.span, format!("`{}` is listed twice", n.text));
                        }
                        kept.push(col);
                    }
                    let mut schema: Schema = kept.iter().map(|c| c.field.clone()).collect();
                    let mut calls = Vec::new();
                    let by = keys.first().zip(keys.last()).map_or("summarize".into(), |(a, b)| {
                        format!("group {}", &self.src[a.span.start..b.span.end])
                    });
                    for (name, agg) in aggs {
                        self.used = Used::default();
                        if schema.iter().any(|f| f.name == name.text) {
                            return err(
                                name.span,
                                format!("there already is a column `{}`", name.text),
                            );
                        }
                        let (call, ty) = self.agg(agg, &mut kernel, &mut kept)?;
                        schema.push(Field {
                            name: name.text.clone(),
                            ty,
                            seen: None,
                            origin: None,
                            made: self.tell(&format!("{by}: "), name.span.to(agg.span)),
                        });
                        calls.push(call);
                    }
                    *self.cols() = kept;
                    kernel.changed = true;
                    self.flush(&mut kernel, &mut out);
                    let schema = Arc::new(schema);
                    self.restart(&mut kernel, &schema);
                    out.push(PlanStep::Group { keys: keys.len(), aggs: calls, schema });
                }
                StepKind::Window(keys, calls) => {
                    let mut at = Vec::new();
                    for n in keys {
                        let i = self.col(n)?;
                        let ty = self.cols()[i].field.ty;
                        self.fits_group(n, ty)?;
                        if at.contains(&i) {
                            return err(n.span, format!("`{}` is listed twice", n.text));
                        }
                        at.push(i);
                    }
                    let mut kept = self.cols().clone();
                    let visible = kept.len();
                    let mut schema: Schema = kept.iter().map(|c| c.field.clone()).collect();
                    let mut made = Vec::new();
                    let by = keys.first().zip(keys.last()).map_or("window".into(), |(a, b)| {
                        format!("window {}", &self.src[a.span.start..b.span.end])
                    });
                    for (name, agg) in calls {
                        self.used = Used::default();
                        if schema.iter().any(|f| f.name == name.text) {
                            return err_help(
                                name.span,
                                format!("there already is a column `{}`", name.text),
                                "give the new column another name; `drop` can remove the old one later",
                            );
                        }
                        let (call, ty) = self.window(agg, &mut kernel, &mut kept)?;
                        schema.push(Field {
                            name: name.text.clone(),
                            ty,
                            seen: None,
                            origin: None,
                            made: self.tell(&format!("{by}: "), name.span.to(agg.span)),
                        });
                        made.push(call);
                    }
                    kernel.changed |= kept.len() > visible;
                    *self.cols() = kept;
                    self.flush(&mut kernel, &mut out);
                    let schema = Arc::new(schema);
                    self.restart(&mut kernel, &schema);
                    out.push(PlanStep::Window { keys: at, calls: made, schema });
                }
                StepKind::Pivot(rows, by, values, agg) => {
                    let mut kept: Vec<Col> = Vec::new();
                    for n in rows.iter().chain([by]) {
                        let i = self.col(n)?;
                        let col = self.cols()[i].clone();
                        self.fits_group(n, col.field.ty)?;
                        if kept.iter().any(|c| c.field.name == n.text) {
                            return err(n.span, format!("`{}` is listed twice", n.text));
                        }
                        kept.push(col);
                    }
                    let values = self.pivot_values(by, &kept.last().unwrap().field, values)?;
                    let mut schema: Schema =
                        kept[..rows.len()].iter().map(|c| c.field.clone()).collect();
                    let (call, ty) = self.agg(agg, &mut kernel, &mut kept)?;
                    // A count of nothing is 0; other aggregates have no result then.
                    let ty = if call.input.is_some() { ty.maybe() } else { ty };
                    let base = kept[rows.len()].field.ty.base;
                    let made = self.tell("", step.span);
                    for v in &values {
                        let name = table::value_text(base, *v);
                        if schema.iter().any(|f| f.name == name) {
                            return err(
                                by.span,
                                format!("this would give two columns called `{name}`"),
                            );
                        }
                        schema.push(Field { name, ty, seen: None, origin: None, made });
                    }
                    *self.cols() = kept;
                    kernel.changed = true;
                    self.flush(&mut kernel, &mut out);
                    let schema = Arc::new(schema);
                    self.restart(&mut kernel, &schema);
                    out.push(PlanStep::Pivot { keys: rows.len(), values, agg: call, schema });
                }
                StepKind::Unpivot(names, name, value_name) => {
                    let mut moved: Vec<Col> = Vec::new();
                    let mut ty: Option<Ty> = None;
                    for n in names {
                        let i = self.col(n)?;
                        let col = self.cols()[i].clone();
                        if moved.iter().any(|c| c.field.name == n.text) {
                            return err(n.span, format!("`{}` is listed twice", n.text));
                        }
                        let this = col.field.ty;
                        ty = Some(match ty {
                            None => this,
                            Some(ty) if ty.unit != this.unit => {
                                return err_help(
                                    n.span,
                                    format!(
                                        "`{}` is {this}, but `{}` is {ty}",
                                        n.text, names[0].text
                                    ),
                                    "the columns become one, so they need the same unit; convert one with `derive` first",
                                );
                            }
                            Some(ty) if ty.base == this.base => {
                                Ty { maybe: ty.maybe || this.maybe, ..ty }
                            }
                            Some(ty)
                                if [ty, this]
                                    .iter()
                                    .all(|t| matches!(t.base, Base::Int | Base::Float)) =>
                            {
                                Ty { base: Base::Float, maybe: ty.maybe || this.maybe, ..ty }
                            }
                            Some(ty) => {
                                return err_help(
                                    n.span,
                                    format!(
                                        "`{}` is {this}, but `{}` is {ty}",
                                        n.text, names[0].text
                                    ),
                                    "the columns become one, so they need the same type; change one with `derive` first",
                                );
                            }
                        });
                        moved.push(col);
                    }
                    let ty = ty.unwrap();
                    for (col, n) in moved.iter_mut().zip(names) {
                        let have = col.field.ty;
                        if have.base != ty.base {
                            self.rows.as_mut().unwrap().read(col.source);
                            let e = value(have, TKind::Column(col.source), line);
                            let want = Ty { maybe: have.maybe, ..ty };
                            let e = self.coerce(e, want, n.span, "this column")?;
                            col.source = kernel.derive(e);
                            col.field.ty = want;
                        }
                    }
                    let mut kept = self.cols().clone();
                    kept.retain(|c| !names.iter().any(|n| n.text == c.field.name));
                    let keep = kept.len();
                    let mut schema: Schema = kept.iter().map(|c| c.field.clone()).collect();
                    for (name, ty) in [(name, STR), (value_name, ty)] {
                        if schema.iter().any(|f| f.name == name.text) {
                            return err(
                                name.span,
                                format!("there already is a column `{}`", name.text),
                            );
                        }
                        schema.push(Field {
                            name: name.text.clone(),
                            ty,
                            seen: None,
                            origin: None,
                            made: self.tell("", step.span),
                        });
                    }
                    kept.extend(moved);
                    *self.cols() = kept;
                    kernel.changed = true;
                    self.flush(&mut kernel, &mut out);
                    let schema = Arc::new(schema);
                    self.restart(&mut kernel, &schema);
                    let names = names.iter().map(|n| text::intern(&n.text)).collect();
                    out.push(PlanStep::Unpivot { keep, names, schema });
                }
                StepKind::Complete(name, every, names, ends) => {
                    let column = self.col(name)?;
                    let ty = self.cols()[column].field.ty;
                    if !matches!(ty.base, Base::Date | Base::Time) {
                        return err(
                            name.span,
                            format!(
                                "`complete` needs a date or a datetime, but `{}` is {ty}",
                                name.text
                            ),
                        );
                    }
                    if ty.base == Base::Date && matches!(every, Every::Micros(_)) {
                        return err(
                            name.span,
                            format!("`{}` is a date, so it has no {}s", name.text, every.name()),
                        );
                    }
                    if ty.maybe {
                        return err_help(
                            name.span,
                            format!("`{}` may be missing here", name.text),
                            format!("remove those rows first with `|> drop missing {}`", name.text),
                        );
                    }
                    let mut by = Vec::new();
                    for n in names {
                        let c = self.col(n)?;
                        if c == column || by.contains(&c) {
                            return err(n.span, format!("`{}` is listed twice", n.text));
                        }
                        by.push(c);
                    }
                    let ends = match ends {
                        None => None,
                        Some((from, to)) => {
                            let mut end = |e: &Expr| -> Result<usize> {
                                let t = self.outside(e)?;
                                let t =
                                    self.coerce(t, Ty::new(ty.base, false), e.span, "this end")?;
                                Ok(self.rows.as_mut().unwrap().capture(t))
                            };
                            Some((end(from)?, end(to)?))
                        }
                    };
                    self.flush(&mut kernel, &mut out);
                    let made = self.tell("", step.span);
                    let mut schema: Schema = self.cols().iter().map(|c| c.field.clone()).collect();
                    for (i, field) in schema.iter_mut().enumerate() {
                        field.seen = None;
                        if i == column {
                            (field.origin, field.made) = (None, made);
                        }
                        // A new row only has the day and its group.
                        field.ty.maybe |= i != column && !by.contains(&i);
                    }
                    let schema = Arc::new(schema);
                    self.restart(&mut kernel, &schema);
                    out.push(PlanStep::Complete { column, every: *every, by, ends, schema });
                }
                StepKind::Compute(agg) => {
                    if i + 1 < steps.len() {
                        return err(
                            steps[i + 1].span,
                            "`compute` gives a single value, so it must come last",
                        );
                    }
                    let mut kept = Vec::new();
                    let (call, ty) = self.agg(agg, &mut kernel, &mut kept)?;
                    *self.cols() = kept;
                    kernel.changed = true;
                    self.flush(&mut kernel, &mut out);
                    out.push(PlanStep::Compute(call));
                    return Ok((out, Type::Value(ty)));
                }
                StepKind::Expect(rules, save) => {
                    self.expect(rules, save, line, &mut kernel, &mut out)?
                }
                StepKind::Join(kind, name, keys, how) => {
                    let (schema, slot) = self.table(name)?;
                    let (on_left, on_right) = self.keys(keys, name, &schema, Some(*how))?;
                    if let (false, Some(id)) =
                        (how.promise != Promise::default() || how.latest, self.as_loaded.get(&slot))
                    {
                        let cols = &self.rows.as_ref().unwrap().cols;
                        self.joins.push(JoinLook {
                            left: on_left.iter().map(|l| cols[*l].field.origin).collect(),
                            right: on_right.iter().map(|r| (*id, *r)).collect(),
                            table: name.text.clone(),
                            span: step.span,
                        });
                    }
                    self.flush(&mut kernel, &mut out);
                    let mut fields: Schema = self.cols().iter().map(|c| c.field.clone()).collect();
                    let mut take = Vec::new();
                    for (i, f) in schema.iter().enumerate().filter(|(i, _)| !on_right.contains(i)) {
                        if fields.iter().any(|g| g.name == f.name) {
                            return err_help(
                                step.span,
                                format!("both tables have a column `{}`", f.name),
                                format!("rename one first, such as `|> rename {0}2 = {0}`", f.name),
                            );
                        }
                        let ty = if *kind == JoinKind::Left { f.ty.maybe() } else { f.ty };
                        fields.push(Field {
                            name: f.name.clone(),
                            ty,
                            seen: None,
                            origin: f.origin,
                            made: f.made,
                        });
                        take.push(Some(i));
                    }
                    let fields = Arc::new(fields);
                    let table = TExpr { ty: Type::Table(schema), kind: TKind::Local(slot), line };
                    let capture = self.rows.as_mut().unwrap().capture(table);
                    self.restart(&mut kernel, &fields);
                    out.push(PlanStep::Join {
                        kind: *kind,
                        capture,
                        left: on_left,
                        right: on_right,
                        take,
                        schema: fields,
                        label: self.src[step.span.start..step.span.end].to_string(),
                        promise: how.promise,
                        line,
                        latest: how.latest,
                    });
                }
                StepKind::Stat(stat, names) => {
                    let all: Vec<Name> = match names.is_empty() {
                        false => names.clone(),
                        true => {
                            let of = |c: &Col| Name { text: c.field.name.clone(), span: step.span };
                            self.cols().iter().map(of).collect()
                        }
                    };
                    let names = &all;
                    for n in names {
                        self.col(n)?;
                    }
                    let mut kept: Vec<Col> = Vec::new();
                    for (i, n) in names.iter().enumerate() {
                        let at = self.col(n)?;
                        let col = self.cols()[at].clone();
                        if kept.iter().any(|c| c.field.name == n.text) {
                            return err(n.span, format!("`{}` is listed twice", n.text));
                        }
                        if *stat != Stat::Describe {
                            self.fits_stat(*stat, *stat == Stat::Compare && i == 1, n, &col.field)?;
                        }
                        kept.push(col);
                    }
                    let inputs: Schema = kept.iter().map(|c| c.field.clone()).collect();
                    let mut schema = stat.schema(&inputs);
                    let made = self.tell("", step.span);
                    schema.iter_mut().for_each(|f| f.made = made);
                    let schema = Arc::new(schema);
                    for (i, f) in schema.iter().enumerate() {
                        if schema[..i].iter().any(|g| g.name == f.name) {
                            return err_help(
                                step.span,
                                format!("the result has a column `{}` of its own", f.name),
                                format!(
                                    "rename yours first, such as `|> rename {0}2 = {0}`",
                                    f.name
                                ),
                            );
                        }
                    }
                    *self.cols() = kept;
                    kernel.changed = true;
                    self.flush(&mut kernel, &mut out);
                    self.restart(&mut kernel, &schema);
                    out.push(PlanStep::Stat(*stat, schema));
                }
                StepKind::Chart(chart, names, file) => {
                    for n in names {
                        self.col(n)?;
                    }
                    if let Some(next) = steps.get(i + 1) {
                        return err(next.span, "a chart gives no table, so it must come last");
                    }
                    let mut kept: Vec<Col> = Vec::new();
                    for (i, n) in names.iter().enumerate() {
                        let at = self.col(n)?;
                        self.fits_chart(*chart, i == 0, n)?;
                        kept.push(self.cols()[at].clone());
                    }
                    let file = match file {
                        Some(f) if !f.to_lowercase().ends_with(".svg") => {
                            return err_help(
                                step.span,
                                "charts are saved as SVG images",
                                "end the file name in `.svg`",
                            );
                        }
                        Some(f) => Some(self.dir.join(f).to_string_lossy().into_owned()),
                        None => None,
                    };
                    *self.cols() = kept;
                    kernel.changed = true;
                    self.flush(&mut kernel, &mut out);
                    out.push(PlanStep::Chart(*chart, file));
                    self.tell_of_rows(step);
                    return Ok((out, Type::Unit));
                }
                StepKind::Show => {
                    self.flush(&mut kernel, &mut out);
                    out.push(PlanStep::Show);
                }
                StepKind::Save(file) => {
                    if files::is_address(file) {
                        return err_help(
                            step.span,
                            "a table can only be saved to a file",
                            "give the name of a file, such as `save \"out.csv\"`",
                        );
                    }
                    if Format::of(Path::new(file)) == Format::Database {
                        return err_help(
                            step.span,
                            "databases can be read, but not written",
                            "save the table as a file that the database can take in, such as \
                             `save \"out.csv\"`",
                        );
                    }
                    self.flush(&mut kernel, &mut out);
                    out.push(PlanStep::Save(self.dir.join(file).to_string_lossy().into_owned()));
                }
            }
            self.tell_of_rows(step);
        }
        self.flush(&mut kernel, &mut out);
        let schema = self.cols().iter().map(|c| c.field.clone()).collect();
        Ok((out, Type::Table(Arc::new(schema))))
    }

    /// Statistics and charts need present values and discrete group keys.
    fn require_present(&self, name: &Name, ty: Ty, is_group: bool) -> Result<()> {
        let n = &name.text;
        if ty.maybe {
            return err_help(
                name.span,
                format!("`{n}` may be missing here"),
                format!("remove those rows first with `|> drop missing {n}`"),
            );
        }
        if is_group && ty.base == Base::Float {
            return err_help(
                name.span,
                format!("`{n}` is a float, so it does not say which group a row is in"),
                format!("make groups first, such as `|> derive large = {n} > 10`"),
            );
        }
        Ok(())
    }

    /// Statistics take numbers that are there, and `compare` also a group.
    fn fits_stat(&self, stat: Stat, is_group: bool, name: &Name, field: &Field) -> Result<()> {
        let (n, ty, step) = (&name.text, field.ty, stat.name());
        self.require_present(name, ty, is_group)?;
        if !is_group && matches!(ty.base, Base::Str | Base::Date | Base::Time) {
            return err_help(
                name.span,
                format!("`{step}` needs a number, but `{n}` is {ty}"),
                match ty.base {
                    Base::Str => {
                        format!("turn it into yes or no, such as `|> derive is_a = {n} == \"a\"`")
                    }
                    _ => format!("turn it into days, such as `|> derive days = {n} - @2026-01-01`"),
                },
            );
        }
        Ok(())
    }

    /// Bars can have any name, boxes take a group, and a plot can run over dates.
    fn fits_chart(&mut self, chart: Chart, is_first: bool, name: &Name) -> Result<()> {
        let at = self.col(name)?;
        let ty = self.cols()[at].field.ty;
        if chart == Chart::Bars && !is_first {
            return Ok(());
        }
        if chart == Chart::Boxes && !is_first {
            return self.require_present(name, ty, true);
        }
        let n = &name.text;
        if matches!(ty.base, Base::Str | Base::Bool)
            || is_first && matches!(ty.base, Base::Date | Base::Time)
        {
            return err_help(
                name.span,
                format!("`{}` needs a number, but `{n}` is {ty}", chart.name()),
                format!(
                    "count its values first, such as `|> group {n} {{ rows = count() }} |> bars rows by {n}`"
                ),
            );
        }
        self.require_present(name, ty, false)
    }

    /// Checks an expression of a step that does not look at rows.
    fn outside(&mut self, e: &Expr) -> Result<TExpr> {
        let rows = self.rows.take();
        let out = self.expr(e, true);
        self.rows = rows;
        out
    }

    fn agg(
        &mut self,
        agg: &Agg,
        kernel: &mut Building,
        kept: &mut Vec<Col>,
    ) -> Result<(AggCall, Ty)> {
        let name = &agg.func.text;
        self.offer(name, |c| c.aggregate_offers());
        let has_share = name == aggregates::WITH_SHARE;
        if let Some(rows) =
            agg.rows.as_ref().filter(|_| !has_share && hints::aggregate(name).is_none())
        {
            let message = format!("`{name}` takes one column here");
            return match functions::all().any(|f| f.name == name) {
                true => err_help(
                    rows.span,
                    message,
                    format!(
                        "to look at two columns, calculate it one step earlier: `|> derive x = {name}(a, b)`"
                    ),
                ),
                false => err(rows.span, message),
            };
        }
        let Some(a) = aggregates::all().find(|a| a.name == name) else {
            if let Some(w) = window::find(name) {
                return err_help(
                    agg.func.span,
                    format!("`{name}` gives a value for every row, not one for many"),
                    format!("use it in `window`, such as `|> window {{ x = {} }}`", w.form),
                );
            }
            let near = closest(name, aggregates::all().map(|a| a.name));
            let help = match (hints::aggregate(name), near) {
                (Some(hint), _) => hint.to_string(),
                (None, Some(s)) => format!("did you mean `{s}`?"),
                (None, None) => {
                    let names: Vec<&str> = aggregates::all().map(|a| a.name).collect();
                    format!("the aggregates are {}", names.join(", "))
                }
            };
            return err_help(agg.func.span, format!("there is no aggregate `{name}`"), help);
        };
        let Some(arg) = &agg.arg else {
            if a.name != "count" {
                return err_help(
                    agg.span,
                    format!("`{name}` needs a column"),
                    format!("write `{name}(column)`"),
                );
            }
            let k = &a.kinds[0];
            let rows = self.rows.as_ref().unwrap().cols.iter().map(|c| c.field.made);
            self.used.rows.extend(rows);
            return Ok((
                AggCall {
                    start: k.start,
                    share: 0.0,
                    input: None,
                    name: a.name,
                    gives: k.output.base,
                },
                k.output,
            ));
        };
        if a.name == "count" {
            return err_help(
                agg.span,
                "`count` counts rows, so it takes no column",
                "write `count()`; to leave rows out, add a `where` step first",
            );
        }
        let share = if has_share { self.share(agg)? } else { 0.0 };
        let e = self.row_expr(agg.span, |c| c.expr(arg, true))?;
        let Type::Value(ty) = e.ty else { return err(arg.span, "this does not give a value") };
        if ty.maybe {
            return self.may_be_missing(&e, arg.span);
        }
        let Some(unit) = units::of_aggregate(name, ty.unit).or(match ty.unit {
            Unit::NONE => Some(Unit::NONE),
            _ => None,
        }) else {
            return err(
                arg.span,
                format!("`{name}` takes plain numbers, but this is in {}", ty.unit),
            );
        };
        let e = bare(e).0;
        let find = |base: Base| a.kinds.iter().find(|k: &&Kind| k.input.base == base);
        let kind = find(ty.base).or_else(|| find(Base::Float).filter(|_| ty.base == Base::Int));
        let Some(kind) = kind else {
            return err(arg.span, format!("`{name}` does not work on {ty}"));
        };
        let e = self.coerce(e, kind.input, arg.span, "this")?;
        let input = input_of(e, kind.input, kernel, kept);
        let output = Ty { unit, ..kind.output };
        Ok((
            AggCall {
                start: kind.start,
                share,
                input: Some(input),
                name: a.name,
                gives: output.base,
            },
            output,
        ))
    }

    /// The second argument of `quantile`.
    fn share(&mut self, agg: &Agg) -> Result<f64> {
        let help = "write a number from 0 to 1, such as `quantile(price, 0.9)` for the value that 90% are below";
        let Some(e) = &agg.rows else {
            return err_help(agg.span, "`quantile` needs a column and a share", help);
        };
        let given = self.outside(e)?;
        let share = match (given.kind, given.ty) {
            (TKind::Const(n), Type::Value(ty)) if ty.base == Base::Float => {
                f64::from_bits(n as u64)
            }
            (TKind::Const(n), Type::Value(ty)) if ty.base == Base::Int => n as f64,
            _ => return err_help(e.span, "the share has to be written out as a number", help),
        };
        match (0.0..=1.0).contains(&share) {
            true => Ok(share),
            false => err_help(e.span, "the share is not between 0 and 1", help),
        }
    }

    /// A call in `window`.
    fn window(
        &mut self,
        call: &Agg,
        kernel: &mut Building,
        kept: &mut Vec<Col>,
    ) -> Result<(WindowCall, Ty)> {
        use window::Kind::*;
        let name = &call.func.text;
        self.offer(name, |c| {
            let own = window::WINDOWS.iter();
            let own = own.map(|w| Offer::new("function", w.name, w.form, w.about));
            own.chain(c.aggregate_offers()).collect()
        });
        let Some(w) = window::find(name) else {
            if !aggregates::all().any(|a| a.name == name) {
                let names = window::WINDOWS.iter().map(|w| w.name);
                let near = closest(name, names.chain(aggregates::all().map(|a| a.name)));
                let help = match (hints::window(name), hints::aggregate(name), near) {
                    (Some(hint), ..) | (None, Some(hint), _) => hint.to_string(),
                    (.., Some(s)) => format!("did you mean `{s}`?"),
                    _ => "`quartile functions` lists what `window` can use".into(),
                };
                return err_help(
                    call.func.span,
                    format!("there is no window function `{name}`"),
                    help,
                );
            }
            let (agg, ty) = self.agg(call, kernel, kept)?;
            return Ok((WindowCall::Aggregate(agg), ty));
        };
        let usage = || format!("it is used as `{}`", w.form);
        let many = matches!(w.kind, Previous | Next | Change | Moving(_));
        let rows = match &call.rows {
            Some(rows) if !many => {
                return err_help(rows.span, format!("`{name}` takes no number of rows"), usage());
            }
            None if matches!(w.kind, Moving(_)) => {
                let message = format!("`{name}` needs a column and a number of rows");
                return err_help(call.span, message, usage());
            }
            Some(rows) => {
                let e = self.outside(rows)?;
                let e = self.coerce(e, INT, rows.span, "the number of rows")?;
                if matches!(e.kind, TKind::Const(n) if n < 1) {
                    return err(rows.span, "the number of rows must be 1 or more");
                }
                Some(self.rows.as_mut().unwrap().capture(e))
            }
            None => None,
        };
        let Some(arg) = &call.arg else {
            if w.kind != RowNumber {
                return err_help(call.span, format!("`{name}` needs a column"), usage());
            }
            return Ok((WindowCall::Window { window: w, input: None, rows }, INT));
        };
        if w.kind == RowNumber {
            return err_help(arg.span, "`row_number` takes no column", usage());
        }
        let e = self.row_expr(call.span, |c| c.expr(arg, true))?;
        let Type::Value(ty) = e.ty else { return err(arg.span, "this does not give a value") };
        if ty.maybe && !matches!(w.kind, Previous | Next) {
            return self.may_be_missing(&e, arg.span);
        }
        let number = matches!(ty.base, Base::Int | Base::Float);
        let fits = match w.kind {
            Previous | Next | Rank | RowNumber => true,
            Running(Fold::Sum | Fold::Mean) | Moving(Fold::Sum | Fold::Mean) => number,
            Change if ty.base == Base::Time => {
                return err_help(
                    arg.span,
                    "`change` does not work on datetime",
                    "subtract the time before, such as `hours_between(before, started)` after `before = previous(started)`",
                );
            }
            Change | Running(_) | Moving(_) => number || matches!(ty.base, Base::Date | Base::Time),
        };
        if !fits {
            return err(arg.span, format!("`{name}` does not work on {ty}"));
        }
        let takes = match w.kind {
            Running(Fold::Mean) | Moving(Fold::Mean) => Ty { unit: ty.unit, ..FLOAT },
            _ => ty,
        };
        let gives = match w.kind {
            RowNumber | Rank => INT,
            Previous | Next => ty.maybe(),
            Change if ty.base == Base::Date => INT.maybe(),
            Change => ty.maybe(),
            Running(_) => takes,
            Moving(_) => takes.maybe(),
        };
        let e = self.coerce(e, takes, arg.span, "this")?;
        let input = Some(input_of(e, takes, kernel, kept));
        Ok((WindowCall::Window { window: w, input, rows }, gives))
    }

    /// The values that become columns in `pivot`.
    fn pivot_values(
        &mut self,
        by: &Name,
        field: &Field,
        listed: &Option<Vec<Expr>>,
    ) -> Result<Vec<i64>> {
        const LIMIT: usize = 1000;
        let n = &by.text;
        if let Some(listed) = listed {
            let mut values = Vec::new();
            for e in listed {
                let t = self.outside(e)?;
                let t = self.coerce(t, field.ty.sure(), e.span, "this value")?;
                let TKind::Const(v) = t.kind else {
                    return err(e.span, "the list can only contain plain values");
                };
                if values.contains(&v) {
                    return err(e.span, "this value is listed twice");
                }
                values.push(v);
            }
            if values.is_empty() {
                return err(by.span, "the list of values is empty");
            }
            return Ok(values);
        }
        if field.ty.maybe {
            return err_help(
                by.span,
                format!("`{n}` may be missing here"),
                format!("remove those rows first with `|> drop missing {n}`"),
            );
        }
        if field.ty.base == Base::Bool {
            return Ok(vec![0, 1]);
        }
        let Some((id, column)) = field.origin else {
            return err_help(
                by.span,
                format!("the values of `{n}` are not known before the script runs"),
                format!(
                    "list the ones you want, such as `by {n} in [{}]`",
                    match field.ty.base {
                        Base::Str => "\"a\", \"b\"",
                        Base::Date => "@2026-01-01, @2026-02-01",
                        Base::Time => "@2026-01-01 08:00, @2026-01-01 20:00",
                        _ => "1, 2",
                    }
                ),
            );
        };
        if let Some(values) = self.values.get(&(id, column)) {
            return Ok(values.clone());
        }
        if self.described.is_some() && self.loads.iter().any(|l| l.table == id) {
            return err_help(
                by.span,
                format!("the schema file does not say which values `{n}` has"),
                format!(
                    "list them there, such as `{n}: {} in [...]`, or here with `by {n} in [...]`",
                    field.ty
                ),
            );
        }
        match large::values(&self.tables[id], column, LIMIT) {
            Some(values) => {
                self.values.insert((id, column), values.clone());
                Ok(values)
            }
            None => err_help(
                by.span,
                format!("`{n}` has more than {LIMIT} different values, and each would be a column"),
                format!("list the ones you want with `by {n} in [...]`"),
            ),
        }
    }

    fn expect(
        &mut self,
        rules: &[ast::Rule],
        save: &Option<String>,
        line: usize,
        kernel: &mut Building,
        out: &mut Vec<PlanStep>,
    ) -> Result<()> {
        let is_sure = |rule: &ast::Rule| match &rule.kind {
            ast::RuleKind::True(Expr { kind: ExprKind::IsMissing(e, true), .. }) => {
                matches!(e.kind, ExprKind::Name(_))
            }
            _ => false,
        };
        // After `x is not missing`, other rules can calculate with `x`, so they come in a step of
        // their own.
        let mut rest = rules;
        while !rest.is_empty() {
            let sure = rest.iter().position(is_sure).unwrap_or(rest.len());
            let others = rest[sure..].iter().position(|r| !is_sure(r));
            let (now, later) = rest.split_at(others.map_or(rest.len(), |n| sure + n));
            rest = later;
            let mut kept = self.cols().clone();
            let mut schema: Schema = kept.iter().map(|c| c.field.clone()).collect();
            let mut made = Vec::new();
            for rule in now {
                let kind = match &rule.kind {
                    ast::RuleKind::Unique(names) => {
                        let mut columns = Vec::new();
                        for n in names {
                            let i = self.col(n)?;
                            self.fits_group(n, self.rows.as_ref().unwrap().cols[i].field.ty)?;
                            columns.push(i);
                        }
                        RuleKind::Unique(columns)
                    }
                    ast::RuleKind::In(names, table) => {
                        let (other, slot) = self.table(table)?;
                        let (on_left, on_right) = self.keys(names, table, &other, None)?;
                        let other =
                            TExpr { ty: Type::Table(other), kind: TKind::Local(slot), line };
                        let capture = self.rows.as_mut().unwrap().capture(other);
                        RuleKind::In(on_left, capture, on_right)
                    }
                    ast::RuleKind::True(e) => {
                        let cond = self.row_expr(e.span, |c| c.want(e, BOOL, "a rule"))?;
                        let text = &self.src[e.span.start..e.span.end];
                        let mut shown = Vec::new();
                        for (token, _) in lex(text).unwrap_or_default() {
                            let (Tok::Ident(name) | Tok::Quoted(name)) = token else { continue };
                            let i = schema.iter().position(|f| f.name == name);
                            shown.extend(i.filter(|i| !shown.contains(i)));
                        }
                        if is_sure(rule)
                            && let [i] = shown[..]
                        {
                            schema[i].ty.maybe = false;
                            schema[i].seen = None;
                        }
                        RuleKind::True(input_of(cond, BOOL, kernel, &mut kept), shown)
                    }
                };
                let span = rule.span;
                made.push(Rule { text: self.src[span.start..span.end].to_string(), kind });
            }
            kernel.changed |= kept.len() > schema.len();
            *self.cols() = kept;
            self.flush(kernel, out);
            let schema = Arc::new(schema);
            self.restart(kernel, &schema);
            let numbered = out.iter().all(|step| match step {
                PlanStep::Kernel(k) => k.filters.is_empty(),
                PlanStep::Expect { .. } | PlanStep::Window { .. } => true,
                _ => false,
            });
            out.push(PlanStep::Expect { rules: made, schema, numbered, line, save: save.clone() });
        }
        Ok(())
    }

    /// The table with this name, and where it is.
    fn table(&mut self, name: &Name) -> Result<(Arc<Schema>, usize)> {
        self.offer(&name.text, |c| {
            let mut all = c.variable_offers(true);
            all.retain(|o| o.kind == "table");
            all
        });
        match self.lookup(&name.text) {
            Some(Var { ty: Type::Table(schema), slot, .. }) => Ok((schema, slot)),
            _ => err_help(
                name.span,
                format!("there is no table `{}`", name.text),
                "load it first, such as `let cities = load \"cities.csv\"`",
            ),
        }
    }

    /// The columns with these names here and in another table, for values that have to be equal, or
    /// `latest` for the last one. Without `how`, this is for a rule and not for a join.
    fn keys(
        &mut self,
        names: &[Name],
        table: &Name,
        schema: &Arc<Schema>,
        how: Option<Matching>,
    ) -> Result<(Vec<usize>, Vec<usize>)> {
        let here = if how.is_some() { "on the left" } else { "here" };
        let right_cols = inputs(schema);
        let (mut on_left, mut on_right) = (Vec::new(), Vec::new());
        for n in names {
            self.offer(&n.text, |c| {
                let mut both = c.column_offers();
                both.retain(|o| schema.iter().any(|f| f.name == o.name));
                both
            });
            if n.text == MARKER {
                return err(n.span, "a column name is missing here");
            }
            let l = self.col(n)?;
            let Some(r) = schema.iter().position(|f| f.name == n.text) else {
                let near = closest(&n.text, schema.iter().map(|f| f.name.as_str()));
                return err_help(
                    n.span,
                    format!("`{}` has no column `{}`", table.text, n.text),
                    no_column_help(&n.text, &right_cols, near),
                );
            };
            let (lt, rt) = (self.cols()[l].field.ty, schema[r].ty);
            if lt.base != rt.base {
                return err(
                    n.span,
                    format!("`{}` is {lt} {here} and {rt} in `{}`", n.text, table.text),
                );
            }
            if lt.unit != rt.unit {
                return err_help(
                    n.span,
                    format!("`{}` is {lt} {here} and {rt} in `{}`", n.text, table.text),
                    "the keys have to be in the same unit",
                );
            }
            let latest = how.is_some_and(|h| h.latest) && on_left.len() + 1 == names.len();
            if latest && matches!(lt.base, Base::Str | Base::Bool) {
                return err_help(
                    n.span,
                    format!(
                        "`latest` needs a date, a datetime or a number, but `{}` is {lt}",
                        n.text
                    ),
                    match lt.base {
                        Base::Str => format!(
                            "turn it into a date first: `|> derive {0} = to_date({0})`",
                            n.text
                        ),
                        _ => "the last key is the one that says when".to_string(),
                    },
                );
            }
            if lt.base == Base::Float && !latest {
                return err(
                    n.span,
                    match how {
                        Some(_) => {
                            "tables cannot be joined on a float, because floats are not exact"
                        }
                        None => {
                            "a float cannot be looked up in another table, because floats are not exact"
                        }
                    },
                );
            }
            if how.is_none() && lt.maybe {
                return err_help(
                    n.span,
                    format!("`{}` may be missing", n.text),
                    format!("add the rule `{} is not missing` before this one", n.text),
                );
            }
            if how.is_some() && (lt.maybe || rt.maybe) {
                let side = if lt.maybe { "on the left" } else { "in the table being joined" };
                return err_help(
                    n.span,
                    format!("`{}` may be missing {side}", n.text),
                    format!("remove those rows first with `|> drop missing {}`", n.text),
                );
            }
            on_left.push(l);
            on_right.push(r);
        }
        Ok((on_left, on_right))
    }

    /// Floats cannot be used to tell which rows belong together.
    fn fits_group(&self, name: &Name, ty: Ty) -> Result<()> {
        if ty.base != Base::Float {
            return Ok(());
        }
        let n = &name.text;
        err_help(
            name.span,
            format!("`{n}` is a float, so equal-looking values may not group together"),
            format!("turn it into whole numbers first, such as `derive g = round({n})`"),
        )
    }

    /// Ends the kernel being built, so that the current columns become a table.
    fn flush(&mut self, kernel: &mut Building, out: &mut Vec<PlanStep>) {
        let schema: Arc<Schema> = Arc::new(self.cols().iter().map(|c| c.field.clone()).collect());
        if kernel.changed {
            let rows = self.rows.as_mut().unwrap();
            let for_stages = rows.reads.len();
            for i in 0..rows.cols.len() {
                rows.read(rows.cols[i].source);
            }
            let reads = std::mem::take(&mut rows.reads);
            out.push(PlanStep::Kernel(Kernel {
                reads,
                for_stages,
                inputs: kernel.inputs,
                stages: std::mem::take(&mut kernel.stages),
                outputs: self.cols().iter().map(|c| c.source).collect(),
                schema: schema.clone(),
                filters: std::mem::take(&mut kernel.filters),
            }));
        }
        self.restart(kernel, &schema);
    }

    fn restart(&mut self, kernel: &mut Building, schema: &Schema) {
        *self.cols() = inputs(schema);
        self.rows.as_mut().unwrap().reads.clear();
        *kernel = Building { inputs: schema.len(), ..Default::default() };
    }
}

/// The column that holds `e`, for a step that works on whole columns. A plain
/// column is used as it is, anything else is computed first.
fn input_of(e: TExpr, ty: Ty, kernel: &mut Building, kept: &mut Vec<Col>) -> usize {
    let source = match e.kind {
        TKind::Column(s) => s,
        _ => kernel.derive(e),
    };
    kept.iter().position(|c| c.source == source).unwrap_or_else(|| {
        let field = Field { name: String::new(), ty, seen: None, origin: None, made: 0 };
        kept.push(Col { field, source });
        kept.len() - 1
    })
}

impl Rows {
    fn read(&mut self, source: Source) {
        if let Source::Input(i) = source
            && !self.reads.contains(&i)
        {
            self.reads.push(i);
        }
    }

    fn capture(&mut self, e: TExpr) -> usize {
        let slot = |e: &TExpr| if let TKind::Local(s) = e.kind { Some(s) } else { None };
        let same = self.captures.iter().position(|c| slot(c).is_some() && slot(c) == slot(&e));
        same.unwrap_or_else(|| {
            self.captures.push(e);
            self.captures.len() - 1
        })
    }
}

#[derive(Default)]
struct Building {
    inputs: usize,
    stages: Vec<Stage>,
    filters: Vec<String>,
    derived: usize,
    changed: bool,
}

impl Building {
    fn filter(&mut self, cond: TExpr, label: String) {
        self.stages.push(Stage::Where(cond));
        self.filters.push(label);
        self.changed = true;
    }
    fn derive(&mut self, e: TExpr) -> Source {
        self.stages.push(Stage::Derive(self.derived, e));
        self.derived += 1;
        self.changed = true;
        Source::Derived(self.derived - 1)
    }
}

fn inputs(schema: &Schema) -> Vec<Col> {
    let col = |(i, f): (usize, &Field)| Col { field: f.clone(), source: Source::Input(i) };
    schema.iter().enumerate().map(col).collect()
}

fn no_column_help(name: &str, cols: &[Col], near: Option<&str>) -> String {
    // The parser gives such names to the aggregates in a calculation.
    let hidden = |c: &Col| {
        c.field.name.rsplit_once(": ").is_some_and(|(_, n)| n.bytes().all(|b| b.is_ascii_digit()))
    };
    if cols.iter().any(hidden) {
        return format!("a column goes inside an aggregate here, such as `max({name})`");
    }
    if let Some(s) = near {
        let plain = s.chars().all(|c| c.is_alphanumeric() || c == '_');
        return if plain {
            format!("did you mean `{s}`?")
        } else {
            format!("did you mean \"{s}\"? Write it in backquotes")
        };
    }
    // `first` for a column called `first name` is too far away to be a typo.
    if let Some(c) =
        cols.iter().find(|c| c.field.name.contains(' ') && c.field.name.starts_with(name))
    {
        return format!("a name with spaces goes in backquotes: `{}`", c.field.name);
    }
    let names: Vec<&str> = cols.iter().take(12).map(|c| c.field.name.as_str()).collect();
    let more =
        if cols.len() > 12 { format!(" and {} more", cols.len() - 12) } else { String::new() };
    format!("the columns are {}{more}", names.join(", "))
}

/// How to load a column whose values are all written in a way that is known.
fn say_form(name: &str, ty: Ty, fit: &[(Form, String, String)]) -> String {
    let way = |(form, text, value): &(Form, String, String)| {
        format!("with `{name}: {ty} {}`, {} is {value}", quote(&form.text), quote(text))
    };
    let ways: Vec<String> = fit.iter().map(way).collect();
    format!("say after `load` how they are written: {}", ways.join(", or "))
}
