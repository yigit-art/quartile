use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[Function {
    name: "weekday",
    about: "The day of the week, from 1 for Monday to 7 for Sunday.",
    example: "weekday(@2026-12-31)",
    gives: "4",
    code: Code::DateToInt(|d| (d.0 + 3).rem_euclid(7) + 1),
},Function {
    name: "weekday",
    about: "The day of the week, from 1 for Monday to 7 for Sunday.",
    example: "weekday(@2026-12-31 14:30)",
    gives: "4",
    code: Code::TimeToInt(|t| (t.date().0 + 3).rem_euclid(7) + 1),
},];
