//! The Quartile language. `run` is the whole way from a script to its output.

pub mod aggregates;
#[cfg(not(target_arch = "wasm32"))]
mod ahead;
#[cfg(not(target_arch = "wasm32"))]
mod anywhere;
mod ast;
#[cfg(not(target_arch = "wasm32"))]
mod cell;
mod cells;
mod chart;
mod check;
// The web page does not use it yet.
#[cfg(not(target_arch = "wasm32"))]
mod codegen;
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
mod column;
mod complete;
mod csv;
#[cfg(not(target_arch = "wasm32"))]
mod database;
mod date;
mod diag;
#[cfg(not(target_arch = "wasm32"))]
mod diff;
#[cfg(not(target_arch = "wasm32"))]
mod disk;
mod encoding;
mod engine;
mod errors;
#[cfg(not(target_arch = "wasm32"))]
mod excel;
mod expect;
mod explain;
mod few;
mod files;
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
mod fix;
mod fmt;
mod forms;
pub mod functions;
mod gaps;
mod hints;
pub mod host;
pub mod import;
mod inspect;
mod interpret;
mod json;
#[cfg(not(target_arch = "wasm32"))]
pub mod jupyter;
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub mod kept;
mod keys;
#[cfg(not(target_arch = "wasm32"))]
mod pairs;
// The interpreter does not need everything the compiler does.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
mod ir;
mod large;
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
mod later;
mod lexer;
#[cfg(not(target_arch = "wasm32"))]
mod lint;
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
mod loose;
mod many;
#[cfg(not(target_arch = "wasm32"))]
pub mod memory;
#[cfg(not(target_arch = "wasm32"))]
mod names;
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
mod page;
#[cfg(not(target_arch = "wasm32"))]
mod pages;
pub mod parallel;
mod parser;
mod pattern;
mod pivot;
#[cfg(not(target_arch = "wasm32"))]
mod postgres;
#[cfg(not(target_arch = "wasm32"))]
mod pq;
#[cfg(not(target_arch = "wasm32"))]
pub mod profile;
mod ranks;
mod runtime;
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
mod schema;
#[cfg(not(target_arch = "wasm32"))]
mod session;
mod sieve;
mod skip;
mod sort;
mod stats;
mod table;
mod text;
pub mod typed;
mod types;
pub mod units;
#[cfg(not(target_arch = "wasm32"))]
mod web;
pub mod window;
mod zone;

use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Run,
    Check,
    Test,
}

pub use files::is_address;

pub struct Options {
    pub mode: Mode,
    /// Show how many rows every step kept.
    pub trace: bool,
    /// Tell for every rule how many rows were looked at, and whether they were fine.
    pub rules: bool,
    /// Run without making machine code.
    pub interpret: bool,
    /// Names for tables in files, as if the script started with
    /// `let name = load "file"`.
    pub tables: Vec<(String, String)>,
    /// Where to save the table of a pipeline at the end of the script.
    pub result: Option<String>,
    /// The name and content of a schema file. Checks and tests use it instead
    /// of the data; a run stops if the data is different.
    pub schema: Option<(String, String)>,
}

impl Options {
    /// The schema file. An error in it is already printed.
    fn described(&self) -> std::result::Result<Option<Vec<schema::Described>>, Failed> {
        let Some((name, text)) = &self.schema else { return Ok(None) };
        schema::parse(text).map(Some).map_err(|e| {
            host::note(&e.render(name, text));
            Failed
        })
    }
}

/// Adds what the options say to a script.
fn extend(program: &mut ast::Program, options: &Options) {
    use ast::*;
    let span = diag::Span::default();
    let load = |(name, file): &(String, String)| Stmt {
        kind: StmtKind::Let {
            name: Name { text: name.clone(), span },
            mutable: false,
            value: Expr { kind: ExprKind::Load(file.clone(), Part::Only, Vec::new()), span },
        },
        span,
    };
    if let (Some(file), Some(Stmt { kind: StmtKind::Expr(e), .. })) =
        (&options.result, program.main.last_mut())
    {
        let save = Step { kind: StepKind::Save(file.clone()), span: e.span };
        match &mut e.kind {
            ExprKind::Pipe(_, steps) => {
                let last = steps.last().unwrap();
                if !matches!(
                    last.kind,
                    StepKind::Show | StepKind::Save(_) | StepKind::Chart(..) | StepKind::Compute(_)
                ) {
                    steps.push(Step { span: last.span, ..save });
                }
            }
            ExprKind::Call(name, _)
                if program
                    .funcs
                    .iter()
                    .any(|f| f.name.text == name.text && f.ret == Some(Shape::Table)) =>
            {
                e.kind = ExprKind::Pipe(Box::new(e.clone()), vec![save]);
            }
            _ => {}
        }
    }
    program.main.splice(0..0, options.tables.iter().map(load));
}

