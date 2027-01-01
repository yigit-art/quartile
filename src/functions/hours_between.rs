use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[Function {
    name: "hours_between",
    about: "How many hours there are from the first time to the second.",
    example: "hours_between(@2026-12-31 14:30, @2026-12-31 17:00)",
    gives: "2.5",
    code: Code::Time2ToFloat(|from, to| (to.0 - from.0) as f64 / 3_600_000_000.0),
},];
