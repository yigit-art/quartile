use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[
    Function {
        name: "tan",
        about: "Tangent of an angle in radians.",
        example: "tan(0.0)",
        gives: "0.0",
        code: Code::FloatToFloat(f64::tan),
    },
];
