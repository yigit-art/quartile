//! The typed program: what the checker hands to the code generator.
use crate::aggregates::Starter;
use crate::ast::{JoinKind, Op, Promise};
use crate::chart::Chart;
use crate::diag::Span;
use crate::expect::{Rule, RuleKind};
use crate::functions::Function;
use crate::gaps::Every;
use crate::kept::Key;
use crate::schema::Load;
use crate::stats::Stat;
use crate::table::Table;
use crate::types::{Base, Schema, Ty};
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
    /// No later step uses this column, so it stays empty.
    Unused,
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
    /// The input columns that are used. So many of them, from the start, are for the stages.
    pub reads: Vec<usize>,
    pub for_stages: usize,
    /// Source text of each `Where`, for `--trace`.
    pub filters: Vec<String>,
}

pub struct AggCall {
    pub start: Starter,
    /// The second argument of `quantile`.
    pub share: f64,
    pub input: Option<usize>,
    pub name: &'static str,
    pub gives: Base,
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
    /// Adds rows for the values of a column that are not there.
    Complete {
        column: usize,
        every: Every,
        by: Vec<usize>,
        ends: Option<(usize, usize)>,
        schema: Arc<Schema>,
    },
    /// Uses all columns of the table before it.
    Stat(Stat, Arc<Schema>),
    Join {
        kind: JoinKind,
        capture: usize,
        left: Vec<usize>,
        right: Vec<usize>,
        /// What comes from the other table. `None` is a column that no later step uses.
        take: Vec<Option<usize>>,
        schema: Arc<Schema>,
        label: String,
        /// What is checked, and the line.
        promise: Promise,
        line: usize,
        /// For the last key, the latest value in the other table that is not later.
        latest: bool,
    },
    /// Stops if a rule is broken. Columns beyond the schema are only there for the rules.
    Expect {
        rules: Vec<Rule>,
        schema: Arc<Schema>,
        numbered: bool,
        line: usize,
        /// The file for the rows that break a rule.
        save: Option<String>,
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
    /// The columns of the source that are used, if not all.
    pub needs: Option<Vec<usize>>,
}

impl Plan {
    pub fn new(steps: Vec<PlanStep>, line: usize, unused: bool) -> Plan {
        let mut plan = Plan { steps, line, unused, needs: None };
        plan.leave_out_unused();
        plan
    }

    /// Goes from the last step to the first, and finds the columns that nothing uses.
    fn leave_out_unused(&mut self) {
        let mut needs: Option<Vec<usize>> = None;
        for step in self.steps.iter_mut().rev() {
            needs = match step {
                PlanStep::Kernel(k) => {
                    if let Some(needs) = needs {
                        k.reads.truncate(k.for_stages);
                        for (i, output) in k.outputs.iter_mut().enumerate() {
                            match output {
                                _ if !needs.contains(&i) => *output = Source::Unused,
                                Source::Input(i) if !k.reads.contains(i) => k.reads.push(*i),
                                _ => {}
                            }
                        }
                    }
                    Some(k.reads.clone())
                }
                PlanStep::Group { keys, aggs, .. } => {
                    Some((0..*keys).chain(aggs.iter().filter_map(|a| a.input)).collect())
                }
                PlanStep::Compute(agg) => Some(agg.input.into_iter().collect()),
                PlanStep::Join { left, take, schema, .. } => needs.map(|needs| {
                    let width = schema.len() - take.len();
                    for (i, column) in take.iter_mut().enumerate() {
                        if !needs.contains(&(width + i)) {
                            *column = None;
                        }
                    }
                    let own = needs.into_iter().filter(|i| *i < width);
                    own.chain(left.iter().copied()).collect()
                }),
                // These give their columns on as they are.
                PlanStep::Sort(by) => also(needs, by.iter().map(|b| b.0)),
                PlanStep::Distinct(by) => also(needs, by.iter().copied()),
                PlanStep::Complete { column, by, .. } => {
                    also(needs, by.iter().copied().chain([*column]))
                }
                PlanStep::Take { .. } => needs,
                PlanStep::Window { keys, calls, schema } => {
                    let kept = schema.len() - calls.len();
                    let inputs = calls.iter().filter_map(|call| match call {
                        WindowCall::Aggregate(agg) => agg.input,
                        WindowCall::Window { input, .. } => *input,
                    });
                    let needs = needs.map(|n| n.into_iter().filter(|i| *i < kept).collect());
                    also(needs, inputs.chain(keys.iter().copied()))
                }
                // The file gets all columns.
                PlanStep::Expect { save: Some(_), .. } => None,
                PlanStep::Expect { rules, schema, .. } => {
                    let needs =
                        needs.map(|n| n.into_iter().filter(|i| *i < schema.len()).collect());
                    let used = rules.iter().flat_map(|r| match &r.kind {
                        RuleKind::True(rule, shown) => [&[*rule], &shown[..]].concat(),
                        RuleKind::Unique(columns) | RuleKind::In(columns, ..) => columns.clone(),
                    });
                    also(needs, used)
                }
                _ => None,
            };
        }
        self.needs = needs;
    }
}

pub struct TFunc {
    pub params: Vec<(usize, Ty)>,
    pub ret: Option<Ty>,
    pub body: TBlock,
    /// Whether it works with tables, which are passed as their numbers.
    pub on_tables: bool,
}

/// A join with a table just as it is in a file, for `quartile check` to look at. Both sides are
/// columns of tables.
pub struct JoinLook {
    pub left: Vec<Option<(usize, usize)>>,
    pub right: Vec<(usize, usize)>,
    pub table: String,
    pub span: Span,
}

pub struct Module {
    pub funcs: Vec<TFunc>,
    pub main: TBlock,
    pub tests: Vec<(String, TBlock)>,
    pub plans: Vec<Plan>,
    pub tables: Vec<Arc<Table>>,
    /// What `--watch` keeps tables by.
    pub keys: HashMap<usize, Key>,
    /// The files that the script loads, and the values of the columns that
    /// `pivot` looked up.
    pub loads: Vec<Load>,
    pub values: HashMap<(usize, usize), Vec<i64>>,
    pub joins: Vec<JoinLook>,
    /// The variables that `Keep` hands on, in this order.
    pub kept: Vec<(String, bool, Type)>,
}

/// More columns that are used. `None` stands for all.
fn also(needs: Option<Vec<usize>>, more: impl Iterator<Item = usize>) -> Option<Vec<usize>> {
    needs.map(|n| n.into_iter().chain(more).collect())
}
