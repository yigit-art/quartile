use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[Function {
    name: "sign",
    about: "Returns -1 for negative numbers, 1 for positive numbers, and 0 for zero.",
    example: "sign(-2.5)",
    gives: "-1.0",
    code: Code::FloatToFloat(|x| if x == 0.0 { 0.0 } else { x.signum() }),
}];
