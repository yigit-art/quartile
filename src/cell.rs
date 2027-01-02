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

/// The number of the cell that runs, and where its events go.
static TO: Mutex<Option<(u64, SyncSender<Event>)>> = Mutex::new(None);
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
    let mut now = TO.lock().unwrap();
    STOP.store(false, Relaxed);
    *now = Some((id, to));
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
    // After an error, other threads of the same cell can still be at work.
    if let Some((id, to)) = TO.lock().unwrap().as_ref()
        && *id == OF.get()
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
        drawn.unwrap_or_else(|e| {
            fail(&format!("`{}` on {} {e}", chart.name(), crate::import::at(line)))
        })
    };
    send(Event::Chart { text: draw(false), svg: draw(true) });
}

/// Ends the cell. Compiled code is between this function and the start of the
/// thread, and nothing can unwind through that, so the thread stays as it is.
pub fn fail(message: &str) -> ! {
    drop(crate::files::remove_unfinished());
    // Once the event is sent, the next cell can start, and that one must not lose its channel.
    let own = TO.lock().unwrap().take_if(|(id, _)| *id == OF.get());
    if let Some((_, to)) = own {
        let _ = to.send(Event::Failed(format!("{}{message}", crate::errors::head(message))));
    }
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
