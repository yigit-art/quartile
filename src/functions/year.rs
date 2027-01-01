use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[Function {
    name: "year",
    about: "The year of a date.",
    example: "year(@2026-12-31)",
    gives: "2026",
    code: Code::DateToInt(|d| d.parts().0),
}];
