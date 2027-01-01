use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[Function {
    name: "is_digit",
    about: "Whether text is non-empty and contains only ASCII digits.",
    example: "is_digit(\"2026\")",
    gives: "true",
    code: Code::StrToBool(|value| value.is_ascii() && !value.is_empty() && value.chars().all(|character| character.is_ascii_digit())),
}];
