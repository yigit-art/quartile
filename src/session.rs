//! Cells of a notebook: each one is a script that knows the variables and
//! functions of the ones before it.
use crate::ast::Program;
use crate::cell::{self, Event};
use crate::check::{self, Given, GivenValue};
use crate::complete;
use crate::diag::{Error, Span};
use crate::engine::Engine;
use crate::ir::Type;
use crate::json::quote;
use crate::table::{Table, cell as cell_text};
use crate::{aggregates, codegen, functions, import, parser, web, window};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{Receiver, sync_channel};
use std::time::{Duration, Instant};

/// What is known after a cell.
pub struct After {
    vars: Vec<Given>,
    funcs: Vec<(String, String)>,
}

pub struct Session {
    dir: PathBuf,
    now: After,
}

/// The events of a cell.
pub struct Running {
    events: Receiver<Event>,
    /// The number of lines of the cell, and of each function from earlier ones.
    own: usize,
    others: Vec<(String, usize)>,
}

impl Iterator for Running {
    type Item = Event;

    fn next(&mut self) -> Option<Event> {
        self.events.recv().ok().map(|event| self.placed(event))
    }
}

impl Running {
    /// Gives every event to `f` until it returns false. Texts that come right
    /// after each other, within `time`, are put together.
    pub fn gather(mut self, time: Duration, mut f: impl FnMut(Event) -> bool) {
        const LONGEST: usize = 1 << 16;
        let mut next = self.next();
        while let Some(mut event) = next.take() {
            if let Event::Text(text) = &mut event {
                let end = Instant::now() + time;
                while text.len() < LONGEST {
                    let left = end.saturating_duration_since(Instant::now());
                    match self.events.recv_timeout(left) {
                        Ok(Event::Text(more)) => *text += &more,
                        Ok(other) => {
                            next = Some(self.placed(other));
                            break;
                        }
                        Err(_) => break,
                    }
                }
                if text.len() >= LONGEST {
                    // Nobody can read that fast, and what is not read yet takes memory.
                    std::thread::sleep(time / 8);
                }
            }
            if !f(event) {
                return;
            }
            next = next.or_else(|| self.next());
        }
    }

    fn placed(&self, event: Event) -> Event {
        match event {
            Event::Failed(message) => Event::Failed(self.place(message)),
            other => other,
        }
    }

    /// Lines after the end of the cell are in a function of an earlier one.
    fn place(&self, message: String) -> String {
        let Some((before, after)) = message.split_once("on line ") else { return message };
        let digits = after.len() - after.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        // This one is in a file that functions come from.
        if after[digits..].starts_with(" of ") {
            return message;
        }
        let Ok(line) = after[..digits].parse::<usize>() else { return message };
        let Some(mut line) = line.checked_sub(self.own + 1) else { return message };
        for (name, lines) in &self.others {
            if line < *lines {
                let rest = &after[digits..];
                return format!("{before}on line {} of `{name}`{rest}", line + 1);
            }
            line -= lines;
        }
        message
    }
}

impl Session {
    pub fn new(dir: PathBuf) -> Session {
        Session { dir, now: After { vars: Vec::new(), funcs: Vec::new() } }
    }

    /// Runs a cell on a thread of its own. The last event is `Failed`, or
    /// `Done` with what to hand to `finish`.
    pub fn start(&self, src: &str) -> Running {
        let (to, events) = sync_channel(1000);
        let id = cell::start(to);
        let src_lines = src.split('\n').count();
        let (src, dir) = (src.to_string(), self.dir.clone());
        let (vars, funcs) = (self.now.vars.clone(), self.now.funcs.clone());
        let work = move || {
            cell::enter(id);
            cell::send(match run(&src, &dir, vars, funcs) {
                Ok(after) => Event::Done(Box::new(after)),
                Err(message) => Event::Failed(message),
            });
        };
        std::thread::Builder::new()
            .stack_size(crate::parallel::STACK)
            .spawn(work)
            .expect("a thread");
        let own = src_lines;
        let others = self.now.funcs.iter().map(|f| (f.0.clone(), f.1.lines().count())).collect();
        Running { events, own, others }
    }

