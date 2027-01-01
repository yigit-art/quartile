use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[Function {
    name: "add_minutes",
    about: "The time this many minutes later, or earlier with a minus.",
    example: "add_minutes(@2026-12-31 14:30:05, 12)",
    gives: "2026-12-31 14:42:05",
    code: Code::TimeFloatToTime(|t, n| t.later(n, 60_000_000.0)),
},];
