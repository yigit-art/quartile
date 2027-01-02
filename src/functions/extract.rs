use super::{Code, Function};
use crate::pattern;

pub const FUNCTIONS: &[Function] = &[
    Function {
        name: "extract",
        about: "The first part of a text that fits a pattern, or what is in its first brackets; missing if nothing fits.",
        example: "extract(\"order 1204 of May\", r\"order (\\d+)\")",
        gives: "1204",
        code: Code::Str2ToMaybeStr(|s, p| {
            pattern::with(p, |r| {
                let found = r.captures(s)?;
                // With brackets, they say which part is meant.
                let part = if found.len() > 1 { found.get(1)? } else { found.get(0)? };
                Some(part.as_str().into())
            })
        }),
    },
];
