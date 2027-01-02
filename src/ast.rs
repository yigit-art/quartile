use crate::chart::Chart;
use crate::diag::Span;
use crate::forms::Form;
use crate::gaps::Every;
use crate::stats::Stat;
use crate::types::Ty;
use crate::units::Unit;

#[derive(Clone, Debug)]
pub struct Name {
    pub text: String,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    Add,
    Sub,
    Mul,
    Div,
    IntDiv,
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

#[derive(Clone, Debug)]
pub enum ExprKind {
    Int(i64),
    Float(f64),
    Str(String),
    Date(i64),
    Time(i64),
    Bool(bool),
    Missing,
    Name(String),
    Neg(Box<Expr>),
    Not(Box<Expr>),
    Bin(Op, Box<Expr>, Box<Expr>),
    /// `a in [...]` / `a not in [...]`
    InList(Box<Expr>, Vec<Expr>, bool),
    /// `a ?? b`
    Default(Box<Expr>, Box<Expr>),
    /// `a is missing` / `a is not missing`
    IsMissing(Box<Expr>, bool),
    /// `a as km`, or `a as number` for none
    As(Box<Expr>, Unit),
    Call(Name, Vec<Expr>),
    If(Box<Expr>, Block, Option<Block>),
    /// A file or a database, and which table in it.
    /// With the types that it gives to columns.
    Load(String, Part, Vec<(Name, Ty, Option<Form>)>),
    Table(Vec<(Name, Vec<Expr>)>),
    Pipe(Box<Expr>, Vec<Step>),
}

pub type Block = Vec<Stmt>;

#[derive(Clone, Debug)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum StmtKind {
    Let { name: Name, mutable: bool, value: Expr },
    Assign { name: Name, value: Expr },
    While { cond: Expr, body: Block },
    For { var: Name, from: Expr, to: Expr, body: Block },
    Break,
    Continue,
    Return(Option<Expr>),
    Assert(Expr),
    Expr(Expr),
}

#[derive(Clone, Debug)]
pub struct Step {
    pub kind: StepKind,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum JoinKind {
    Inner,
    Left,
}

/// What `expect` after a join says about it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Promise {
    /// No row finds several rows in the other table.
    pub finds_one: bool,
    /// No row of the other table is found by several rows.
    pub found_once: bool,
    /// Every row finds one, except in a left join.
    pub finds_any: bool,
}

/// Which rows a join brings together.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Matching {
    pub promise: Promise,
    /// For the last key, the latest value that is not later: `latest day`.
    pub latest: bool,
}

#[derive(Clone, Debug)]
pub struct Agg {
    pub func: Name,
    pub arg: Option<Expr>,
    /// The second argument, which only some calls in `window` have.
    pub rows: Option<Expr>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum StepKind {
    Where(Expr),
    Derive(Vec<(Name, Expr)>),
    Select(Vec<Name>),
    Drop(Vec<Name>),
    DropMissing(Vec<Name>),
    Rename(Vec<(Name, Name)>),
    Units(Vec<(Name, Unit)>),
    Sort(Vec<(Name, bool)>),
    /// Keeps the first row of those with the same values in these columns, or in all if none are
    /// named.
    Distinct(Vec<Name>),
    Take(Expr),
    Group(Vec<Name>, Vec<(Name, Agg)>),
    Compute(Agg),
    Window(Vec<Name>, Vec<(Name, Agg)>),
    /// The columns that name the rows, the one that names the columns, and its values if listed.
    Pivot(Vec<Name>, Name, Option<Vec<Expr>>, Agg),
    /// The columns to put into rows, and the names for their names and values.
    Unpivot(Vec<Name>, Name, Name),
    /// A column, how far its values are apart, the columns of the groups, and the ends.
    Complete(Name, Every, Vec<Name>, Option<(Expr, Expr)>),
    Join(JoinKind, Name, Vec<Name>, Matching),
    /// What has to be true of the data.
    /// The file is for the rows that break a rule.
    Expect(Vec<Rule>, Option<String>),
    Stat(Stat, Vec<Name>),
    /// With the file to draw it to, if any.
    Chart(Chart, Vec<Name>, Option<String>),
    Show,
    Save(String),
}

/// A rule of an `expect` step.
#[derive(Clone, Debug)]
pub struct Rule {
    pub kind: RuleKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum RuleKind {
    /// True for every row.
    True(Expr),
    /// `(city, day) in prices`: a row of that table has these values.
    In(Vec<Name>, Name),
    /// `(city, day) is unique`
    Unique(Vec<Name>),
}

/// What a function takes or gives.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    Value(Ty),
    /// A table; which columns it has depends on the call.
    Table,
}

#[derive(Debug)]
pub struct Func {
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub span: Span,
    pub name: Name,
    pub params: Vec<(Name, Shape)>,
    pub ret: Option<Shape>,
    pub body: Block,
}

impl Func {
    /// Whether it works with tables. Such a function is checked for each call.
    pub fn on_tables(&self) -> bool {
        self.ret == Some(Shape::Table) || self.params.iter().any(|p| p.1 == Shape::Table)
    }
}

/// `import net, tax from "prices.qtl"`
#[derive(Debug)]
pub struct Import {
    pub names: Vec<Name>,
    pub file: String,
    pub span: Span,
    /// Which file it is, once the files are read.
    pub from: usize,
}

#[derive(Debug, Default)]
pub struct Program {
    pub imports: Vec<Import>,
    /// The units that the script makes, for notebooks.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub units: Vec<Name>,
    /// Where the texts of the files start that it imports from. Every file has its own names.
    pub starts: Vec<usize>,
    pub funcs: Vec<Func>,
    pub main: Block,
    pub tests: Vec<(String, Block)>,
}

/// Which table of a file that can hold several.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Part {
    /// Nothing was said.
    Only,
    /// Of an Excel file.
    Sheet(String),
    /// Of a database.
    Table(String),
    /// What a database answers to this SQL.
    Query(String),
    /// How the text of a file is stored, if it is not UTF-8.
    Encoding(String),
}
