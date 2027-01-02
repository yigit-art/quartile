use crate::aggregates;
use crate::ast::*;
use crate::chart::Chart;
use crate::diag::{Error, Result, Span, closest, err, err_help};
use crate::encoding;
use crate::forms::Form;
use crate::gaps;
use crate::hints;
use crate::json::quote;
use crate::lexer::{Tok, lex};
use crate::stats::Stat;
use crate::types::*;
use crate::units::{self, Unit};
use std::collections::HashMap;

pub const RESERVED: &[&str] = &[
    "let", "mut", "fn", "if", "else", "while", "for", "in", "return", "break", "continue", "true",
    "false", "missing", "and", "or", "not", "is", "load", "table", "test", "assert",
];

/// Words that later versions may need. Columns can have these names, because the data decides that.
const LATER: &[&str] = &["import", "match", "type", "struct", "enum", "const"];

pub const STEPS: &[&str] = &[
    "where",
    "derive",
    "select",
    "drop",
    "rename",
    "units",
    "sort",
    "distinct",
    "take",
    "describe",
    "correlate",
    "covariance",
    "regress",
    "compare",
    "bars",
    "boxes",
    "histogram",
    "plot",
    "group",
    "summarize",
    "compute",
    "window",
    "pivot",
    "unpivot",
    "complete",
    "join",
    "left_join",
    "expect",
    "show",
    "save",
];

/// How deep expressions and blocks can be inside each other. More would need too much stack in the
/// checker and the compiler.
const DEEPEST: usize = if cfg!(target_arch = "wasm32") { 200 } else { 1000 };

/// The parts of a calculation, except for those with statements.
fn inner(e: &mut Expr) -> Vec<&mut Expr> {
    match &mut e.kind {
        ExprKind::Neg(a) | ExprKind::Not(a) | ExprKind::IsMissing(a, _) | ExprKind::As(a, _) => {
            vec![a]
        }
        ExprKind::Bin(_, a, b) | ExprKind::Default(a, b) => vec![a, b],
        ExprKind::InList(a, all, _) => [&mut **a].into_iter().chain(all).collect(),
        ExprKind::Call(_, args) => args.iter_mut().collect(),
        ExprKind::If(cond, a, b) => {
            let values =
                a.iter_mut().chain(b.iter_mut().flatten()).filter_map(|s| match &mut s.kind {
                    StmtKind::Expr(e) => Some(e),
                    _ => None,
                });
            [&mut **cond].into_iter().chain(values).collect()
        }
        _ => Vec::new(),
    }
}

/// Finds the aggregates in a calculation.
fn aggregates_in(e: &Expr, found: &mut Vec<Agg>) {
    let mut e = e.clone();
    fn look(e: &mut Expr, found: &mut Vec<Agg>) {
        if let ExprKind::Call(func, args) = &e.kind
            && (args.len() < 2 || args.len() == 2 && func.text == aggregates::WITH_SHARE)
            && aggregates::all().any(|a| a.name == func.text)
        {
            let (func, arg, rows) = (func.clone(), args.first().cloned(), args.get(1).cloned());
            found.push(Agg { func, arg, rows, span: e.span });
            return;
        }
        inner(e).into_iter().for_each(|e| look(e, found));
    }
    look(&mut e, found);
}

/// Puts a column in the place of the aggregate at `span`.
fn replace(e: &mut Expr, span: Span, name: &str) {
    if e.span == span {
        e.kind = ExprKind::Name(name.into());
        return;
    }
    inner(e).into_iter().for_each(|e| replace(e, span, name));
}

struct Parser {
    toks: Vec<(Tok, Span)>,
    pos: usize,
    /// The names of all functions in the file, which can be steps too.
    funcs: Vec<String>,
    /// The units that the file makes.
    units: HashMap<String, Unit>,
    /// How many expressions and blocks are open.
    depth: usize,
    /// The height of the tree that was made since this was last set to 0.
    height: usize,
}

pub fn parse(src: &str) -> Result<Program> {
    parse_with(src, &[])
}

/// `known` are functions that are written somewhere else.
pub fn parse_with(src: &str, known: &[(String, String)]) -> Result<Program> {
    parse_tokens(lex(src)?, known)
}

/// Parses a file whose text starts at `start` of a longer one.
pub fn parse_at(src: &str, start: usize) -> Result<Program> {
    let moved = |s: Span| Span { start: s.start + start, end: s.end + start };
    let toks = lex(src).map_err(|e| Error { span: moved(e.span), ..e })?;
    parse_tokens(toks.into_iter().map(|(t, s)| (t, moved(s))).collect(), &[])
}

/// The imports at the start of a text that is not finished yet.
pub fn imports(src: &str) -> Vec<Import> {
    let Ok(toks) = lex(src) else { return Vec::new() };
    let mut p = Parser::new(toks, Vec::new());
    let mut out = Vec::new();
    while p.pos < p.toks.len() {
        if p.word("import") {
            out.extend(p.import());
        } else {
            p.pos += 1;
        }
    }
    out
}

/// The names in `import a, b from "file"`, at the start of a line.
fn imported(toks: &[(Tok, Span)]) -> Vec<String> {
    let mut out = Vec::new();
    let mut inside = false;
    for (i, (tok, _)) in toks.iter().enumerate() {
        match tok {
            Tok::Ident(s) if s == "import" => {
                inside = i == 0 || toks[i - 1].0 == Tok::Newline;
            }
            Tok::Ident(s) if s == "from" => inside = false,
            Tok::Ident(s) if inside => out.push(s.clone()),
            Tok::Sym(",") | Tok::Newline => {}
            _ => inside = false,
        }
    }
    out
}

/// Whether a unit is made here, such as `unit box = 12 egg`.
fn makes_unit(toks: &[(Tok, Span)], at: usize) -> bool {
    (at == 0 || toks[at - 1].0 == Tok::Newline)
        && matches!(&toks[at].0, Tok::Ident(s) if s == "unit")
        && matches!(toks.get(at + 1), Some((Tok::Ident(_) | Tok::Quoted(_), _)))
}

