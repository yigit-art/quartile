use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[
    Function {
        name: "sin",
        about: "Sine of an angle in radians.",
        example: "sin(0.0)",
        gives: "0.0",
        code: Code::FloatToFloat(f64::sin),
    },
];