    pub fn finish(&mut self, after: After) {
        self.now = after;
    }

    /// Asks the running cell to end.
    pub fn stop() {
        cell::STOP.store(true, Relaxed);
    }

    /// What can be written at the end of an unfinished cell, as JSON.
    pub fn complete(&self, src: &str) -> String {
        let src = with(&self.now.funcs, src);
        web::ANY_COPY.store(true, Relaxed);
        let out = complete::complete(&src, &self.dir, &self.now.vars);
        web::ANY_COPY.store(false, Relaxed);
        out
    }

    /// Whether the cell could go on, such as after an open `{`.
    pub fn is_unfinished(&self, src: &str) -> bool {
        let src = src.trim_end();
        let error = parser::parse_with(src, &self.now.funcs).err();
        src.ends_with("|>") || error.is_some_and(|e| e.span.start >= src.len())
    }

    /// What a name means.
    pub fn explain(&self, name: &str) -> Option<String> {
        if let Some(var) = self.now.vars.iter().find(|v| v.name == name) {
            return Some(match &var.value {
                GivenValue::Plain(ty, raw) => {
                    format!("{name}: {ty} = {}", cell_text(ty.base, *raw))
                }
                GivenValue::Table(t) => {
                    let columns = t.schema.iter().map(|f| format!("    {}: {}", f.name, f.ty));
                    let columns: Vec<String> = columns.collect();
                    format!("{name}: table with {} rows\n{}", t.rows, columns.join("\n"))
                }
            });
        }
        if let Some((_, text)) = self.now.funcs.iter().find(|f| f.0 == name) {
            return Some(text.clone());
        }
        if let Some((_, text)) = self.now.funcs.iter().find(|f| f.0 == format!("unit {name}")) {
            return Some(text.clone());
        }
        let functions = functions::all().map(|f| (f.name, f.example.to_string(), f.about));
        let aggregates = aggregates::all().map(|a| {
            let takes = if a.name == "count" { "" } else { "column" };
            (a.name, format!("{}({takes})", a.name), a.about)
        });
        let windows = window::WINDOWS.iter().map(|w| (w.name, w.form.to_string(), w.about));
        let steps =
            complete::STEPS.iter().map(|(name, form, about)| (*name, form.to_string(), *about));
        let all = functions.chain(aggregates).chain(windows).chain(steps);
        let found = all.filter(|f| f.0 == name).map(|f| format!("{}\n    {}", f.1, f.2));
        let found: Vec<String> = found.collect();
        (!found.is_empty()).then(|| found.join("\n"))
    }
}

/// The functions of earlier cells in front of a script.
fn with(funcs: &[(String, String)], src: &str) -> String {
    let texts: Vec<&str> = funcs.iter().map(|f| f.1.as_str()).chain([src]).collect();
    texts.join("\n")
}

