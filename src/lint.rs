//! `quartile lint`: what is allowed, but probably not meant.
//!
//! This only looks at the script, so it needs no data. A warning has to be right almost always: what
//! depends on the data, or on taste, is not here.
use crate::ast::*;
use crate::diag::{Error, Result, Span, line_of};
use crate::lexer::{Tok, lex};
use crate::parser;

/// Writing this at the end of a line, or above it, turns its warnings off.
const IGNORE: &str = "lint: ignore";

pub struct Warning {
    /// The name of the rule.
    pub rule: &'static str,
    pub what: Error,
}

/// A variable of the script, and where its name stands.
pub struct Variable {
    pub name: Name,
    mutable: bool,
    /// Where warnings make sense: not for parameters, and not for the variable of a loop.
    made: bool,
    pub uses: Vec<Span>,
    /// Where it gets another value.
    pub changes: Vec<Span>,
}

struct Linter<'a> {
    src: &'a str,
    scopes: Vec<Vec<Variable>>,
    /// The variables whose blocks are over.
    all: Vec<Variable>,
    /// The functions that are called.
    called: Vec<Name>,
    /// The functions of the script and those it imports.
    own: Vec<String>,
    found: Vec<Warning>,
}

/// The warnings for a script, in its order.
pub fn lint(src: &str) -> Result<Vec<Warning>> {
    look(src).map(|l| l.warnings)
}

/// What a script says about its names.
pub struct Look {
    pub warnings: Vec<Warning>,
    pub variables: Vec<Variable>,
    /// The functions that are called.
    pub called: Vec<Name>,
    pub program: Program,
}

pub fn look(src: &str) -> Result<Look> {
    let program = parser::parse(src)?;
    let imported = program.imports.iter().flat_map(|i| &i.names);
    let names = program.funcs.iter().map(|f| &f.name).chain(imported.clone());
    let own = names.map(|n| n.text.clone()).collect();
    let mut l = Linter {
        src,
        scopes: vec![Vec::new()],
        all: Vec::new(),
        called: Vec::new(),
        own,
        found: Vec::new(),
    };
    l.statements(&program.main);
    program.tests.iter().for_each(|(_, body)| l.block(body));
    for f in &program.funcs {
        let parameter = |(name, _): &(Name, Shape)| Variable {
            name: name.clone(),
            mutable: false,
            made: false,
            uses: Vec::new(),
            changes: Vec::new(),
        };
        l.scopes.push(f.params.iter().map(parameter).collect());
        l.block(&f.body);
        l.close();
    }
    l.close();
    // Another script may import the functions of one that does nothing itself.
    let is_library = program.main.is_empty();
    let unused = |n: &&Name| !l.called.iter().any(|c| c.text == n.text) && !n.text.starts_with('_');
    let functions: Vec<&Name> = program.funcs.iter().map(|f| &f.name).filter(unused).collect();
    let imports: Vec<&Name> = imported.filter(unused).collect();
    if !is_library {
        for n in functions {
            l.warn(
                "unused-function",
                n.span,
                format!("nothing uses the function `{}`", n.text),
                "remove it, or write `# lint: ignore` above it if other scripts import it",
            );
        }
    }
    for n in imports {
        l.warn(
            "unused-import",
            n.span,
            format!("nothing uses `{}`", n.text),
            "remove it from the `import`",
        );
    }
    let mut found = l.found;
    let lines: Vec<&str> = src.lines().collect();
    let says = |line: usize, alone: bool| {
        line.checked_sub(1).and_then(|i| lines.get(i)).is_some_and(|l| {
            let comment = l.rfind('#').map_or("", |at| l[at + 1..].trim());
            comment.starts_with(IGNORE) && (!alone || l.trim_start().starts_with('#'))
        })
    };
    found.retain(|w| {
        let line = line_of(src, w.what.span.start);
        !says(line, false) && !says(line - 1, true)
    });
    found.sort_by_key(|w| w.what.span.start);
    Ok(Look { warnings: found, variables: l.all, called: l.called, program })
}

