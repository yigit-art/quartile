use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[Function {
    name: "add_hours",
    about: "The time this many hours later, or earlier with a minus.",
    example: "add_hours(@2026-12-31 14:30:05, 12)",
    gives: "2027-01-01 02:30:05",
    code: Code::TimeFloatToTime(|t, n| t.later(n, 3_600_000_000.0)),
},];
