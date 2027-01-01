use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[
    Function {
        name: "str",
        about: "Writes a value as text.",
        example: "\"n=\" + str(3)",
        gives: "n=3",
        code: Code::IntToStr(|v| v.to_string()),
    },
    Function {
        name: "str",
        about: "Writes a value as text.",
        example: "str(1.5) + \"%\"",
        gives: "1.5%",
        code: Code::FloatToStr(crate::table::float_text),
    },
    Function {
        name: "str",
        about: "Writes a value as text.",
        example: "str(true)",
        gives: "true",
        code: Code::BoolToStr(|v| v.to_string()),
    },
    Function {
        name: "str",
        about: "Text stays as it is.",
        example: "str(\"a\")",
        gives: "a",
        code: Code::StrToStr(str::to_string),
    },
    Function {
        name: "str",
        about: "Writes a value as text.",
        example: "str(@2026-12-31)",
        gives: "2026-12-31",
        code: Code::DateToStr(|d| crate::date::text(d.0)),
    },Function {
    name: "str",
    about: "Writes a value as text.",
    example: "str(@2026-12-31 14:30)",
    gives: "2026-12-31 14:30:00",
    code: Code::TimeToStr(|t| crate::date::time_text(t.0)),
},];
