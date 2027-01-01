use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[
    Function {
        name: "cos",
        about: "Cosine of an angle in radians.",
        example: "cos(0.0)",
        gives: "1.0",
        code: Code::FloatToFloat(f64::cos),
    },
];
