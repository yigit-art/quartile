use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[Function {
    name: "minutes_between",
    about: "How many minutes there are from the first time to the second.",
    example: "minutes_between(@2026-12-31 14:30, @2026-12-31 17:00)",
    gives: "150.0",
    code: Code::Time2ToFloat(|from, to| (to.0 - from.0) as f64 / 60_000_000.0),
},];