/// Prints what is in a data file and what looks wrong with it. `name` is that of a sheet or a
/// table in it. Returns whether it could be read.
pub fn inspect(file: &Path, name: Option<&str>) -> bool {
    match files::read(file, &files::part(file, name)) {
        Ok(table) => {
            let table = large::whole(&Arc::new(table));
            host::print(&inspect::report(&file.display().to_string(), &table))
        }
        Err(e) => {
            host::note(&format!("{}{e}\n", errors::head(&e)));
            return false;
        }
    }
    true
}

/// The names of files in a script, as they are written there.
#[derive(Default)]
pub struct Uses {
    pub loads: Vec<String>,
    /// The files that functions come from.
    pub imports: Vec<String>,
    /// From `save`, and from charts.
    pub saves: Vec<String>,
}

/// Which files a script uses. Addresses are left out. An unfinished script gives what it can.
pub fn files_in(src: &str) -> Uses {
    use lexer::Tok;
    let mut uses = Uses::default();
    // A mistake in one line does not hide the other lines.
    for line in src.lines() {
        for pair in lexer::lex(line).unwrap_or_default().windows(2) {
            let (Tok::Ident(word), Tok::Str(file)) = (&pair[0].0, &pair[1].0) else { continue };
            match word.as_str() {
                "from" => uses.imports.push(file.clone()),
                "load" if !is_address(file) => uses.loads.push(file.clone()),
                "save" | "to" => uses.saves.push(file.clone()),
                _ => {}
            }
        }
    }
    uses
}

/// The files that a name in `load` stands for, such as `sales-*.csv`.
pub fn files_that_fit(path: &Path) -> Vec<PathBuf> {
    match many::is_pattern(path) {
        true => many::find(path),
        false => vec![path.to_path_buf()],
    }
}

/// A script that `fix` made.
pub struct Fixed {
    pub script: String,
    /// How many findings have steps that are switched on, and how many wait for a decision.
    pub on: usize,
    pub ask: usize,
}

/// Writes a script that cleans a data file. `load` is how the script names the file, and `to` is
/// the file that it makes.
pub fn fix(
    file: &Path,
    name: Option<&str>,
    load: &str,
    to: &str,
) -> std::result::Result<Fixed, Failed> {
    let part = files::part(file, name);
    match files::read(file, &part) {
        Ok(table) => {
            let found = inspect::findings(&large::whole(&Arc::new(table)));
            let made = fix::script(&file.display().to_string(), load, &part, to, found);
            Ok(Fixed { script: made.text, on: made.on, ask: made.ask })
        }
        Err(e) => {
            host::note(&format!("{}{e}\n", errors::head(&e)));
            Err(Failed)
        }
    }
}

/// Prints what changed from one file to another. `name` is that of a sheet or a table, in each
/// file that can have several. Returns whether they are the same.
#[cfg(not(target_arch = "wasm32"))]
pub fn diff(
    old: &str,
    new: &str,
    name: Option<&str>,
    by: Option<&str>,
) -> std::result::Result<bool, Failed> {
    let part = |file: &str| match files::has_parts(Path::new(file)) {
        true => files::part(Path::new(file), name),
        false => ast::Part::Only,
    };
    let read = |file: &str| match files::read(Path::new(file), &part(file)) {
        Ok(table) => Ok(large::whole(&Arc::new(table))),
        Err(e) => Err(format!("cannot read {file}: {e}")),
    };
    let report = read(old).and_then(|o| {
        let n = read(new)?;
        diff::report([old, new], &o, &n, by)
    });
    match report {
        Ok(report) => {
            host::print(&report.text);
            Ok(report.same)
        }
        Err(e) => {
            host::note(&format!("{}{e}\n", errors::head(&e)));
            Err(Failed)
        }
    }
}