fn parse_tokens(toks: Vec<(Tok, Span)>, known: &[(String, String)]) -> Result<Program> {
    let named = |pair: &[(Tok, Span)]| match (&pair[0].0, &pair[1].0) {
        (Tok::Ident(f), Tok::Ident(name)) if f == "fn" => Some(name.clone()),
        _ => None,
    };
    let own = toks.windows(2).filter_map(named);
    let funcs = own.chain(imported(&toks)).chain(known.iter().map(|k| k.0.clone())).collect();
    let mut p = Parser::new(toks, funcs);
    let units: Vec<&str> =
        known.iter().filter(|k| k.0.starts_with("unit ")).map(|k| k.1.as_str()).collect();
    if !units.is_empty() {
        let mut before = Parser::new(lex(&units.join("\n"))?, Vec::new());
        // What is wrong with them was said where they were written.
        let _ = before.make_units();
        // The script can make them again in another way.
        let again = |name: &String| {
            (0..p.toks.len())
                .any(|i| makes_unit(&p.toks, i) && p.toks[i + 1].0 == Tok::Ident(name.clone()))
        };
        before.units.retain(|name, _| !again(name));
        p.units = before.units;
    }
    p.make_units()?;
    let mut program = Program::default();
    loop {
        p.newlines();
        if *p.peek() == Tok::Eof {
            return Ok(program);
        }
        if makes_unit(&p.toks, p.pos) {
            program.units.push(p.new_unit()?.0);
        } else if p.word("fn") {
            program.funcs.push(p.func()?);
        } else if p.word("import") {
            program.imports.push(p.import()?);
        } else if p.word("test") {
            let name = p.string("a test name in quotes")?;
            program.tests.push((name, p.block()?));
        } else {
            program.main.push(p.stmt()?);
        }
        p.end_of_stmt()?;
    }
}

fn describe(tok: &Tok) -> String {
    match tok {
        Tok::Int(v) => format!("`{v}`"),
        Tok::Float(v) => format!("`{v}`"),
        Tok::Str(_) => "text".into(),
        Tok::Date(v) => format!("`@{}`", crate::date::text(*v)),
        Tok::Time(v) => format!("`@{}`", crate::date::time_text(*v)),
        Tok::Ident(s) | Tok::Quoted(s) => format!("`{s}`"),
        Tok::Sym(s) => format!("`{s}`"),
        Tok::Newline => "the end of the line".into(),
        Tok::Eof => "the end of the file".into(),
    }
}

impl Parser {
    fn new(toks: Vec<(Tok, Span)>, funcs: Vec<String>) -> Parser {
        Parser { toks, pos: 0, funcs, units: HashMap::new(), depth: 0, height: 0 }
    }

    /// Reads the units that the file makes before anything else, so that their order is free.
    fn make_units(&mut self) -> Result<()> {
        let mut left: Vec<usize> =
            (0..self.toks.len()).filter(|i| makes_unit(&self.toks, *i)).collect();
        while !left.is_empty() {
            let before = left.len();
            let mut first = None;
            let mut later = Vec::new();
            for at in left {
                self.pos = at;
                match self.new_unit() {
                    Ok((name, unit)) => {
                        if self.units.insert(name.text.clone(), unit).is_some_and(|u| u != unit) {
                            let message = format!("there are two units `{}`", name.text);
                            return err(name.span, message);
                        }
                    }
                    Err(e) => {
                        first.get_or_insert(e);
                        later.push(at);
                    }
                }
            }
            if later.len() == before {
                return Err(first.unwrap());
            }
            left = later;
        }
        self.pos = 0;
        Ok(())
    }

    /// `unit bottle` or `unit crate = 24 bottle`
    fn new_unit(&mut self) -> Result<(Name, Unit)> {
        self.pos += 1;
        let name = self.new_name("the name of a unit")?;
        if name.text == "number" || units::find(&name.text).is_some() {
            return err_help(
                name.span,
                format!("`{}` is a unit of the language already", name.text),
                "give yours another name; `quartile units` lists those that are there",
            );
        }
        let mut size = None;
        if self.sym("=") {
            let n = match self.peek() {
                Tok::Int(n) => *n as f64,
                Tok::Float(n) => *n,
                _ => return self.expected("a number and a unit, such as `12 egg`"),
            };
            if !(n.is_normal() && n > 0.0) {
                return err(self.span(), "a unit has to be larger than zero");
            }
            self.pos += 1;
            size = Some((n, self.unit(true)?));
        }
        let unit = units::named(&name.text, size);
        Ok((name, unit))
    }

    /// The name of a unit. With `many` also some with `*` and `/` between them.
    fn unit(&mut self, many: bool) -> Result<Unit> {
        if self.sym("(") {
            let unit = self.unit(true)?;
            self.need(")")?;
            return Ok(unit);
        }
        let start = self.span();
        let mut out = Unit::NONE;
        let mut power = 1;
        if many && *self.peek() == Tok::Int(1) {
            self.pos += 1;
            self.need("/")?;
            power = -1;
        }
        loop {
            let span = self.span();
            let name = self.name("a unit, such as `km` or `USD`")?;
            let Some(unit) =
                self.units.get(&name.text).copied().or_else(|| units::find(&name.text))
            else {
                return self.no_unit(&name);
            };
            out = match units::times(out, unit, power) {
                Some(out) => out,
                None => return err(start.to(span), "this unit has too many parts"),
            };
            power = match self.peek() {
                Tok::Sym("*") if many => 1,
                Tok::Sym("/") if many => -1,
                _ => return Ok(out),
            };
            self.pos += 1;
        }
    }

