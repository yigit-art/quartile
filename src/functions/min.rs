use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[
    Function {
        name: "min",
        about: "The smaller of two numbers. With one column, in `group` and the like, it looks at many rows.",
        example: "min(4, 7)",
        gives: "4",
        code: Code::Int2ToInt(std::cmp::min),
    },
    Function {
        name: "min",
        about: "The smaller of two numbers. With one column, in `group` and the like, it looks at many rows.",
        example: "min(4.5, 7)",
        gives: "4.5",
        code: Code::Float2ToFloat(|a, b| if a.is_nan() || a < b { a } else { b }),
    },
];
