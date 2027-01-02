use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[
    Function {
        name: "upper",
        about: "Capital letters.",
        example: "upper(\"abc\")",
        gives: "ABC",
        code: Code::StrToStr(str::to_uppercase),
    },
    Function {
        name: "upper",
        about: "Capital letters, with the Turkish pairs İ i and I ı.",
        example: "upper(\"istanbul ığdır\", \"tr\")",
        gives: "İSTANBUL IĞDIR",
        code: Code::Str2ToStr(|s, language| {
            if language != "tr" {
                crate::host::stop("`upper` has a second value only for Turkish, which is \"tr\"");
            }
            let pairs = [('i', "İ"), ('ı', "I")];
            str::to_uppercase(&pairs.iter().fold(s.to_string(), |s, (from, to)| s.replace(*from, to)))
        }),
    },
];
