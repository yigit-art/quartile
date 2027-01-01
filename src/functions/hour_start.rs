use super::{Code, Function, Time};

pub const FUNCTIONS: &[Function] = &[Function {
    name: "hour_start",
    about: "The start of the hour, to group times by hour.",
    example: "hour_start(@2026-12-31 14:30:05)",
    gives: "2026-12-31 14:00:00",
    code: Code::TimeToTime(|t| Time(t.0 - t.0.rem_euclid(3_600_000_000))),
},];
