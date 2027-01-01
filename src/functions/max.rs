use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[
    Function {
        name: "max",
        about: "The larger of two numbers. With one column, in `group` and the like, it looks at many rows.",
        example: "max(4, 7)",
        gives: "7",
        code: Code::Int2ToInt(std::cmp::max),
    },
    Function {
        name: "max",
        about: "The larger of two numbers. With one column, in `group` and the like, it looks at many rows.",
        example: "max(4.5, 7)",
        gives: "7.0",
        code: Code::Float2ToFloat(|a, b| if a.is_nan() || a > b { a } else { b }),
    },
];
