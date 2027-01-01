//! A cell of a notebook while it runs. What it shows is sent to the notebook,
//! and an error ends the cell, but not the program.
use crate::chart::Chart;
use crate::page;
use crate::table::SHOWN;
use crate::table::Table;
use std::cell::Cell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::SyncSender;

pub enum Event {
    Text(String),
    Table {
        text: String,
        html: String,
    },
    Chart {
        text: String,
        svg: String,
    },
    /// The cell ended because of an error.
    Failed(String),
    Done(Box<crate::session::After>),
}

static TO: Mutex<Option<SyncSender<Event>>> = Mutex::new(None);
/// The number of the cell that runs, or 0.
static RUNS: AtomicU64 = AtomicU64::new(0);
/// Set to end the cell at the next good moment. Compiled loops read it.
pub static STOP: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// The cell that this thread works for.
    static OF: Cell<u64> = const { Cell::new(0) };
}

/// Starts a cell. Call `enter` with its number on the thread that runs it.
pub fn start(to: SyncSender<Event>) -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let id = LAST.fetch_add(1, Relaxed) + 1;
    *TO.lock().unwrap() = Some(to);
    STOP.store(false, Relaxed);
    RUNS.store(id, Relaxed);
    id
}

pub fn enter(id: u64) {
    OF.set(id);
}

pub fn current() -> u64 {
    OF.get()
}

pub fn is_on() -> bool {
    OF.get() != 0
}

pub fn send(event: Event) {
    let to = TO.lock().unwrap();
    // After an error, other threads of the same cell can still be at work.
    if OF.get() == RUNS.load(Relaxed)
        && let Some(to) = to.as_ref()
    {
        let _ = to.send(event);
    }
}

pub fn print(s: &str) {
    send(Event::Text(s.into()));
}

pub fn table(table: &Table) {
    let html = page::table_html(table, SHOWN, "", " style=\"text-align: left\"");
    send(Event::Table { text: table.show(), html });
}

pub fn chart(chart: Chart, table: &Table, line: usize) {
    let draw = |svg| {
        let drawn = chart.draw(table, svg);
        drawn.unwrap_or_else(|e| fail(&format!("`{}` on line {line} {e}", chart.name())))
    };
    send(Event::Chart { text: draw(false), svg: draw(true) });
}

/// Ends the cell. Compiled code is between this function and the start of the
/// thread, and nothing can unwind through that, so the thread stays as it is.
pub fn fail(message: &str) -> ! {
    send(Event::Failed(format!("error: {message}")));
    *TO.lock().unwrap() = None;
    loop {
        std::thread::park();
    }
}

/// Ends the cell if someone wants that.
pub fn check() {
    if is_on() && STOP.load(Relaxed) {
        fail("stopped");
    }
}

/// A mistake in Quartile itself ends only the cell as well.
pub fn survive_panics() {
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        usual(info);
        if is_on() {
            fail(&format!("this is a mistake in Quartile, please report it: {info}"));
        }
    }));
}

pub extern "C" fn stopped() {
    check();
}
