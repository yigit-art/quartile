//! `quartile profile`: where a script spends its time and its memory.
//!
//! The steps tell what they did in the same words as for `--trace`. A step that runs several times,
//! such as in a loop, is one line.
use crate::host::{Clock, note};
use crate::import;
use crate::memory;
use std::sync::Mutex;
use std::time::Duration;

static PROFILE: Mutex<Option<Profile>> = Mutex::new(None);

struct Profile {
    clock: Clock,
    parts: Vec<Part>,
    /// The pipeline that runs, and how many of its steps are done.
    now: usize,
    done: usize,
}

/// A pipeline, or what comes before all of them.
struct Part {
    plan: Option<usize>,
    title: String,
    runs: usize,
    steps: Vec<Step>,
}

struct Step {
    /// What it did the last time.
    notes: Vec<String>,
    took: Duration,
    /// What it needed at its most, on top of what was there.
    memory: usize,
}

/// Has to come before the first table is made.
pub fn start() {
    memory::count();
    let first =
        Part { plan: None, title: "before the first step".into(), runs: 1, steps: Vec::new() };
    *PROFILE.lock().unwrap() =
        Some(Profile { clock: Clock::start(), parts: vec![first], now: 0, done: 0 });
}

pub fn is_on() -> bool {
    PROFILE.lock().unwrap().is_some()
}

/// A pipeline starts.
pub fn pipeline(plan: usize, line: usize) {
    let mut profile = PROFILE.lock().unwrap();
    let Some(p) = &mut *profile else { return };
    p.now = p.parts.iter().position(|part| part.plan == Some(plan)).unwrap_or_else(|| {
        let title = format!("pipeline on {}", import::at(line));
        p.parts.push(Part { plan: Some(plan), title, runs: 0, steps: Vec::new() });
        p.parts.len() - 1
    });
    p.parts[p.now].runs += 1;
    p.done = 0;
    memory::most_since();
}

/// Writes down what a step did, which is the next one of the pipeline. Returns whether anyone asked.
pub fn step(notes: Vec<String>, took: Duration) -> bool {
    let mut profile = PROFILE.lock().unwrap();
    let Some(p) = &mut *profile else { return false };
    let memory = memory::most_since();
    let steps = &mut p.parts[p.now].steps;
    match steps.get_mut(p.done) {
        Some(step) => {
            step.notes = notes;
            step.took += took;
            step.memory = step.memory.max(memory);
        }
        None => steps.push(Step { notes, took, memory }),
    }
    p.done += 1;
    true
}

/// Shows it all.
pub fn tell() {
    let Some(p) = PROFILE.lock().unwrap().take() else { return };
    let total = p.clock.took();
    let share = |t: Duration| 100.0 * t.as_secs_f64() / total.as_secs_f64().max(1e-9);
    let ms = |t: Duration| format!("{:.1} ms", t.as_secs_f64() * 1000.0);
    let size = |bytes: usize| match bytes {
        0..1_000_000 => "< 1 MB".into(),
        _ => memory::text(bytes as u64),
    };
    let mut lines: Vec<[String; 4]> = Vec::new();
    let line = |what: String| [what, String::new(), String::new(), String::new()];
    let mut slowest: Option<(Duration, String)> = None;
    let mut rest = total;
    for part in &p.parts {
        let times = if part.runs > 1 { format!(", {} times", part.runs) } else { String::new() };
        lines.push(line(format!("{}{times}", part.title)));
        for step in &part.steps {
            lines.extend(step.notes.iter().map(|n| line(format!("  {n}"))));
            let last = lines.last_mut().unwrap();
            last[1] = ms(step.took);
            last[2] = format!("{:.0} %", share(step.took));
            last[3] = size(step.memory);
            rest = rest.saturating_sub(step.took);
            if slowest.as_ref().is_none_or(|(t, _)| *t < step.took) {
                let what = step.notes.join("; ");
                slowest = Some((step.took, format!("{what} ({})", part.title)));
            }
        }
    }
    lines.push(line("everything else".into()));
    let last = lines.last_mut().unwrap();
    (last[1], last[2]) = (ms(rest), format!("{:.0} %", share(rest)));
    lines.push(["in all".into(), ms(total), String::new(), size(memory::most())]);

    let width = |i: usize| lines.iter().map(|l| l[i].chars().count()).max().unwrap_or(0);
    let widths = [width(0).min(72), width(1).max(4), width(2), width(3).max(6)];
    let row = |cells: [&str; 4]| {
        let [what, time, share, memory] = cells;
        let [a, b, c, d] = widths;
        let text = format!("{what:<a$}  {time:>b$}  {share:>c$}  {memory:>d$}");
        note(&format!("{}\n", text.trim_end()));
    };
    note("\n");
    row(["", "time", "", "memory"]);
    for l in &lines {
        row([&l[0], &l[1], &l[2], &l[3]]);
    }
    if let Some((took, what)) = slowest {
        note(&format!("\nMost time, {:.0} %, went to: {what}\n", share(took)));
    }
}
