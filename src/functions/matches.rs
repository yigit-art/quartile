use super::{Code, Function};
use crate::pattern;

pub const FUNCTIONS: &[Function] = &[
    Function {
        name: "matches",
        about: "Whether a pattern (a regular expression) fits some part of a text.",
        example: "matches(\"order 1204\", r\"\\d+\")",
        gives: "true",
        code: Code::Str2ToBool(|s, p| pattern::with(p, |r| r.is_match(s))),
    },
];
