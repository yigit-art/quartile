use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[Function {
    name: "day",
    about: "The day of the month of a date.",
    example: "day(@2026-12-31)",
    gives: "31",
    code: Code::DateToInt(|d| d.parts().2),
},Function {
    name: "day",
    about: "The day of the month of a time.",
    example: "day(@2026-12-31 14:30)",
    gives: "31",
    code: Code::TimeToInt(|t| t.date().parts().2),
},];
