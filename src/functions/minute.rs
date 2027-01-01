use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[Function {
    name: "minute",
    about: "The minute of a time.",
    example: "minute(@2026-12-31 14:30:05)",
    gives: "30",
    code: Code::TimeToInt(|t| t.clock() / 60_000_000 % 60),
},];
