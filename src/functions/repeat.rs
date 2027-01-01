use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[
    Function {
        name: "repeat",
        about: "A text repeated a number of times; an empty text for zero or less.",
        example: "repeat(\"ab\", 3)",
        gives: "ababab",
        code: Code::StrIntToStr(|s, n| {
            let n = n.max(0) as usize;
            if s.len().checked_mul(n).is_none_or(|size| size > 1 << 30) {
                crate::host::stop("`repeat` would make a text of more than 1 GB");
            }
            s.repeat(n)
        }),
    },
];
