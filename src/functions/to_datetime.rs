use super::{Code, Function, Time};

pub const FUNCTIONS: &[Function] = &[Function {
    name: "to_datetime",
    about: "Reads a date with a time such as 2026-12-31 14:30, or gives missing. With a time zone, the result is in UTC.",
    example: "to_datetime(\"2026-12-31T14:30:00+03:00\") ?? @2026-01-01 00:00",
    gives: "2026-12-31 11:30:00",
    code: Code::StrToMaybeTime(|s| crate::date::parse_time(s.trim()).map(Time)),
},];