fn run(
    src: &str,
    dir: &std::path::Path,
    vars: Vec<Given>,
    mut funcs: Vec<(String, String)>,
) -> Result<After, String> {
    let own = parser::parse_with(src, &funcs).map_err(|e| e.render("cell", src))?;
    let text = |f: &crate::ast::Func| (f.name.text.clone(), src[f.span.start..f.span.end].into());
    let mut new: Vec<(String, String)> = own.funcs.iter().map(text).collect();
    for unit in &own.units {
        let line =
            &src[..src[unit.span.start..].find('\n').map_or(src.len(), |n| unit.span.start + n)];
        let start = line.rfind('\n').map_or(0, |n| n + 1);
        new.push((format!("unit {}", unit.text), line[start..].into()));
    }
    // The file is read again for every cell, so a change in it counts right away.
    for (import, name) in own.imports.iter().flat_map(|i| i.names.iter().map(move |n| (i, n))) {
        let text = format!("import {} from {}", name.text, quote(&import.file));
        new.push((name.text.clone(), text));
    }
    funcs.retain(|f| new.iter().all(|n| n.0 != f.0));
    // The cell comes first, so that its lines keep their numbers.
    let mut all = format!("{src}\n");
    for f in &funcs {
        all += &format!("{}\n", f.1);
    }
    let explain = |e: Error| explain(e, src, &all, &funcs);
    let program: Program = parser::parse(&all).map_err(explain)?;
    let whole = import::join(program, "cell", &all, dir)?;
    whole.starts();
    let module = check::cell(&whole.program, &whole.src, dir, &vars)
        .map_err(|e| if whole.is_own(&e) { explain(e) } else { whole.explain(&e) })?;
    let (kept, tests) = (module.kept.clone(), module.tests.len());
    let code = codegen::compile(&module, true);
    let mut engine = Engine {
        later: Vec::new(),
        ready: Default::default(),
        plans: Arc::new(module.plans),
        kernels: Some(code.kernels.clone()),
        funcs: Arc::new(module.funcs),
        constants: module.tables,
        tables: Vec::new(),
        keys: Vec::new(),
        constant_keys: Default::default(),
        trace: false,
        failed_assert: None,
        kept: Vec::new(),
    };
    (code.main)(&mut engine);
    let kept = std::mem::take(&mut engine.kept).into_iter().zip(kept);
    let vars = kept.map(|(raw, (name, mutable, ty))| {
        let value = match ty {
            Type::Table(schema) => {
                let table = &engine.tables[raw as usize];
                // The checker knows more, such as that nothing is missing any more.
                GivenValue::Table(Arc::new(Table { schema, ..Table::clone(table) }))
            }
            Type::Value(ty) => GivenValue::Plain(ty, raw),
            _ => unreachable!(),
        };
        Given { name, mutable, value }
    });
    let vars = vars.collect();
    for i in 0..tests {
        (code.tests[i])(&mut engine);
        let name = &whole.program.tests[i].0;
        match engine.failed_assert.take() {
            None => cell::print(&format!("ok    {name}\n")),
            Some(line) => {
                let text = src.lines().nth(line - 1).unwrap_or("").trim();
                return Err(format!("error: the test \"{name}\" failed\nline {line}: {text}"));
            }
        }
    }
    funcs.extend(new);
    Ok(After { vars, funcs })
}