    fn no_unit<T>(&self, name: &Name) -> Result<T> {
        let n = &name.text;
        let message = format!("there is no unit `{n}`");
        if let Some(meant) = units::meant(n) {
            return err_help(name.span, message, format!("it is written `{meant}`"));
        }
        if matches!(n.to_lowercase().as_str(), "month" | "months" | "year" | "years") {
            return err_help(
                name.span,
                message,
                format!(
                    "months and years differ in length, so nothing could be converted; \
                     `unit {n}` makes one that stands alone"
                ),
            );
        }
        let all = units::known().iter().map(|k| k.name).filter(|k| k.len() > 3);
        let near = closest(n, self.units.keys().map(String::as_str).chain(all));
        let make = format!("make it with `unit {n}` at the start of the script");
        err_help(
            name.span,
            message,
            match near {
                Some(near) => format!("did you mean `{near}`? If not, {make}"),
                None => format!("{make}; `quartile units` lists those that are there"),
            },
        )
    }
    /// Parses something that is inside something else.
    fn inside<T>(&mut self, parse: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let before = std::mem::take(&mut self.height);
        self.depth += 1;
        self.fits(self.depth)?;
        let out = parse(self)?;
        self.depth -= 1;
        self.taller()?;
        self.height = self.height.max(before);
        Ok(out)
    }
    /// Puts one more node on top of what was parsed.
    fn taller(&mut self) -> Result<()> {
        self.height += 1;
        self.fits(self.height)
    }
    fn fits(&self, levels: usize) -> Result<()> {
        if levels <= DEEPEST {
            return Ok(());
        }
        err_help(
            self.prev_span(),
            format!("this is more than {DEEPEST} levels deep"),
            "give a part of it a name with `let` or `derive`, and use that",
        )
    }
    fn peek(&self) -> &Tok {
        &self.toks[self.pos].0
    }
    fn span(&self) -> Span {
        self.toks[self.pos].1
    }
    fn prev_span(&self) -> Span {
        self.toks[self.pos.saturating_sub(1)].1
    }
    fn next(&mut self) -> Tok {
        let t = self.peek().clone();
        if self.pos + 1 < self.toks.len() {
            self.pos += 1;
        }
        t
    }
    fn newlines(&mut self) {
        while *self.peek() == Tok::Newline {
            self.pos += 1;
        }
    }
    fn is_word(&self, w: &str) -> bool {
        matches!(self.peek(), Tok::Ident(s) if s == w)
    }
    fn word(&mut self, w: &str) -> bool {
        let hit = self.is_word(w);
        if hit {
            self.pos += 1;
        }
        hit
    }
    fn sym(&mut self, s: &str) -> bool {
        let hit = matches!(self.peek(), Tok::Sym(t) if *t == s);
        if hit {
            self.pos += 1;
        }
        hit
    }
    /// Takes `s` if it comes next, looking past line ends.
    fn sym_on_next_line(&mut self, s: &str) -> bool {
        let back = self.pos;
        self.newlines();
        self.sym(s) || {
            self.pos = back;
            false
        }
    }
    fn expected<T>(&self, what: &str) -> Result<T> {
        fn written(t: &Tok) -> Option<&str> {
            match t {
                Tok::Ident(s) => Some(s),
                Tok::Sym(s) => Some(s),
                Tok::Newline => None,
                _ => Some(""),
            }
        }
        let before = self.pos.checked_sub(1).and_then(|i| written(&self.toks[i].0));
        let help = written(self.peek()).and_then(|found| hints::unexpected(before, found));
        Err(Error {
            message: format!("expected {what}, found {}", describe(self.peek())),
            span: self.span(),
            help: help.map(str::to_string),
            notes: Vec::new(),
        })
    }
    fn need(&mut self, s: &str) -> Result<()> {
        if self.sym(s) { Ok(()) } else { self.expected(&format!("`{s}`")) }
    }
    fn end_of_stmt(&mut self) -> Result<()> {
        match self.peek() {
            Tok::Newline => {
                self.pos += 1;
                Ok(())
            }
            Tok::Eof | Tok::Sym("}") => Ok(()),
            _ => self.expected("the end of the line"),
        }
    }
    fn name(&mut self, what: &str) -> Result<Name> {
        let span = self.span();
        match self.peek().clone() {
            Tok::Ident(s) if RESERVED.contains(&s.as_str()) => err_help(
                span,
                format!("`{s}` is a word of the language, so it cannot be used as {what}"),
                format!("if a column has this name, write it in backquotes: `{s}`"),
            ),
            Tok::Ident(text) | Tok::Quoted(text) => {
                self.pos += 1;
                Ok(Name { text, span })
            }
            _ => self.expected(what),
        }
    }
    /// The name of something that the script makes, which is not a column.
    fn new_name(&mut self, what: &str) -> Result<Name> {
        if let Tok::Ident(s) = self.peek()
            && LATER.contains(&s.as_str())
        {
            return err(
                self.span(),
                format!("`{s}` is kept for the language, so it cannot be used as {what}"),
            );
        }
        self.name(what)
    }
    fn string(&mut self, what: &str) -> Result<String> {
        match self.peek().clone() {
            Tok::Str(s) => {
                self.pos += 1;
                Ok(s)
            }
            _ => self.expected(what),
        }
    }
    fn names(&mut self, what: &str) -> Result<Vec<Name>> {
        let names = self.list(|p| p.name(what))?;
        self.only_names(&names)?;
        Ok(names)
    }
    /// Explains what should not come after a list of names.
    fn only_names(&self, names: &[Name]) -> Result<()> {
        match self.peek() {
            Tok::Ident(s) if names[0].text == "by" => err_help(
                names[0].span,
                "`by` is not needed here",
                format!("write the column right away, such as `group {s}`"),
            ),
            Tok::Ident(_) | Tok::Quoted(_) => {
                err_help(self.span(), "expected a comma between the names", "write `a, b, c`")
            }
            Tok::Sym("=")
                if matches!(
                    self.toks.get(self.pos + 1),
                    Some((Tok::Ident(_) | Tok::Quoted(_), _))
                ) && matches!(
                    self.toks.get(self.pos + 2),
                    Some((Tok::Sym("," | "|>") | Tok::Newline | Tok::Eof, _))
                ) =>
            {
                err_help(
                    self.span(),
                    "only names of columns can be here",
                    "to give a column another name, write `|> rename new = old` before this step",
                )
            }
            Tok::Sym("(") => err_help(
                names.last().unwrap().span,
                "only names of columns can be here",
                format!(
                    "calculate it one step earlier: `|> derive {0} = {0}(...)`",
                    names.last().unwrap().text
                ),
            ),
            Tok::Sym("=") => err_help(
                self.span(),
                "only names of columns can be here",
                format!(
                    "calculate it one step earlier: `|> derive {} = ...`",
                    names.last().unwrap().text
                ),
            ),
            _ => Ok(()),
        }
    }
    /// Column names with the word `link` after them.
    fn names_before(&mut self, link: &str) -> Result<Vec<Name>> {
        let at = self.pos;
        let names = self.list(|p| p.name("a column name"))?;
        if self.word(link) {
            return Ok(names);
        }
        self.pos = at;
        self.names("a column name")?;
        self.expected(&format!("`{link}`"))
    }
    /// One or more items separated by commas. A comma may end a line.
    fn list<T>(&mut self, mut item: impl FnMut(&mut Self) -> Result<T>) -> Result<Vec<T>> {
        let mut out = vec![item(self)?];
        while self.sym(",") {
            self.newlines();
            out.push(item(self)?);
        }
        Ok(out)
    }

