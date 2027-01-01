use super::{Code, Date, Function};

pub const FUNCTIONS: &[Function] = &[Function {
    name: "to_date",
    about: "Reads a date such as 2026-12-31, or gives missing.",
    example: "to_date(\"2026-02-30\") ?? @2026-02-28",
    gives: "2026-02-28",
    code: Code::StrToMaybeDate(|s| crate::date::parse(s.trim()).map(Date)),
},Function {
    name: "to_date",
    about: "The day of a time, to group times by day.",
    example: "to_date(@2026-12-31 14:30)",
    gives: "2026-12-31",
    code: Code::TimeToDate(|t| t.date()),
},];
