use super::{Code, Function};

/// An apostrophe is inside a word, as in "don't", and so are accents that are characters of their own.
fn title(s: &str, turkish: bool) -> String {
    let mut inside = false;
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match (c, inside) {
            ('I', true) if turkish => out.push('ı'),
            ('İ', true) if turkish => out.push('i'),
            ('i', false) if turkish => out.push('İ'),
            (_, true) => out.extend(c.to_lowercase()),
            (_, false) => out.extend(c.to_uppercase()),
        }
        inside = c.is_alphanumeric() || inside && matches!(c, '\'' | '’' | '\u{300}'..='\u{36f}');
    }
    out
}

pub const FUNCTIONS: &[Function] = &[
    Function {
        name: "title",
        about: "A capital letter at the start of each word, and small ones after it.",
        example: "title(\"new york, JEAN-luc's\")",
        gives: "New York, Jean-Luc's",
        code: Code::StrToStr(|s| title(s, false)),
    },
    Function {
        name: "title",
        about: "The same, with the Turkish pairs İ i and I ı.",
        example: "title(\"istanbul IĞDIR\", \"tr\")",
        gives: "İstanbul Iğdır",
        code: Code::Str2ToStr(|s, language| {
            if language != "tr" {
                crate::host::stop("`title` has a second value only for Turkish, which is \"tr\"");
            }
            title(s, true)
        }),
    },
];