    fn ty(&mut self) -> Result<Ty> {
        let span = self.span();
        let name = self.name("a type")?;
        let ty = match name.text.as_str() {
            "int" => INT,
            "float" => FLOAT,
            "bool" => BOOL,
            "str" => STR,
            "date" => DATE,
            "datetime" => TIME,
            other => {
                return err_help(
                    span,
                    format!("there is no type `{other}`"),
                    "the types are int, float, bool, str, date and table; add `?` if a value may be missing",
                );
            }
        };
        let ty = if self.sym("?") { ty.maybe() } else { ty };
        if !self.word("in") {
            return Ok(ty);
        }
        if !matches!(ty.base, Base::Int | Base::Float) {
            return err(span, format!("only numbers have a unit, but this is {ty}"));
        }
        Ok(Ty { unit: self.unit(true)?, ..ty })
    }

    fn shape(&mut self) -> Result<Shape> {
        if self.word("table") { Ok(Shape::Table) } else { Ok(Shape::Value(self.ty()?)) }
    }

    /// After the word `import`.
    fn import(&mut self) -> Result<Import> {
        const FORM: &str = "name the functions and their file, such as `import net from \"prices.qtl\"`; \
                            the built-in ones are always there";
        let start = self.prev_span();
        if matches!(self.peek(), Tok::Str(_)) {
            return err_help(self.span(), "the names of the functions are missing", FORM);
        }
        let names = self.list(|p| p.name("the name of a function"))?;
        if !self.word("from") {
            return err_help(
                self.span(),
                format!("expected `from`, found {}", describe(self.peek())),
                FORM,
            );
        }
        let file = self.string("the name of a file in quotes")?;
        Ok(Import { names, file, span: start.to(self.prev_span()), from: 0 })
    }

    /// After the word `fn`.
    fn func(&mut self) -> Result<Func> {
        let start = self.toks[self.pos - 1].1;
        let name = self.new_name("a function name")?;
        self.need("(")?;
        let mut params = Vec::new();
        while !self.sym(")") {
            let name = self.new_name("a parameter name")?;
            self.need(":")?;
            params.push((name, self.shape()?));
            if !self.sym(",") {
                self.need(")")?;
                break;
            }
        }
        let ret = if self.sym("->") { Some(self.shape()?) } else { None };
        let body = self.block()?;
        Ok(Func { span: start.to(self.toks[self.pos - 1].1), name, params, ret, body })
    }

    fn block(&mut self) -> Result<Block> {
        self.inside(Self::statements)
    }

    fn statements(&mut self) -> Result<Block> {
        self.need("{")?;
        let mut out = Vec::new();
        loop {
            self.newlines();
            if self.sym("}") {
                return Ok(out);
            }
            if *self.peek() == Tok::Eof {
                return self.expected("`}`");
            }
            out.push(self.stmt()?);
            self.end_of_stmt()?;
        }
    }

    fn stmt(&mut self) -> Result<Stmt> {
        let start = self.span();
        let kind = if self.word("let") {
            let mutable = self.word("mut");
            let name = self.new_name("a variable name")?;
            self.need("=")?;
            self.newlines();
            StmtKind::Let { name, mutable, value: self.expr()? }
        } else if self.word("while") {
            StmtKind::While { cond: self.expr()?, body: self.block()? }
        } else if self.word("for") {
            let var = self.new_name("a variable name")?;
            if !self.word("in") {
                return self.expected("`in`");
            }
            let from = self.expr()?;
            self.need("..")?;
            StmtKind::For { var, from, to: self.expr()?, body: self.block()? }
        } else if self.word("break") {
            StmtKind::Break
        } else if self.word("continue") {
            StmtKind::Continue
        } else if self.word("return") {
            let bare = matches!(self.peek(), Tok::Newline | Tok::Eof | Tok::Sym("}"));
            StmtKind::Return(if bare { None } else { Some(self.expr()?) })
        } else if self.word("assert") {
            StmtKind::Assert(self.expr()?)
        } else if self.is_word("import") {
            return err(start, "an `import` can only be at the top level");
        } else if self.is_word("fn") || self.is_word("test") {
            return err(start, "functions and tests can only be defined at the top level");
        } else {
            let e = self.expr()?;
            match e.kind {
                ExprKind::Name(ref text) if self.sym("=") => {
                    self.newlines();
                    let name = Name { text: text.clone(), span: e.span };
                    StmtKind::Assign { name, value: self.expr()? }
                }
                _ => StmtKind::Expr(e),
            }
        };
        Ok(Stmt { kind, span: start.to(self.prev_span()) })
    }

    fn expr(&mut self) -> Result<Expr> {
        let source = self.binary(0)?;
        if !self.sym_on_next_line("|>") {
            return Ok(source);
        }
        let mut source = source;
        let mut steps = Vec::new();
        loop {
            self.newlines();
            if let Some(name) = self.own_step() {
                // `t |> f(x)` is another way to write `f(t, x)`.
                if !steps.is_empty() {
                    let span = source.span.to(steps.last().map_or(source.span, |s: &Step| s.span));
                    let steps = std::mem::take(&mut steps);
                    source = Expr { kind: ExprKind::Pipe(Box::new(source), steps), span };
                }
                let mut args = vec![source];
                if self.sym("(") {
                    args.extend(self.args()?);
                }
                let span = name.span.to(self.prev_span());
                source = Expr { kind: ExprKind::Call(name, args), span };
                self.taller()?;
            } else {
                self.step(&mut steps)?;
            }
            if !self.sym_on_next_line("|>") {
                break;
            }
        }
        if steps.is_empty() {
            return Ok(source);
        }
        let span = source.span.to(self.prev_span());
        Ok(Expr { kind: ExprKind::Pipe(Box::new(source), steps), span })
    }

