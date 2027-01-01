use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[Function {
    name: "second",
    about: "The second of a time, without parts of a second.",
    example: "second(@2026-12-31 14:30:05)",
    gives: "5",
    code: Code::TimeToInt(|t| t.clock() / 1_000_000 % 60),
},];
