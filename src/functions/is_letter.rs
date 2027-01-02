use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[Function {
    name: "is_letter",
    about: "Whether text is non-empty and contains only letters.",
    example: "is_letter(\"Çağla\")",
    gives: "true",
    code: Code::StrToBool(|value| !value.is_empty() && value.chars().all(char::is_alphabetic)),
}];