    /// The arguments of a call, after the `(`.
    fn args(&mut self) -> Result<Vec<Expr>> {
        let mut args = Vec::new();
        while !self.sym(")") {
            args.push(self.expr()?);
            if !self.sym(",") {
                self.need(")")?;
                break;
            }
        }
        Ok(args)
    }

    /// The name of a function of the script, if that is the next step.
    fn own_step(&mut self) -> Option<Name> {
        let Tok::Ident(name) = self.peek() else { return None };
        if STEPS.contains(&name.as_str()) || !self.funcs.contains(name) {
            return None;
        }
        let name = Name { text: name.clone(), span: self.span() };
        self.pos += 1;
        Some(name)
    }

    /// Reads a step. One that is short for several gives all of them.
    fn step(&mut self, steps: &mut Vec<Step>) -> Result<()> {
        let start = self.span();
        let mut after = Vec::new();
        let verb = match self.next() {
            Tok::Ident(s) => s,
            other => {
                return err(
                    start,
                    format!("expected a step such as `where`, found {}", describe(&other)),
                );
            }
        };
        let kind = match verb.as_str() {
            "where" => StepKind::Where(self.binary(0)?),
            "derive" => StepKind::Derive(self.list(|p| {
                let name = p.name("a new column name")?;
                p.need("=")?;
                Ok((name, p.binary(0)?))
            })?),
            "select" => StepKind::Select(self.names("a column name")?),
            "drop" if self.word("missing") => StepKind::DropMissing(match self.peek() {
                Tok::Ident(_) | Tok::Quoted(_) => self.names("a column name")?,
                _ => Vec::new(),
            }),
            "drop" => StepKind::Drop(self.names("a column name")?),
            "rename" => StepKind::Rename(self.list(|p| {
                let new = p.name("the new name")?;
                p.need("=")?;
                Ok((new, p.name("the current column name")?))
            })?),
            "units" => StepKind::Units(self.list(|p| {
                let name = p.name("a column name")?;
                p.need(":")?;
                Ok((name, p.unit(true)?))
            })?),
            "sort" => StepKind::Sort(self.list(|p| {
                let descending = p.sym("-");
                Ok((p.name("a column name")?, descending))
            })?),
            "distinct" => StepKind::Distinct(match self.peek() {
                Tok::Ident(_) | Tok::Quoted(_) => self.names("a column name")?,
                _ => Vec::new(),
            }),
            "take" => StepKind::Take(self.binary(0)?),
            "group" => {
                let keys = self.names("a column name")?;
                let aggs = self.summary(&keys, &mut after)?;
                StepKind::Group(keys, aggs)
            }
            "summarize" => StepKind::Group(Vec::new(), self.summary(&[], &mut after)?),
            "window" => {
                let keys = match self.peek() {
                    Tok::Sym("{") => Vec::new(),
                    _ => self.names("a column name")?,
                };
                StepKind::Window(keys, self.aggs()?)
            }
            "pivot" => {
                let rows = self.names_before("by")?;
                let by = self.name("a column name")?;
                let values = match self.word("in") {
                    false => None,
                    true => {
                        self.need("[")?;
                        let mut values = Vec::new();
                        while !self.sym("]") {
                            values.push(self.unary()?);
                            if !self.sym(",") {
                                self.need("]")?;
                                break;
                            }
                        }
                        Some(values)
                    }
                };
                self.need("{")?;
                self.newlines();
                let agg = self.agg()?;
                self.newlines();
                self.need("}")?;
                StepKind::Pivot(rows, by, values, agg)
            }
            "unpivot" => {
                let columns = self.names_before("to")?;
                let name = self.name("a name for the column of names")?;
                self.need(",")?;
                StepKind::Unpivot(columns, name, self.name("a name for the column of values")?)
            }
            "complete" => {
                let column = self.name("a column name")?;
                if !self.word("every") {
                    return self.expected("`every`, as in `complete day every day`");
                }
                let unit = self.name("a unit of time")?;
                let Some((_, every)) = gaps::EVERY.iter().find(|e| e.0 == unit.text) else {
                    let names: Vec<&str> = gaps::EVERY.iter().map(|e| e.0).collect();
                    return err_help(
                        unit.span,
                        format!("`complete` does not know `{}`", unit.text),
                        format!("it can be {}", names.join(", ")),
                    );
                };
                let ends = match self.word("from") {
                    false => None,
                    true => {
                        let from = self.binary(0)?;
                        if !self.word("to") {
                            return self.expected("`to`");
                        }
                        Some((from, self.binary(0)?))
                    }
                };
                let by = if self.word("by") { self.names("a column name")? } else { Vec::new() };
                StepKind::Complete(column, *every, by, ends)
            }
            "compute" => StepKind::Compute(self.agg()?),
            "join" | "left_join" => {
                let table = self.name("a table name")?;
                if !self.word("on") {
                    return self.expected("`on`");
                }
                let kind = if verb == "join" { JoinKind::Inner } else { JoinKind::Left };
                let mut how = Matching::default();
                // A column can be called `latest` too.
                let latest = |p: &mut Self| {
                    let next = p.toks.get(p.pos + 1).map(|t| &t.0);
                    let named = match next {
                        Some(Tok::Ident(w)) => w != "expect",
                        Some(Tok::Quoted(_)) => true,
                        _ => false,
                    };
                    named && p.word("latest")
                };
                let mut names = Vec::new();
                loop {
                    if latest(self) {
                        how.latest = true;
                    }
                    names.push(self.name("a column name")?);
                    if !self.sym(",") {
                        break;
                    }
                    if how.latest {
                        return err_help(
                            self.prev_span(),
                            "the `latest` key has to come last",
                            "first the keys that are equal, such as `on currency, latest day`",
                        );
                    }
                    self.newlines();
                }
                if self.word("expect") {
                    how.promise = self.promise()?;
                }
                self.only_names(&names)?;
                StepKind::Join(kind, table, names, how)
            }
            "expect" => {
                let rules = self.list(Self::rule)?;
                let file = match self.word("else") {
                    true if !self.word("save") => return self.expected("`save`"),
                    true => Some(self.string("a file name in quotes")?),
                    false => None,
                };
                StepKind::Expect(rules, file)
            }
            "correlate" => StepKind::Stat(Stat::Correlate, self.names("a column name")?),
            "covariance" => StepKind::Stat(Stat::Covariance, self.names("a column name")?),
            "describe" => {
                let all = matches!(self.peek(), Tok::Newline | Tok::Eof | Tok::Sym(_));
                let names = if all { Vec::new() } else { self.names("a column name")? };
                StepKind::Stat(Stat::Describe, names)
            }
            "regress" | "compare" => {
                let (stat, link) = match verb.as_str() {
                    "regress" => (Stat::Regress, "on"),
                    _ => (Stat::Compare, "by"),
                };
                let mut names = vec![self.name("a column name")?];
                let mut stat = stat;
                if stat == Stat::Compare && self.word("to") {
                    let minus = self.sym("-");
                    stat = match *self.peek() {
                        Tok::Int(v) => Stat::Against(v as f64),
                        Tok::Float(v) => Stat::Against(v),
                        _ if minus => return self.expected("a number"),
                        _ => Stat::Paired,
                    };
                    if let Stat::Against(v) = &mut stat {
                        self.pos += 1;
                        *v = if minus { -*v } else { *v };
                        steps.push(Step {
                            kind: StepKind::Stat(stat, names),
                            span: start.to(self.prev_span()),
                        });
                        return Ok(());
                    }
                } else if !self.word(link) {
                    return self.expected(match stat {
                        Stat::Compare => "`by` and a group, or `to` and a number or another column",
                        _ => "`on`",
                    });
                }
                match stat {
                    Stat::Regress => names.extend(self.names("a column name")?),
                    _ => names.push(self.name("a column name")?),
                }
                StepKind::Stat(stat, names)
            }
            "bars" | "boxes" | "histogram" | "plot" => {
                let chart = match verb.as_str() {
                    "bars" => Chart::Bars,
                    "boxes" => Chart::Boxes,
                    "histogram" => Chart::Histogram,
                    _ => Chart::Plot,
                };
                let mut names = vec![self.name("a column name")?];
                if chart != Chart::Histogram {
                    if !self.word("by") {
                        return self.expected("`by`");
                    }
                    names.push(self.name("a column name")?);
                }
                let file = match self.word("to") {
                    true => Some(self.string("a file name in quotes")?),
                    false => None,
                };
                StepKind::Chart(chart, names, file)
            }
            "show" => StepKind::Show,
            "save" => StepKind::Save(self.string("a file name in quotes")?),
            other => {
                let help = match (hints::step(other), closest(other, STEPS.iter().copied())) {
                    (Some(hint), _) => hint.to_string(),
                    (None, Some(s)) => format!("did you mean `{s}`?"),
                    (None, None) => format!("the steps are {}", STEPS.join(", ")),
                };
                return err_help(start, format!("there is no step `{other}`"), help);
            }
        };
        let span = start.to(self.prev_span());
        steps.extend([kind].into_iter().chain(after).map(|kind| Step { kind, span }));
        Ok(())
    }

