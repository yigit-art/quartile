use super::{Code, Function};
use crate::pattern;

pub const FUNCTIONS: &[Function] = &[
    Function {
        name: "replace_matches",
        about: "Replaces every part that fits a pattern; $1 is what its first brackets found.",
        example: "replace_matches(\"31.12.2026\", r\"(\\d+)\\.(\\d+)\\.(\\d+)\", \"$3-$2-$1\")",
        gives: "2026-12-31",
        code: Code::Str3ToStr(|s, p, to| pattern::with(p, |r| r.replace_all(s, to).into_owned())),
    },
];
