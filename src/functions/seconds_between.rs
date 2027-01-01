use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[Function {
    name: "seconds_between",
    about: "How many seconds there are from the first time to the second.",
    example: "seconds_between(@2026-12-31 14:30, @2026-12-31 17:00)",
    gives: "9000.0",
    code: Code::Time2ToFloat(|from, to| (to.0 - from.0) as f64 / 1_000_000.0),
},];