    /// `price > 0`, `order is unique` or `(city, day) is unique`
    fn rule(&mut self) -> Result<Rule> {
        let (start, at) = (self.span(), self.pos);
        let names = match self.sym("(") {
            false => self.name("").map(|n| vec![n]),
            true => self.list(|p| p.name("")).and_then(|n| self.need(")").map(|_| n)),
        };
        let after = self.pos;
        let kind = match names {
            Ok(names) if self.word("is") && self.word("unique") => RuleKind::Unique(names),
            Ok(names) if self.pos == after && self.is_in_table() => {
                self.pos += 1;
                let table = self.name("a table name")?;
                let next = self.span();
                if self.word("and") || self.word("or") {
                    return err_help(
                        next,
                        "a rule about another table stands alone",
                        "put a comma between two rules that both have to be true",
                    );
                }
                RuleKind::In(names, table)
            }
            _ => {
                self.pos = at;
                RuleKind::True(self.binary(0)?)
            }
        };
        Ok(Rule { kind, span: start.to(self.prev_span()) })
    }

    /// Whether `in` and the name of a table come next. Values to choose from are in brackets.
    fn is_in_table(&self) -> bool {
        let is_in = matches!(self.peek(), Tok::Ident(w) if w == "in");
        let next = self.toks.get(self.pos + 1).map(|t| &t.0);
        is_in && matches!(next, Some(Tok::Ident(_) | Tok::Quoted(_)))
    }

    /// What follows `expect` after a join.
    fn promise(&mut self) -> Result<Promise> {
        let side = |p: &mut Self| match p.word("one") {
            true => Ok(true),
            false if p.word("many") => Ok(false),
            false => p.expected("`one`, `one to one`, `one to many` or `many to one`"),
        };
        let start = self.span();
        let left = side(self)?;
        if !self.word("to") {
            return match left {
                true => Ok(Promise { finds_one: true, finds_any: true, found_once: false }),
                false => self.expected("`to one`"),
            };
        }
        let right = side(self)?;
        if !left && !right {
            return err_help(
                start.to(self.prev_span()),
                "`many to many` is true of every join",
                "leave it out",
            );
        }
        Ok(Promise { finds_one: right, found_once: left, finds_any: false })
    }

