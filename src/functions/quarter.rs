use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[Function {
    name: "quarter",
    about: "The quarter of the year of a date, from 1 to 4.",
    example: "quarter(@2026-08-15)",
    gives: "3",
    code: Code::DateToInt(|d| (d.parts().1 - 1) / 3 + 1),
}];