/// Something went wrong, and the error is already printed.
#[derive(Debug)]
pub struct Failed;

/// Runs a script and makes an HTML page of what it shows. The page is `None` if
/// the script shows nothing.
#[cfg(not(target_arch = "wasm32"))]
pub fn report(
    file: &str,
    src: &str,
    dir: &Path,
    options: Options,
    with_script: bool,
) -> Result<Option<String>, Failed> {
    page::start();
    if !run(file, src, dir, options) {
        return Err(Failed);
    }
    let name = Path::new(file).file_stem().unwrap_or_default().to_string_lossy();
    Ok(page::finish(&name, with_script.then_some(src), &date::today()))
}

/// Checks a script with its data, and describes the files it loads. The error
/// is already printed if there is none.
pub fn describe(file: &str, src: &str, dir: &Path) -> Option<String> {
    let checked = import::read(file, src, dir).and_then(|w| {
        check::check(&w.program, &w.src, dir, None, true, true).map_err(|e| w.explain(&e))
    });
    match checked {
        Ok(m) => Some(schema::write(&m.loads, &m.tables, &m.values)),
        Err(e) => {
            host::note(&e);
            None
        }
    }
}

/// Tells where a column that a script makes comes from, or all that it shows and saves.
pub fn explain(file: &str, src: &str, dir: &Path, options: Options, column: Option<&str>) -> bool {
    let Ok(described) = options.described() else { return false };
    let done = import::read(file, src, dir).and_then(|mut w| {
        extend(&mut w.program, &options);
        let stories = check::stories(&w.program, &w.src, dir, described.as_deref());
        let stories = stories.map_err(|e| w.explain(&e))?;
        match column {
            Some(name) => stories.of(name).map_err(|e| format!("error: {e}\n")),
            None => Ok(stories.overview()),
        }
    });
    match done {
        Ok(text) => host::print(text.trim_end_matches('\n')),
        Err(e) => {
            host::note(&e);
            return false;
        }
    }
    host::print("\n");
    true
}

/// Where the names of a script stand, as JSON, or the error that it has.
#[cfg(not(target_arch = "wasm32"))]
pub fn names(file: &str, src: &str) -> Result<String, String> {
    names::names(src).map_err(|e| e.render(file, src))
}

/// The warnings for a script, ready to print.
#[cfg(not(target_arch = "wasm32"))]
pub fn lint(file: &str, src: &str) -> Result<Vec<String>, String> {
    let found = lint::lint(src).map_err(|e| e.render(file, src))?;
    let text = |w: lint::Warning| {
        let text = w.what.render(file, src);
        format!("warning[{}]{}", w.rule, &text[text.find(": ").unwrap_or(0)..])
    };
    Ok(found.into_iter().map(text).collect())
}

/// What a kind of error means, such as `missing-value`, or the kinds that there are.
#[cfg(not(target_arch = "wasm32"))]
pub fn why(kind: &str) -> Result<String, Vec<&'static str>> {
    errors::why(kind)
}

/// Starts a message with another word than `error`.
fn without_kind(text: &str, word: &str) -> String {
    format!("{word}{}", &text[text.find(": ").unwrap_or(0)..])
}

/// The steps of pipelines: name, form and what it does.
pub fn steps() -> &'static [(&'static str, &'static str, &'static str)] {
    complete::STEPS
}

/// The files that a name such as `*.qtl` stands for, as not every shell replaces it itself.
#[cfg(not(target_arch = "wasm32"))]
pub fn named(file: &str) -> Vec<String> {
    if !many::is_pattern(Path::new(file)) {
        return vec![file.into()];
    }
    many::find(Path::new(file)).iter().map(|f| f.to_string_lossy().into_owned()).collect()
}

/// The script with the usual spaces and indents, or the error that it has, ready to print.
pub fn format(file: &str, src: &str) -> Result<String, String> {
    fmt::format(src).map_err(|e| e.render(file, src))
}

