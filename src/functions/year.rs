use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[Function {
    name: "year",
    about: "The year of a date.",
    example: "year(@2026-12-31)",
    gives: "2026",
    code: Code::DateToInt(|d| d.parts().0),
},Function {
    name: "year",
    about: "The year of a time.",
    example: "year(@2026-12-31 14:30)",
    gives: "2026",
    code: Code::TimeToInt(|t| t.date().parts().0),
},];
