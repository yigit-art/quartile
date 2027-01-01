use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[
    Function {
        name: "ends_with",
        about: "Whether a text ends with another.",
        example: "ends_with(\"data.csv\", \".csv\")",
        gives: "true",
        code: Code::Str2ToBool(|s, end| s.ends_with(end)),
    },
];