impl Linter<'_> {
    fn warn(&mut self, rule: &'static str, span: Span, message: String, help: &str) {
        let help = Some(help.to_string());
        self.found.push(Warning { rule, what: Error { message, span, help, notes: Vec::new() } });
    }

    fn block(&mut self, body: &Block) {
        self.scopes.push(Vec::new());
        self.statements(body);
        self.close();
    }

    /// Nothing can use the variables of the innermost block any more.
    fn close(&mut self) {
        for v in self.scopes.pop().unwrap_or_default() {
            let name = &v.name.text;
            if !v.made || name.starts_with('_') {
                // There is nothing to say about it.
            } else if v.uses.is_empty() {
                let help = format!("remove it, or call it `_{name}` if that is on purpose");
                let message = match !v.changes.is_empty() {
                    true => format!("`{name}` gets values, but nothing uses them"),
                    false => format!("nothing uses `{name}`"),
                };
                self.warn("unused-variable", v.name.span, message, &help);
            } else if v.mutable && v.changes.is_empty() {
                let message = format!("`{name}` never changes");
                self.warn("needless-mut", v.name.span, message, "leave out `mut`");
            }
            self.all.push(v);
        }
    }

    fn find(&mut self, name: &str) -> Option<&mut Variable> {
        self.scopes.iter_mut().rev().flat_map(|s| s.iter_mut().rev()).find(|v| v.name.text == name)
    }

    fn uses(&mut self, name: &str, span: Span) {
        if let Some(v) = self.find(name) {
            v.uses.push(span);
        }
    }

    fn make(&mut self, name: &Name, mutable: bool, made: bool) {
        let depth = self.scopes.len();
        let outside =
            self.scopes[..depth - 1].iter().flatten().any(|v| v.name.text == name.text && v.made);
        if outside && made {
            let message = format!(
                "this makes a second `{}`, and the one outside this block stays as it is",
                name.text
            );
            let help = format!(
                "leave out `let` to change that one, or choose another name: `{0} = ...`",
                name.text
            );
            self.warn("hidden-variable", name.span, message, &help);
        }
        let v =
            Variable { name: name.clone(), mutable, made, uses: Vec::new(), changes: Vec::new() };
        self.scopes.last_mut().unwrap().push(v);
    }

    fn statements(&mut self, body: &Block) {
        for (i, s) in body.iter().enumerate() {
            match &s.kind {
                StmtKind::Let { name, mutable, value } => {
                    self.expr(value);
                    self.make(name, *mutable, true);
                }
                StmtKind::Assign { name, value } => {
                    self.expr(value);
                    if let Some(v) = self.find(&name.text) {
                        v.changes.push(name.span);
                    }
                }
                StmtKind::While { cond, body } => {
                    self.expr(cond);
                    self.block(body);
                }
                StmtKind::For { var, from, to, body } => {
                    self.expr(from);
                    self.expr(to);
                    self.scopes.push(Vec::new());
                    self.make(var, false, false);
                    self.block(body);
                    self.close();
                }
                StmtKind::Break | StmtKind::Continue | StmtKind::Return(None) => {}
                StmtKind::Return(Some(e)) | StmtKind::Assert(e) => self.expr(e),
                StmtKind::Expr(e) => {
                    self.expr(e);
                    // The last one can be the value of its block, or the result of the script.
                    if i + 1 < body.len() && !self.does_something(e) {
                        let (message, help) = match &e.kind {
                            ExprKind::Pipe(..) => (
                                "this pipeline makes a table, but nothing uses it",
                                "show it with `|> show`, save it, or give it a name with `let`",
                            ),
                            _ => (
                                "nothing uses this value",
                                "print it, give it a name with `let`, or remove it",
                            ),
                        };
                        self.warn("no-effect", s.span, message.into(), help);
                    }
                }
            }
            let leaves =
                matches!(s.kind, StmtKind::Break | StmtKind::Continue | StmtKind::Return(_));
            if let Some(next) = body.get(i + 1).filter(|_| leaves) {
                self.warn(
                    "unreachable",
                    next.span,
                    "this never runs".into(),
                    "the line before it leaves this block; remove one of them",
                );
                // What comes after it still uses names.
            }
        }
    }

    /// Whether running this does more than giving a value.
    fn does_something(&self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Call(name, args) => {
                self.own.contains(&name.text)
                    || name.text == "print"
                    || args.iter().any(|a| self.does_something(a))
            }
            // What it does is in its blocks, which are looked at themselves.
            ExprKind::If(..) => true,
            ExprKind::Pipe(source, steps) => {
                self.does_something(source)
                    || steps.iter().any(|s| match &s.kind {
                        StepKind::Show
                        | StepKind::Save(_)
                        | StepKind::Chart(..)
                        | StepKind::Expect(..) => true,
                        StepKind::Join(.., matching) => matching.promise != Promise::default(),
                        _ => false,
                    })
            }
            ExprKind::Bin(_, a, b) | ExprKind::Default(a, b) => {
                self.does_something(a) || self.does_something(b)
            }
            ExprKind::Neg(a)
            | ExprKind::Not(a)
            | ExprKind::IsMissing(a, _)
            | ExprKind::As(a, _) => self.does_something(a),
            _ => false,
        }
    }

    /// Whether two parts of the script are the same but for their spaces.
    fn same(&self, a: &Expr, b: &Expr) -> bool {
        let words = |e: &Expr| -> Option<Vec<Tok>> {
            let toks = lex(self.src.get(e.span.start..e.span.end)?).ok()?;
            Some(toks.into_iter().map(|t| t.0).filter(|t| *t != Tok::Newline).collect())
        };
        words(a).is_some_and(|a| Some(a) == words(b))
    }

    fn condition(&mut self, e: &Expr, what: &str) {
        if let ExprKind::Bool(value) = e.kind {
            let message = format!("{what} is always {value}");
            self.warn(
                "constant-condition",
                e.span,
                message,
                "remove it, or write what it should depend on",
            );
        }
    }

    fn expr(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Str(_)
            | ExprKind::Date(_)
            | ExprKind::Time(_)
            | ExprKind::Bool(_)
            | ExprKind::Missing
            | ExprKind::Load(..) => {}
            ExprKind::Name(name) => self.uses(name, e.span),
            ExprKind::Neg(a)
            | ExprKind::Not(a)
            | ExprKind::IsMissing(a, _)
            | ExprKind::As(a, _) => self.expr(a),
            ExprKind::Bin(op, a, b) => {
                self.expr(a);
                self.expr(b);
                let needless = !matches!(op, Op::Add | Op::Mul);
                // Calculating with numbers that are written out can be a way to explain them.
                let plain = matches!(a.kind, ExprKind::Int(_) | ExprKind::Float(_));
                if needless && !plain && self.same(a, b) {
                    let help = match op {
                        Op::And | Op::Or => {
                            "one of them is enough, if the other should not be something else"
                        }
                        _ => "one of them should probably be something else",
                    };
                    self.warn("same-sides", e.span, "both sides are the same".into(), help);
                }
            }
            ExprKind::Default(a, b) => {
                self.expr(a);
                self.expr(b);
            }
            ExprKind::InList(a, all, _) => {
                self.expr(a);
                all.iter().for_each(|e| self.expr(e));
            }
            ExprKind::Call(name, args) => {
                self.called.push(name.clone());
                args.iter().for_each(|e| self.expr(e));
            }
            ExprKind::If(cond, a, b) => {
                self.condition(cond, "this condition");
                self.expr(cond);
                self.block(a);
                b.iter().for_each(|b| self.block(b));
            }
            ExprKind::Table(columns) => {
                columns.iter().flat_map(|c| &c.1).for_each(|e| self.expr(e))
            }
            ExprKind::Pipe(source, steps) => {
                self.expr(source);
                steps.iter().for_each(|s| self.step(s));
            }
        }
    }

    fn agg(&mut self, agg: &Agg) {
        agg.arg.iter().chain(&agg.rows).for_each(|e| self.expr(e));
    }

    fn step(&mut self, step: &Step) {
        match &step.kind {
            StepKind::Where(e) => {
                self.condition(e, "this filter");
                self.expr(e);
            }
            StepKind::Derive(columns) => {
                for (name, e) in columns {
                    self.expr(e);
                    if matches!(&e.kind, ExprKind::Name(from) if *from == name.text) {
                        let message = format!("`{0} = {0}` changes nothing", name.text);
                        self.warn("no-effect", name.span.to(e.span), message, "remove it");
                    }
                }
            }
            StepKind::Take(e) => self.expr(e),
            StepKind::Group(_, aggs) | StepKind::Window(_, aggs) => {
                aggs.iter().for_each(|a| self.agg(&a.1))
            }
            StepKind::Compute(agg) => self.agg(agg),
            StepKind::Pivot(_, _, values, agg) => {
                values.iter().flatten().for_each(|e| self.expr(e));
                self.agg(agg);
            }
            StepKind::Complete(.., ends) => {
                if let Some((a, b)) = ends {
                    self.expr(a);
                    self.expr(b);
                }
            }
            StepKind::Join(_, table, ..) => self.uses(&table.text, table.span),
            StepKind::Expect(rules, _) => {
                for rule in rules {
                    match &rule.kind {
                        RuleKind::True(e) => self.expr(e),
                        RuleKind::In(_, table) => self.uses(&table.text, table.span),
                        RuleKind::Unique(_) => {}
                    }
                }
            }
            StepKind::Select(_)
            | StepKind::Drop(_)
            | StepKind::DropMissing(_)
            | StepKind::Rename(_)
            | StepKind::Units(_)
            | StepKind::Sort(_)
            | StepKind::Distinct(_)
            | StepKind::Unpivot(..)
            | StepKind::Stat(..)
            | StepKind::Chart(..)
            | StepKind::Show
            | StepKind::Save(_) => {}
        }
    }
}
