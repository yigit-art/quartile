use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[Function {
    name: "add_seconds",
    about: "The time this many seconds later, or earlier with a minus.",
    example: "add_seconds(@2026-12-31 14:30:05, 12)",
    gives: "2026-12-31 14:30:17",
    code: Code::TimeFloatToTime(|t, n| t.later(n, 1_000_000.0)),
},];