    /// The columns of a `group`. One like `sum(a) / sum(b)` is calculated from aggregates that get
    /// a column for themselves, which `after` uses and removes.
    fn summary(&mut self, keys: &[Name], after: &mut Vec<StepKind>) -> Result<Vec<(Name, Agg)>> {
        let mut names = keys.to_vec();
        let (mut aggs, mut made) = (Vec::new(), Vec::new());
        self.columns(|p, name| {
            if let Some(old) = names.iter().find(|n| n.text == name.text) {
                return err(name.span, format!("there already is a column `{}`", old.text));
            }
            names.push(name.clone());
            let (pos, height) = (p.pos, p.height);
            let value = p.binary(0);
            let parts = value.as_ref().map_or(Vec::new(), |e| {
                let mut parts = Vec::new();
                aggregates_in(e, &mut parts);
                parts
            });
            let single = match &value {
                Ok(Expr { kind: ExprKind::Call(..), span }) => match &parts[..] {
                    [] => true,
                    [one, ..] => one.span == *span,
                },
                Ok(_) => false,
                Err(_) => true,
            };
            if single {
                (p.pos, p.height) = (pos, height);
                aggs.push((name, p.agg()?));
                // Without a mistake in the aggregate, it is one after it.
                value?;
                return Ok(());
            }
            let mut value = value?;
            if parts.is_empty() {
                return err_help(
                    value.span,
                    "this does not summarize anything",
                    "use an aggregate, such as `sum(price)` or `count()`",
                );
            }
            for agg in parts {
                let text = format!("{}: {}", name.text, aggs.len() + 1);
                let own = Name { text, span: agg.span };
                replace(&mut value, agg.span, &own.text);
                aggs.push((own, agg));
            }
            made.push((name, value));
            Ok(())
        })?;
        if !made.is_empty() {
            after.push(StepKind::Derive(made));
            after.push(StepKind::Select(names));
        }
        Ok(aggs)
    }

    fn aggs(&mut self) -> Result<Vec<(Name, Agg)>> {
        let mut out = Vec::new();
        self.columns(|p, name| {
            out.push((name, p.agg()?));
            Ok(())
        })?;
        Ok(out)
    }

    /// The part in braces of `group` and `window`. `each` reads what is after a `name =`.
    fn columns(&mut self, mut each: impl FnMut(&mut Self, Name) -> Result<()>) -> Result<()> {
        self.need("{")?;
        let mut empty = true;
        loop {
            while self.sym(",") || *self.peek() == Tok::Newline {
                self.newlines();
            }
            if self.sym("}") {
                break;
            }
            let name = self.name("a new column name")?;
            self.need("=")?;
            each(self, name)?;
            empty = false;
            if !matches!(self.peek(), Tok::Sym("," | "}") | Tok::Newline) {
                return err_help(
                    self.span(),
                    format!("expected the end of this column, found {}", describe(self.peek())),
                    "one call is enough here; calculate with it in a following `|> derive` step",
                );
            }
        }
        if empty {
            return err_help(
                self.prev_span(),
                "this summary is empty",
                "add at least one line such as `n = count()`",
            );
        }
        Ok(())
    }

    fn agg(&mut self) -> Result<Agg> {
        let func = self.name("an aggregate such as `count()`")?;
        self.need("(")?;
        let (mut arg, mut rows) = (None, None);
        if !self.sym(")") {
            arg = Some(self.binary(0)?);
            if self.sym(",") {
                rows = Some(self.binary(0)?);
            }
            self.need(")")?;
        }
        let span = func.span.to(self.prev_span());
        Ok(Agg { func, arg, rows, span })
    }

    fn op(&self, level: u8) -> Option<Op> {
        Some(match (level, self.peek()) {
            (0, Tok::Ident(s)) if s == "or" => Op::Or,
            (1, Tok::Ident(s)) if s == "and" => Op::And,
            (3, Tok::Sym("==")) => Op::Eq,
            (3, Tok::Sym("!=")) => Op::Ne,
            (3, Tok::Sym("<")) => Op::Lt,
            (3, Tok::Sym("<=")) => Op::Le,
            (3, Tok::Sym(">")) => Op::Gt,
            (3, Tok::Sym(">=")) => Op::Ge,
            (5, Tok::Sym("+")) => Op::Add,
            (5, Tok::Sym("-")) => Op::Sub,
            (6, Tok::Sym("*")) => Op::Mul,
            (6, Tok::Sym("/")) => Op::Div,
            (6, Tok::Sym("//")) => Op::IntDiv,
            (6, Tok::Sym("%")) => Op::Rem,
            _ => return None,
        })
    }

    fn membership(&self) -> Option<bool> {
        if self.is_word("in") {
            Some(false)
        } else if self.is_word("not")
            && matches!(self.toks.get(self.pos + 1), Some((Tok::Ident(s), _)) if s == "in")
        {
            Some(true)
        } else {
            None
        }
    }

    /// Levels, loosest first: or, and, not, comparison, ??, + -, * / // %.
    fn binary(&mut self, level: u8) -> Result<Expr> {
        if level == 0 {
            return self.inside(|p| p.level(0));
        }
        let before = std::mem::take(&mut self.height);
        let e = self.level(level)?;
        self.height = self.height.max(before);
        Ok(e)
    }

    fn level(&mut self, level: u8) -> Result<Expr> {
        let start = self.span();
        if level == 2 {
            if self.word("not") {
                let e = self.inside(|p| p.binary(2))?;
                let span = start.to(e.span);
                return Ok(Expr { kind: ExprKind::Not(Box::new(e)), span });
            }
            return self.binary(3);
        }
        if level == 7 {
            return self.unary();
        }
        let mut left = self.binary(level + 1)?;
        if level == 4 {
            while self.sym("??") {
                self.newlines();
                let right = self.binary(5)?;
                let span = left.span.to(right.span);
                left = Expr { kind: ExprKind::Default(Box::new(left), Box::new(right)), span };
                self.taller()?;
            }
            return Ok(left);
        }
        if level == 3 && self.word("is") {
            let not = self.word("not");
            if !self.word("missing") {
                return self.expected("`missing`");
            }
            let span = left.span.to(self.prev_span());
            return Ok(Expr { kind: ExprKind::IsMissing(Box::new(left), not), span });
        }
        if level == 3
            && let Some(not) = self.membership()
        {
            let op_span = self.span();
            self.pos += if not { 2 } else { 1 };
            self.newlines();
            self.need("[")?;
            let mut items = Vec::new();
            while !self.sym("]") {
                items.push(self.binary(0)?);
                if !self.sym(",") {
                    self.need("]")?;
                    break;
                }
            }
            if self.op(3).is_some() || self.membership().is_some() {
                return err_help(
                    op_span.to(self.span()),
                    "comparisons cannot be chained",
                    "join the comparisons with `and`",
                );
            }
            let span = left.span.to(self.prev_span());
            return Ok(Expr { kind: ExprKind::InList(Box::new(left), items, not), span });
        }
        while let Some(op) = self.op(level) {
            let op_span = self.span();
            self.pos += 1;
            self.newlines();
            let right = self.binary(level + 1)?;
            let span = left.span.to(right.span);
            left = Expr { kind: ExprKind::Bin(op, Box::new(left), Box::new(right)), span };
            self.taller()?;
            if level == 3 {
                if self.op(3).is_some() || self.membership().is_some() {
                    return err_help(
                        op_span.to(self.span()),
                        "comparisons cannot be chained",
                        "write `a < b and b < c`",
                    );
                }
                break;
            }
        }
        Ok(left)
    }

