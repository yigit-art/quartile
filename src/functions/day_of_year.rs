use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[Function {
    name: "day_of_year",
    about: "The day of the year, counting January 1 as day 1.",
    example: "day_of_year(@2024-12-31)",
    gives: "366",
    code: Code::DateToInt(|d| d.0 - crate::date::from_parts(d.parts().0, 1, 1) + 1),
}];