/// What can be written at the end of an unfinished script, as JSON.
pub fn complete(src: &str, dir: &Path) -> String {
    #[cfg(not(target_arch = "wasm32"))]
    web::ANY_COPY.store(true, std::sync::atomic::Ordering::Relaxed);
    complete::complete(src, dir, &[])
}

/// Checks a script and runs it or its tests. `dir` is where its files are.
/// Returns whether all went well; errors are already printed.
pub fn run(file: &str, src: &str, dir: &Path, options: Options) -> bool {
    let fine = check_and_run(file, src, dir, options);
    kept::finish();
    fine
}

fn check_and_run(file: &str, src: &str, dir: &Path, options: Options) -> bool {
    let Ok(described) = options.described() else { return false };
    let clock = host::Clock::start();
    let mut notes = Vec::new();
    let module = match import::read(file, src, dir).and_then(|mut w| {
        w.starts();
        extend(&mut w.program, &options);
        let module = check::check(
            &w.program,
            &w.src,
            dir,
            described.as_deref(),
            options.mode == Mode::Run,
            false,
        )
        .map_err(|e| w.explain(&e))?;
        if options.mode == Mode::Check {
            let found = module.joins.iter().filter_map(|j| expect::note_on(j, &module.tables));
            notes.extend(found.map(|e| without_kind(&w.explain(&e), "note")));
        }
        Ok(module)
    }) {
        Ok(m) => m,
        Err(e) => {
            host::note(&e);
            return false;
        }
    };
    let tell = |what: &str, clock: &host::Clock| {
        #[cfg(not(target_arch = "wasm32"))]
        if profile::step(vec![what.into()], clock.took()) {
            return;
        }
        if options.trace {
            host::note(&format!("{what}{}\n", clock.text()));
        }
    };
    tell("loaded the data and checked the script", &clock);
    if options.mode == Mode::Check {
        notes.iter().for_each(|n| host::note(n));
        host::print(&format!("{file} is fine\n"));
        return true;
    }

    #[cfg(not(target_arch = "wasm32"))]
    let compiled = (!options.interpret).then(|| {
        let clock = host::Clock::start();
        let compiled = codegen::compile(&module, false);
        tell("compiled to machine code", &clock);
        compiled
    });
    #[cfg(not(target_arch = "wasm32"))]
    let kernels = compiled.as_ref().map(|c| c.kernels.clone());
    #[cfg(target_arch = "wasm32")]
    let kernels = None;

    // Tests can run in any order.
    #[cfg(not(target_arch = "wasm32"))]
    let later = if options.mode == Mode::Run { ahead::find(&module) } else { Vec::new() };
    let mut engine = engine::Engine {
        #[cfg(not(target_arch = "wasm32"))]
        later,
        #[cfg(not(target_arch = "wasm32"))]
        ready: Default::default(),
        plans: Arc::new(module.plans),
        kernels,
        funcs: Arc::new(module.funcs),
        constants: module.tables,
        tables: Vec::new(),
        keys: Vec::new(),
        constant_keys: module.keys,
        trace: options.trace,
        failed_assert: None,
        kept: Vec::new(),
    };
    let engine_plans = engine.plans.clone();
    // `test` is the number of a test, or `None` for the script itself.
    let mut start = |test: Option<usize>| {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(c) = &compiled {
            test.map_or(c.main, |i| c.tests[i])(&mut engine);
            return engine.failed_assert.take();
        }
        interpret::run(&mut engine, test.map_or(&module.main, |i| &module.tests[i].1));
        engine.failed_assert.take()
    };
    if options.mode == Mode::Run && options.rules {
        expect::start_report(&engine_plans);
    }
    if options.mode == Mode::Run {
        start(None);
        #[cfg(not(target_arch = "wasm32"))]
        profile::tell();
        expect::tell();
        return true;
    }
    let mut failed = 0;
    for (i, (name, _)) in module.tests.iter().enumerate() {
        match start(Some(i)) {
            None => host::print(&format!("ok    {name}\n")),
            Some(line) => {
                failed += 1;
                let text = src.lines().nth(line - 1).unwrap_or("").trim();
                host::print(&format!("FAIL  {name}\n      line {line}: {text}\n"));
            }
        }
    }
    host::print(&format!("{} passed, {failed} failed\n", module.tests.len() - failed));
    failed == 0
}
