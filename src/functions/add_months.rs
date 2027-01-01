use crate::date::{DAY, add_months};
use super::{Code, Date, Function, Time, no_such_date};

pub const FUNCTIONS: &[Function] = &[Function {
    name: "add_months",
    about: "The same day this many months later, or the last day of that month if it is shorter.",
    example: "add_months(@2026-01-31, 1)",
    gives: "2026-02-28",
    code: Code::DateIntToDate(|d, n| Date(add_months(d.0, n).unwrap_or_else(|| no_such_date()))),
},Function {
    name: "add_months",
    about: "The same time this many months later.",
    example: "add_months(@2026-12-31 14:30, 2)",
    gives: "2027-02-28 14:30:00",
    code: Code::TimeIntToTime(|t, n| { let day = add_months(t.date().0, n).unwrap_or_else(|| no_such_date()); Time(day * DAY + t.clock()) }),
},];