    fn unary(&mut self) -> Result<Expr> {
        let start = self.span();
        if self.sym("-") {
            let e = self.inside(Self::unary)?;
            let span = start.to(e.span);
            let kind = match e.kind {
                ExprKind::Int(v) => ExprKind::Int(-v),
                ExprKind::Float(v) => ExprKind::Float(-v),
                _ => ExprKind::Neg(Box::new(e)),
            };
            return Ok(Expr { kind, span });
        }
        let mut e = self.primary()?;
        while self.word("as") {
            let unit = match self.word("number") {
                true => Unit::NONE,
                false => self.unit(false).map_err(|mut e| {
                    if let Some(help) = e.help.as_mut().filter(|h| h.contains("make it with")) {
                        *help += ". To name a column, write the name first: `total = price * 2`";
                    }
                    e
                })?,
            };
            e = Expr { span: start.to(self.prev_span()), kind: ExprKind::As(Box::new(e), unit) };
            self.taller()?;
        }
        Ok(e)
    }

    fn primary(&mut self) -> Result<Expr> {
        let start = self.span();
        let kind = match self.peek().clone() {
            Tok::Int(v) => {
                self.pos += 1;
                ExprKind::Int(v)
            }
            Tok::Float(v) => {
                self.pos += 1;
                ExprKind::Float(v)
            }
            Tok::Str(s) => {
                self.pos += 1;
                ExprKind::Str(s)
            }
            Tok::Date(v) => {
                self.pos += 1;
                ExprKind::Date(v)
            }
            Tok::Time(v) => {
                self.pos += 1;
                ExprKind::Time(v)
            }
            Tok::Sym("(") => {
                self.pos += 1;
                let e = self.expr()?;
                self.need(")")?;
                return Ok(Expr { kind: e.kind, span: start.to(self.prev_span()) });
            }
            Tok::Ident(w) => match w.as_str() {
                "true" | "false" => {
                    self.pos += 1;
                    ExprKind::Bool(w == "true")
                }
                "missing" => {
                    self.pos += 1;
                    ExprKind::Missing
                }
                "if" => {
                    self.pos += 1;
                    self.if_rest()?
                }
                "load" => {
                    self.pos += 1;
                    let file = self.string("a file name in quotes")?;
                    let part = if self.word("sheet") {
                        Part::Sheet(self.string("the name of a sheet in quotes")?)
                    } else if self.word("table") {
                        Part::Table(self.string("the name of a table in quotes")?)
                    } else if self.word("query") {
                        Part::Query(self.string("SQL in quotes")?)
                    } else if self.word("encoding") {
                        let at = self.span();
                        let name = self.string("the name of an encoding in quotes")?;
                        if let Some(help) = encoding::problem(&name) {
                            return err_help(
                                at,
                                format!("there is no encoding {}", quote(&name)),
                                help,
                            );
                        }
                        Part::Encoding(name)
                    } else {
                        Part::Only
                    };
                    let types = match self.word("with") {
                        false => Vec::new(),
                        true => {
                            self.newlines();
                            self.list(|p| {
                                let name = p.name("a column name")?;
                                p.need(":")?;
                                let at = p.span();
                                let ty = p.ty()?;
                                if ty.unit != Unit::NONE {
                                    return err_help(
                                        at.to(p.prev_span()),
                                        "a file has no units",
                                        format!(
                                            "give them in a step: `|> units {}: {}`",
                                            name.text, ty.unit
                                        ),
                                    );
                                }
                                let at = p.span();
                                let form = match p.peek().clone() {
                                    Tok::Str(text) => {
                                        p.pos += 1;
                                        let form = Form::new(&text, ty.base);
                                        Some(form.or_else(|(message, help)| {
                                            err_help(at, message, help)
                                        })?)
                                    }
                                    _ => None,
                                };
                                Ok((name, ty, form))
                            })?
                        }
                    };
                    ExprKind::Load(file, part, types)
                }
                "table" => {
                    self.pos += 1;
                    self.table()?
                }
                _ => return self.name_or_call(),
            },
            Tok::Quoted(_) => return self.name_or_call(),
            _ => return self.expected("a value"),
        };
        Ok(Expr { kind, span: start.to(self.prev_span()) })
    }

    fn name_or_call(&mut self) -> Result<Expr> {
        let name = self.name("a value")?;
        let span = name.span;
        if !self.sym("(") {
            return Ok(Expr { kind: ExprKind::Name(name.text), span });
        }
        let args = self.args()?;
        Ok(Expr { kind: ExprKind::Call(name, args), span: span.to(self.prev_span()) })
    }

    fn if_rest(&mut self) -> Result<ExprKind> {
        let cond = Box::new(self.expr()?);
        let then = self.block()?;
        let back = self.pos;
        self.newlines();
        if !self.word("else") {
            self.pos = back;
            return Ok(ExprKind::If(cond, then, None));
        }
        let start = self.span();
        let other = if self.word("if") {
            let kind = self.inside(Self::if_rest)?;
            let span = start.to(self.prev_span());
            vec![Stmt { kind: StmtKind::Expr(Expr { kind, span }), span }]
        } else {
            self.block()?
        };
        Ok(ExprKind::If(cond, then, Some(other)))
    }

    fn table(&mut self) -> Result<ExprKind> {
        self.need("{")?;
        let mut cols = Vec::new();
        loop {
            while self.sym(",") || *self.peek() == Tok::Newline {
                self.newlines();
            }
            if self.sym("}") {
                return Ok(ExprKind::Table(cols));
            }
            let name = self.name("a column name")?;
            self.need("=")?;
            self.need("[")?;
            let mut cells = Vec::new();
            while !self.sym("]") {
                cells.push(self.unary()?);
                if !self.sym(",") {
                    self.need("]")?;
                    break;
                }
            }
            cols.push((name, cells));
        }
    }
}
