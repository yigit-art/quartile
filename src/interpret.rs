//! Runs the typed program directly, without machine code. The web page uses
//! this, because a page cannot run machine code. It must always give the same
//! results as `codegen.rs`; the tests run every script both ways.
use crate::ast::Op;
use crate::date;
use crate::engine::{Engine, is_written};
use crate::host::stop;
use crate::ir::*;
use crate::runtime::{self, DIVIDED_BY_ZERO, NO_SUCH_DATE, OVERFLOW};
use crate::types::*;
use std::sync::Arc;

/// What happens after a statement.
enum Next {
    Go,
    Break,
    Continue,
    Return(i64),
    /// An assertion failed, so the test ends.
    End,
}

struct Interpreter<'a> {
    funcs: &'a [TFunc],
    engine: Option<&'a mut Engine>,
    slots: Vec<i64>,
    row: Option<Row<'a>>,
    depth: usize,
}

/// The row a kernel is working on.
struct Row<'a> {
    inputs: &'a [*const i64],
    index: usize,
    derived: Vec<i64>,
    captures: *const i64,
}

const DEEPEST: usize = 1000;

pub fn run(engine: &mut Engine, body: &TBlock) {
    let funcs = Arc::clone(&engine.funcs);
    let mut i =
        Interpreter { funcs: &funcs, engine: Some(engine), slots: Vec::new(), row: None, depth: 0 };
    i.block(body);
}

/// Does what a compiled kernel does, see `engine::KernelFn`.
pub fn kernel(
    k: &Kernel,
    funcs: &[TFunc],
    inputs: &[*const i64],
    range: std::ops::Range<usize>,
    outputs: &[*mut i64],
    captures: *const i64,
    passed: &mut [i64],
) -> i64 {
    let row = Row { inputs, index: 0, derived: Vec::new(), captures };
    let mut i = Interpreter { funcs, engine: None, slots: Vec::new(), row: Some(row), depth: 0 };
    let mut written = 0;
    'rows: for index in range {
        let row = i.row.as_mut().unwrap();
        row.index = index;
        row.derived.clear();
        let mut filter = 0;
        for stage in &k.stages {
            match stage {
                Stage::Where(e) => {
                    if i.value(e) == 0 {
                        continue 'rows;
                    }
                    passed[filter] += 1;
                    filter += 1;
                }
                // Derived columns are numbered in the order of their stages.
                Stage::Derive(_, e) => {
                    let v = i.value(e);
                    i.row.as_mut().unwrap().derived.push(v);
                }
            }
        }
        for (output, at) in k.outputs.iter().zip(outputs) {
            if is_written(k, *output) {
                // SAFETY: the engine gives each kernel its own part of the
                // output, with room for every row of `range`.
                unsafe { *at.add(written) = i.column(*output) };
            }
        }
        written += 1;
    }
    written as i64
}

fn float(raw: i64) -> f64 {
    f64::from_bits(raw as u64)
}

fn raw(v: f64) -> i64 {
    v.to_bits() as i64
}

fn base(e: &TExpr) -> Base {
    if let Type::Value(t) = e.ty { t.base } else { Base::Int }
}

fn fail(what: i64, line: usize) -> ! {
    runtime::fail(what, line as i64);
    unreachable!()
}

fn int_op(op: Op, x: i64, y: i64, line: usize) -> i64 {
    if y == 0 && matches!(op, Op::IntDiv | Op::Rem) {
        fail(DIVIDED_BY_ZERO, line);
    }
    let v = match op {
        Op::Add => x.checked_add(y),
        Op::Sub => x.checked_sub(y),
        Op::Mul => x.checked_mul(y),
        // These round towards zero; the language rounds down.
        Op::IntDiv => x.checked_div(y).map(|q| q - (x % y != 0 && (x < 0) != (y < 0)) as i64),
        _ => x.checked_rem(y).map(|r| if r != 0 && (r < 0) != (y < 0) { r + y } else { r }),
    };
    // The lowest number stands for a missing value.
    v.filter(|v| *v != MISSING).unwrap_or_else(|| fail(OVERFLOW, line))
}

