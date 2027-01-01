use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[
    Function {
        name: "repeat",
        about: "A text repeated a number of times; an empty text for zero or less.",
        example: "repeat(\"ab\", 3)",
        gives: "ababab",
        code: Code::StrIntToStr(|s, n| s.repeat(n.max(0) as usize)),
    },
];
