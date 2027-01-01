use super::{Code, Function, whole};

pub const FUNCTIONS: &[Function] = &[
    Function {
        name: "floor",
        about: "Rounds down to a whole number.",
        example: "floor(2.7)",
        gives: "2",
        code: Code::FloatToInt(|a| whole(a.floor())),
    },
];
