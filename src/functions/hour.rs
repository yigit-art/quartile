use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[Function {
    name: "hour",
    about: "The hour of a time, from 0 to 23.",
    example: "hour(@2026-12-31 14:30:05)",
    gives: "14",
    code: Code::TimeToInt(|t| t.clock() / 3_600_000_000),
},];
