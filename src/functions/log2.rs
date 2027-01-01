use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[
    Function {
        name: "log2",
        about: "Base 2 logarithm.",
        example: "log2(8.0)",
        gives: "3.0",
        code: Code::FloatToFloat(f64::log2),
    },
];