/// An error can be in a function of an earlier cell, if that no longer fits.
fn explain(mut e: Error, src: &str, all: &str, funcs: &[(String, String)]) -> String {
    let mut start = src.len() + 1;
    for (name, text) in funcs {
        let end = start + text.len();
        if (start..=end).contains(&e.span.start) {
            e.span =
                Span { start: e.span.start - start, end: e.span.end.clamp(start, end) - start };
            return e.render(&format!("`{name}` of an earlier cell"), text);
        }
        start = end + 1;
    }
    e.render("cell", if e.span.start <= src.len() { src } else { all })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs cells one after the other and gives what each showed.
    fn cells(cells: &[&str]) -> Vec<String> {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data");
        let mut session = Session::new(dir);
        let mut out = Vec::new();
        for src in cells {
            let mut text = String::new();
            for event in session.start(src) {
                match event {
                    Event::Text(t) | Event::Failed(t) => text += &t,
                    Event::Table { text: t, .. } | Event::Chart { text: t, .. } => text += &t,
                    Event::Done(after) => {
                        session.finish(*after);
                        break;
                    }
                }
                if text.starts_with("error") {
                    break;
                }
            }
            out.push(text);
        }
        out
    }

    /// Only one cell runs at a time.
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn units_stay() {
        let out = cells(&[
            "unit crate = 24 bottle\nunit bottle",
            "let n = 2 as crate\nfn f(x: float in bottle) -> float { x / (1 as bottle) }",
            "print(n as bottle, f(n as bottle))",
            "unit crate = 20 bottle",
            "print(3 as crate as bottle)",
            "print(1 as box)",
        ]);
        assert_eq!(out[..5], ["", "", "48.0 48.0\n", "", "60.0\n"]);
        assert!(out[5].contains("there is no unit `box`"), "{}", out[5]);
    }

    #[test]
    fn variables_and_functions_stay() {
        let out = cells(&[
            "let mut n = 2\nlet half = 0.5\nlet who = \"Ada\"",
            "n = n + 1\nn",
            "fn twice(x: int) -> int { x * 2 }\nfn best(t: table) -> table { t |> take 1 }",
            "twice(n) + half",
            "let t = table { city = [\"Lima\", \"Oslo\"], x = [1, 2] }\nlet gone = to_int(\"x\")\nbest(t)",
            "t |> where x > n - 2 |> select city",
            "fn twice(x: int) -> int { x * 20 }\ntwice(n)",
            "let n = who\nn",
            "n",
            "gone ?? 7",
            "let t = t |> derive y = x * 2\nt |> compute sum(y)",
            "test \"doubling\" { assert twice(1) == 20 }",
        ]);
        let first = |i: usize| out[i].trim_end();
        assert_eq!([first(0), first(1), first(2), first(3)], ["", "3", "", "6.5"]);
        assert!(out[4].contains("Lima") && !out[4].contains("Oslo"), "{}", out[4]);
        assert!(out[5].contains("Oslo") && !out[5].contains("Lima"), "{}", out[5]);
        assert_eq!([first(6), first(7), first(8), first(9)], ["60", "Ada", "Ada", "7"]);
        assert_eq!([first(10), first(11)], ["6", "ok    doubling"]);
    }

    #[test]
    fn functions_come_from_files() {
        let out = cells(&[
            "import half, wrong from \"../errors/lib/parts.qtl\"\nhalf(7)",
            "half(30)",
            "\nhalf(0)",
            "table { price = [1, 2] } |> wrong",
            "fn half(x: int) -> int { x }\nhalf(0)",
        ]);
        assert_eq!([out[0].trim(), out[1].trim(), out[4].trim()], ["2", "10", "0"]);
        assert!(out[2].contains("on line 2 of ") && out[2].contains("parts.qtl"), "{}", out[2]);
        assert!(out[3].contains("parts.qtl:6:23"), "{}", out[3]);
    }

    #[test]
    fn a_failing_cell_changes_nothing() {
        let out = cells(&[
            "let mut n = 1\nfn part(x: int) -> int {\n  12 % x\n}",
            "n = 5\nprint(n)\nprint(part(0))\n",
            "n",
            "n = 2\nnope",
            "n",
            "assert n == 2",
            "\n\nprint(12 % (n - 1))",
        ]);
        assert!(out[1].contains("on line 2 of `part`"), "{}", out[1]);
        assert_eq!([out[2].trim(), out[4].trim()], ["1", "1"]);
        assert!(out[3].contains("cell:2:1"), "{}", out[3]);
        assert!(out[5].starts_with("error"), "{}", out[5]);
        assert!(out[6].contains("line 3"), "{}", out[6]);
    }

    #[test]
    fn endless_loops_can_be_stopped() {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        for src in [
            "let mut n = 0\nprint(n)\nwhile true { n = n + 1 }",
            "print(1)\nfor i in 0..9000000000000000 { if i < 0 { print(i) } }",
        ] {
            let session = Session::new(PathBuf::new());
            let mut events = session.start(src);
            assert!(matches!(events.next(), Some(Event::Text(_))));
            Session::stop();
            assert!(matches!(events.next(), Some(Event::Failed(m)) if m.contains("stopped")));
        }
    }
}
