//! Time zones for `to_zone` and `to_utc`. Their rules are part of the program, so a script gives the
//! same result on every computer.
use crate::date::{self, DAY};
use crate::diag::closest;
use crate::host;
use jiff::Timestamp;
use jiff::civil::DateTime;
use jiff::tz::{AmbiguousOffset, TimeZone, db};
use std::cell::RefCell;
use std::collections::HashMap;

/// The functions whose second argument is a zone.
pub const USERS: [&str; 2] = ["to_zone", "to_utc"];

const MICROS: i64 = 1_000_000;

/// What to do about a name that is not one of a zone.
pub fn problem(name: &str) -> Option<String> {
    if db().get(name).is_ok() {
        return None;
    }
    let all: Vec<String> = db().available().map(|n| n.to_string()).collect();
    // People often know the city, but not the continent.
    let end = format!("/{}", name.trim().replace(' ', "_").to_lowercase());
    // The last one is the usual one where there are two, as for Istanbul.
    let near = all.iter().rfind(|n| n.to_lowercase().ends_with(&end)).map(String::as_str);
    Some(match near.or_else(|| closest(name, all.iter().map(String::as_str))) {
        Some(near) => format!("did you mean \"{near}\"?"),
        None => {
            "a zone is named after a large city, such as \"Europe/Istanbul\"; \"UTC\" is one, too"
                .into()
        }
    })
}

/// Calls `f` with a zone, which is only looked up the first time.
fn with<T>(name: &'static str, f: impl FnOnce(&TimeZone) -> T) -> T {
    thread_local! {
        /// Texts never move, so the address says which it is.
        static FOUND: RefCell<HashMap<*const str, TimeZone>> = RefCell::default();
    }
    let zone = FOUND.with_borrow_mut(|found| {
        let find = || {
            db().get(name).unwrap_or_else(|_| {
                let help = problem(name).unwrap_or_default();
                host::stop(&format!("there is no time zone \"{}\"; {help}", name.escape_debug()))
            })
        };
        found.entry(name as *const str).or_insert_with(find).clone()
    });
    f(&zone)
}

/// What clocks in a zone show at a time in UTC.
pub fn from_utc(micros: i64, zone: &'static str) -> i64 {
    let at = Timestamp::from_microsecond(micros).expect("jiff knows the years 1 to 9999");
    micros + with(zone, |zone| zone.to_offset(at).seconds()) as i64 * MICROS
}

/// The time in UTC at which clocks in a zone show this. Nothing if they skip it or show it twice.
pub fn to_utc(micros: i64, zone: &'static str) -> Option<i64> {
    let (day, clock) = (micros.div_euclid(DAY), micros.rem_euclid(DAY));
    let (year, month, day) = date::parts(day);
    let seconds = clock / MICROS;
    let shown = DateTime::new(
        year as i16,
        month as i8,
        day as i8,
        (seconds / 3600) as i8,
        (seconds / 60 % 60) as i8,
        (seconds % 60) as i8,
        (clock % MICROS * 1000) as i32,
    )
    .expect("the parts of a time");
    match with(zone, |zone| zone.to_ambiguous_timestamp(shown).offset()) {
        AmbiguousOffset::Unambiguous { offset } => Some(micros - offset.seconds() as i64 * MICROS),
        _ => None,
    }
}
