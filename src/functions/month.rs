use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[Function {
    name: "month",
    about: "The month of a date, from 1 to 12.",
    example: "month(@2026-12-31)",
    gives: "12",
    code: Code::DateToInt(|d| d.parts().1),
},Function {
    name: "month",
    about: "The month of a time.",
    example: "month(@2026-12-31 14:30)",
    gives: "12",
    code: Code::TimeToInt(|t| t.date().parts().1),
},];
