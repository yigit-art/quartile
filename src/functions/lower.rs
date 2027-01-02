use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[
    Function {
        name: "lower",
        about: "Small letters.",
        example: "lower(\"ABC\")",
        gives: "abc",
        code: Code::StrToStr(str::to_lowercase),
    },
    Function {
        name: "lower",
        about: "Small letters, with the Turkish pairs İ i and I ı.",
        example: "lower(\"İSTANBUL IĞDIR\", \"tr\")",
        gives: "istanbul ığdır",
        code: Code::Str2ToStr(|s, language| {
            if language != "tr" {
                crate::host::stop("`lower` has a second value only for Turkish, which is \"tr\"");
            }
            let pairs = [('İ', "i"), ('I', "ı")];
            str::to_lowercase(&pairs.iter().fold(s.to_string(), |s, (from, to)| s.replace(*from, to)))
        }),
    },
];
