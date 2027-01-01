//! The typed program: what the checker hands to the code generator.
use crate::aggregates::Starter;
use crate::ast::{JoinKind, Op};
use crate::chart::Chart;
use crate::functions::Function;
use crate::schema::Load;
use crate::stats::Stat;
use crate::table::Table;
use crate::types::{Schema, Ty};
use crate::window::WindowCall;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Debug)]
pub enum Type {
    Unit,
    /// Control never gets past this point (`return`, `break`).
    Never,
    /// The bare word `missing`, before its type is known.
    Missing,
    Value(Ty),
    Table(Arc<Schema>),
}

#[derive(Clone, Debug)]
pub struct TExpr {
    pub ty: Type,
    pub kind: TKind,
    pub line: usize,
}

/// Where a column of the row being processed lives inside a kernel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Source {
    Input(usize),
    Derived(usize),
}

#[derive(Clone, Debug)]
pub enum TKind {
    Const(i64),
    Local(usize),
    /// Evaluate a temporary once, then evaluate the expression that uses it.
    Bind(usize, Box<TExpr>, Box<TExpr>),
    /// A value from outside a pipeline, passed into its kernels.
    Capture(usize),
    Column(Source),
    Neg(Box<TExpr>),
    Not(Box<TExpr>),
    Arith(Op, Box<TExpr>, Box<TExpr>),
    Compare(Op, Box<TExpr>, Box<TExpr>),
    And(Box<TExpr>, Box<TExpr>),
    Or(Box<TExpr>, Box<TExpr>),
    /// A date moved by a number of days.
    MoveDate(Op, Box<TExpr>, Box<TExpr>),
    ToFloat(Box<TExpr>),
    /// Midnight of a date.
    ToTime(Box<TExpr>),
    Default(Box<TExpr>, Box<TExpr>),
    IsMissing(Box<TExpr>, bool),
    Call(usize, Vec<TExpr>),
    Builtin(&'static Function, Vec<TExpr>),
    Print(Vec<TExpr>),
    If(Box<TExpr>, TBlock, Option<TBlock>),
    ConstTable(usize),
    Run {
        plan: usize,
        source: Box<TExpr>,
        captures: Vec<TExpr>,
    },
}

#[derive(Clone, Debug)]
pub struct TBlock {
    pub stmts: Vec<TStmt>,
    pub tail: Option<Box<TExpr>>,
    pub ty: Type,
}

#[derive(Clone, Debug)]
pub enum TStmt {
    Set(usize, TExpr),
    While(TExpr, TBlock),
    For {
        var: usize,
        limit: usize,
        from: TExpr,
        to: TExpr,
        body: TBlock,
    },
    Break,
    Continue,
    Return(Option<TExpr>),
    Assert(TExpr, usize),
    /// Hands a value to the next cell of a notebook.
    Keep(TExpr),
    Expr(TExpr),
}

pub enum Stage {
    Where(TExpr),
    Derive(usize, TExpr),
}

/// Consecutive row-by-row steps, fused into a single compiled loop.
pub struct Kernel {
    pub inputs: usize,
    pub stages: Vec<Stage>,
    pub outputs: Vec<Source>,
    pub schema: Arc<Schema>,
    /// The input columns that are used.
    pub reads: Vec<usize>,
    /// Source text of each `Where`, for `--trace`.
    pub filters: Vec<String>,
}

pub struct AggCall {
    pub start: Starter,
    pub input: Option<usize>,
    pub name: &'static str,
}

pub enum PlanStep {
    Kernel(Kernel),
    Sort(Vec<(usize, bool)>),
    /// Keeps the first row of those with the same values in these columns.
    Distinct(Vec<usize>),
    Take {
        capture: usize,
    },
    Group {
        keys: usize,
        aggs: Vec<AggCall>,
        schema: Arc<Schema>,
    },
    Compute(AggCall),
    /// Adds columns. `keys` are columns of the table, and any columns beyond
    /// the schema are only there for the calls.
    Window {
        keys: Vec<usize>,
        calls: Vec<WindowCall>,
        schema: Arc<Schema>,
    },
    /// The first `keys` columns name the rows, and the next one the columns,
    /// one for each of `values`.
    Pivot {
        keys: usize,
        values: Vec<i64>,
        agg: AggCall,
        schema: Arc<Schema>,
    },
    /// Keeps the first columns, and puts the others, called `names`, into rows.
    Unpivot {
        keep: usize,
        names: Vec<i64>,
        schema: Arc<Schema>,
    },
    /// Uses all columns of the table before it.
    Stat(Stat, Arc<Schema>),
    Join {
        kind: JoinKind,
        capture: usize,
        left: Vec<usize>,
        right: Vec<usize>,
        take: Vec<usize>,
        schema: Arc<Schema>,
        label: String,
    },
    /// Draws all columns of the table before it, to a file if there is one.
    Chart(Chart, Option<String>),
    Show,
    Save(String),
}

pub struct Plan {
    pub steps: Vec<PlanStep>,
    pub line: usize,
    /// Whether nothing uses the resulting table.
    pub unused: bool,
}

pub struct TFunc {
    pub params: Vec<(usize, Ty)>,
    pub ret: Option<Ty>,
    pub body: TBlock,
    /// Whether it works with tables, which are passed as their numbers.
    pub on_tables: bool,
}

pub struct Module {
    pub funcs: Vec<TFunc>,
    pub main: TBlock,
    pub tests: Vec<(String, TBlock)>,
    pub plans: Vec<Plan>,
    pub tables: Vec<Arc<Table>>,
    /// The files that the script loads, and the values of the columns that
    /// `pivot` looked up.
    pub loads: Vec<Load>,
    pub values: HashMap<(usize, usize), Vec<i64>>,
    /// The variables that `Keep` hands on, in this order.
    pub kept: Vec<(String, bool, Type)>,
}
