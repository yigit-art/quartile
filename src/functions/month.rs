use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[Function {
    name: "month",
    about: "The month of a date, from 1 to 12.",
    example: "month(@2026-12-31)",
    gives: "12",
    code: Code::DateToInt(|d| d.parts().1),
}];
