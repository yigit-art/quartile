use super::{Code, Function};

/// An apostrophe is inside a word, as in "don't", and so are accents that are characters of their own.
fn title(s: &str) -> String {
    let mut inside = false;
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match inside {
            true => out.extend(c.to_lowercase()),
            false => out.extend(c.to_uppercase()),
        }
        inside = c.is_alphanumeric() || inside && matches!(c, '\'' | '’' | '\u{300}'..='\u{36f}');
    }
    out
}

pub const FUNCTIONS: &[Function] = &[Function {
    name: "title",
    about: "A capital letter at the start of each word, and small ones after it.",
    example: "title(\"new york, JEAN-luc's\")",
    gives: "New York, Jean-Luc's",
    code: Code::StrToStr(title),
}];
