use super::{Code, Function, whole};

pub const FUNCTIONS: &[Function] = &[
    Function {
        name: "ceil",
        about: "Rounds up to a whole number.",
        example: "ceil(2.1)",
        gives: "3",
        code: Code::FloatToInt(|a| whole(a.ceil())),
    },
];
