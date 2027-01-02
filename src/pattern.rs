//! Regular expressions for `matches`, `extract` and `replace_matches`. The time that they take grows
//! with the length of the text, whatever the pattern is.
use crate::host;
use regex::Regex;
use std::cell::RefCell;
use std::collections::HashMap;

/// The functions whose second argument is a pattern.
pub const USERS: [&str; 3] = ["matches", "extract", "replace_matches"];

/// What is wrong with a pattern.
pub fn problem(pattern: &str) -> Option<String> {
    let error = Regex::new(pattern).err()?;
    Some(match error {
        regex::Error::CompiledTooBig(_) => "it is too large".into(),
        // The last line of the message says what is wrong, and those before show where.
        e => {
            let e = e.to_string();
            let last = e.lines().last().unwrap_or_default();
            last.strip_prefix("error: ").unwrap_or(last).into()
        }
    })
}

/// Calls `f` with the pattern, which is only read the first time.
pub fn with<T>(pattern: &'static str, f: impl FnOnce(&Regex) -> T) -> T {
    /// More patterns than this come from a column, and then old ones are forgotten.
    const KEPT: usize = 256;
    thread_local! {
        static READ: RefCell<HashMap<*const u8, (usize, Regex)>> = RefCell::default();
    }
    READ.with_borrow_mut(|read| {
        if read.len() > KEPT {
            read.clear();
        }
        // Texts stay where they are, but one can begin where another does.
        let known = read.entry(pattern.as_ptr()).or_insert_with(|| (pattern.len(), new(pattern)));
        if known.0 != pattern.len() {
            *known = (pattern.len(), new(pattern));
        }
        f(&known.1)
    })
}

fn new(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|_| {
        let why = problem(pattern).unwrap_or_default();
        host::stop(&format!("the pattern `{pattern}` does not work: {why}"))
    })
}