fn float_op(op: Op, x: f64, y: f64, line: usize) -> f64 {
    if y == 0.0 && matches!(op, Op::Div | Op::Rem) {
        fail(DIVIDED_BY_ZERO, line);
    }
    match op {
        Op::Add => x + y,
        Op::Sub => x - y,
        Op::Mul => x * y,
        Op::Div => x / y,
        _ => runtime::remainder(x, y),
    }
}

fn compare<T: PartialOrd>(op: Op, x: T, y: T) -> bool {
    match op {
        Op::Eq => x == y,
        Op::Ne => x != y,
        Op::Lt => x < y,
        Op::Le => x <= y,
        Op::Gt => x > y,
        _ => x >= y,
    }
}

impl Interpreter<'_> {
    fn set(&mut self, slot: usize, v: i64) {
        if slot >= self.slots.len() {
            self.slots.resize(slot + 1, 0);
        }
        self.slots[slot] = v;
    }

    fn column(&self, source: Source) -> i64 {
        let row = self.row.as_ref().unwrap();
        match source {
            Source::Derived(i) => row.derived[i],
            // SAFETY: every input column has a value for each row.
            Source::Input(i) => unsafe { *row.inputs[i].add(row.index) },
        }
    }

    fn block(&mut self, b: &TBlock) -> (Next, i64) {
        for s in &b.stmts {
            match self.stmt(s) {
                Next::Go => {}
                other => return (other, 0),
            }
        }
        match &b.tail {
            Some(e) => match self.expr(e) {
                Ok(v) => (Next::Go, v),
                Err(next) => (next, 0),
            },
            None => (Next::Go, 0),
        }
    }

    fn stmt(&mut self, s: &TStmt) -> Next {
        match self.try_stmt(s) {
            Ok(next) | Err(next) => next,
        }
    }

    fn try_stmt(&mut self, s: &TStmt) -> Result<Next, Next> {
        match s {
            TStmt::Set(slot, e) => {
                let v = self.expr(e)?;
                self.set(*slot, v);
            }
            TStmt::Expr(e) => {
                self.expr(e)?;
            }
            TStmt::Keep(e) => {
                let v = self.expr(e)?;
                self.engine.as_mut().unwrap().kept.push(v);
            }
            TStmt::While(cond, body) => {
                while self.expr(cond)? != 0 {
                    match self.block(body).0 {
                        Next::Go | Next::Continue => {}
                        Next::Break => break,
                        other => return Ok(other),
                    }
                }
            }
            TStmt::For { var, from, to, body, .. } => {
                for i in self.expr(from)?..self.expr(to)? {
                    self.set(*var, i);
                    match self.block(body).0 {
                        Next::Go | Next::Continue => {}
                        Next::Break => break,
                        other => return Ok(other),
                    }
                }
            }
            TStmt::Break => return Ok(Next::Break),
            TStmt::Continue => return Ok(Next::Continue),
            TStmt::Return(e) => {
                let v = if let Some(e) = e { self.expr(e)? } else { 0 };
                return Ok(Next::Return(v));
            }
            TStmt::Assert(e, line) => {
                if self.expr(e)? == 0 {
                    self.engine.as_mut().unwrap().failed_assert = Some(*line);
                    return Ok(Next::End);
                }
            }
        }
        Ok(Next::Go)
    }

    /// The value of an expression in a place that nothing can jump out of.
    fn value(&mut self, e: &TExpr) -> i64 {
        self.expr(e).unwrap_or_else(|_| unreachable!("the checker refuses jumps here"))
    }

    /// `Err` is a jump out of the expression, such as `return` in a branch.
    fn expr(&mut self, e: &TExpr) -> Result<i64, Next> {
        Ok(match &e.kind {
            TKind::Const(v) => *v,
            TKind::Local(slot) => self.slots[*slot],
            TKind::Bind(slot, input, body) => {
                let v = self.expr(input)?;
                self.set(*slot, v);
                self.expr(body)?
            }
            // SAFETY: the engine passes a value for each capture.
            TKind::Capture(i) => unsafe { *self.row.as_ref().unwrap().captures.add(*i) },
            TKind::Column(source) => self.column(*source),
            TKind::Neg(a) => {
                let v = self.expr(a)?;
                if base(e) == Base::Float { raw(-float(v)) } else { int_op(Op::Sub, 0, v, e.line) }
            }
            TKind::Not(a) => self.expr(a)? ^ 1,
            TKind::ToFloat(a) => {
                let v = self.expr(a)?;
                let missing = matches!(a.ty, Type::Value(t) if t.maybe) && v == MISSING;
                raw(if missing { f64::NAN } else { v as f64 })
            }
            TKind::ToTime(a) => {
                let v = self.expr(a)?;
                if v == MISSING { v } else { v * date::DAY }
            }
            TKind::MoveDate(op, a, b) => {
                let v = int_op(*op, self.expr(a)?, self.expr(b)?, e.line);
                let fits = match base(e) {
                    Base::Time => date::is_time(v),
                    _ => (date::FIRST..=date::LAST).contains(&v),
                };
                if !fits {
                    fail(NO_SUCH_DATE, e.line);
                }
                v
            }
            TKind::Arith(op, a, b) => {
                let (x, y) = (self.expr(a)?, self.expr(b)?);
                match base(e) {
                    Base::Str => runtime::concat(x, y),
                    Base::Float => raw(float_op(*op, float(x), float(y), e.line)),
                    _ => int_op(*op, x, y, e.line),
                }
            }
            TKind::Compare(op, a, b) => {
                let (x, y) = (self.expr(a)?, self.expr(b)?);
                (match base(a) {
                    Base::Float => compare(*op, float(x), float(y)),
                    Base::Str if x != y => compare(*op, runtime::compare(x, y), 0),
                    _ => compare(*op, x, y),
                }) as i64
            }
            TKind::And(a, b) => {
                if self.expr(a)? != 0 {
                    self.expr(b)?
                } else {
                    0
                }
            }
            TKind::Or(a, b) => {
                if self.expr(a)? != 0 {
                    1
                } else {
                    self.expr(b)?
                }
            }
            TKind::Default(a, b) => {
                let v = self.expr(a)?;
                if base(a).is_missing(v) { self.expr(b)? } else { v }
            }
            TKind::IsMissing(a, not) => {
                let v = self.expr(a)?;
                let maybe = matches!(a.ty, Type::Value(t) if t.maybe || t.base == Base::Float);
                ((maybe && base(a).is_missing(v)) != *not) as i64
            }
            TKind::Call(id, args) => {
                let args = self.list(args)?;
                self.call(*id, &args)
            }
            TKind::Builtin(f, args) => f.code.call(&self.list(args)?),
            TKind::Print(args) => {
                let values = self.list(args)?;
                for (i, (a, v)) in args.iter().zip(&values).enumerate() {
                    runtime::print(base(a) as i64, *v, (i + 1 == args.len()) as i64);
                }
                if args.is_empty() {
                    runtime::print_line();
                }
                0
            }
            TKind::If(cond, then, other) => {
                let branch = if self.expr(cond)? != 0 { Some(then) } else { other.as_ref() };
                match branch.map(|b| self.block(b)) {
                    None => 0,
                    Some((Next::Go, v)) => v,
                    Some((jump, _)) => return Err(jump),
                }
            }
            TKind::ConstTable(id) => {
                runtime::const_table(self.engine.as_mut().unwrap(), *id as i64)
            }
            TKind::Run { plan, source, captures } => {
                let source = self.expr(source)?;
                let captures = self.list(captures)?;
                self.engine.as_mut().unwrap().run(*plan, source as usize, captures.as_ptr())
            }
        })
    }

    fn list(&mut self, list: &[TExpr]) -> Result<Vec<i64>, Next> {
        list.iter().map(|e| self.expr(e)).collect()
    }

    fn call(&mut self, id: usize, args: &[i64]) -> i64 {
        if self.depth == DEEPEST {
            stop(&format!("functions called each other more than {DEEPEST} levels deep"));
        }
        let f = &self.funcs[id];
        let outer = std::mem::take(&mut self.slots);
        for ((slot, _), v) in f.params.iter().zip(args) {
            self.set(*slot, *v);
        }
        self.depth += 1;
        let result = self.block(&f.body);
        self.depth -= 1;
        self.slots = outer;
        match result {
            (Next::Return(v), _) | (_, v) => v,
        }
    }
}
