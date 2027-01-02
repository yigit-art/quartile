use crate::date;
use crate::diag::{Error, Result, Span, err, err_help};
use crate::hints;

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Int(i64),
    Float(f64),
    Str(String),
    Date(i64),
    /// A date with a time.
    Time(i64),
    /// A name or keyword. Backquoted names are never keywords.
    Ident(String),
    Quoted(String),
    Sym(&'static str),
    Newline,
    Eof,
}

const SYMBOLS: &[&str] = &[
    "|>", "->", "==", "!=", "<=", ">=", "??", "..", "//", "+", "-", "*", "/", "%", "<", ">", "=",
    "(", ")", "{", "}", "[", "]", ",", ":", "?",
];

pub fn lex(src: &str) -> Result<Vec<(Tok, Span)>> {
    let bytes = src.as_bytes();
    let mut out: Vec<(Tok, Span)> = Vec::new();
    let mut i = 0;
    // Newlines inside ( ) and [ ] are not statement ends.
    let mut open: Vec<&str> = Vec::new();
    while i < bytes.len() {
        let start = i;
        let c = src[i..].chars().next().unwrap();
        let tok = if c == '\n' {
            i += 1;
            if matches!(open.last(), Some(&"(") | Some(&"[")) {
                continue;
            }
            Tok::Newline
        } else if c.is_whitespace() {
            i += c.len_utf8();
            continue;
        } else if c == '#' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        } else if c.is_ascii_digit() {
            let digits = |i: &mut usize| {
                while *i < bytes.len() && (bytes[*i].is_ascii_digit() || bytes[*i] == b'_') {
                    *i += 1;
                }
            };
            digits(&mut i);
            let mut float = false;
            if bytes.get(i) == Some(&b'.') && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
                float = true;
                i += 1;
                digits(&mut i);
            }
            if matches!(bytes.get(i), Some(b'e' | b'E')) {
                let mut j = i + 1;
                if matches!(bytes.get(j), Some(b'+' | b'-')) {
                    j += 1;
                }
                if bytes.get(j).is_some_and(u8::is_ascii_digit) {
                    float = true;
                    i = j;
                    digits(&mut i);
                }
            }
            let text = src[start..i].replace('_', "");
            let span = Span { start, end: i };
            if float {
                let v: f64 = text.parse().unwrap();
                if v.is_infinite() {
                    return err(span, "this number is too large for a float");
                }
                Tok::Float(v)
            } else {
                match text.parse() {
                    Ok(v) => Tok::Int(v),
                    Err(_) => {
                        return err_help(
                            span,
                            "this whole number does not fit in 64 bits",
                            "write it with a decimal point to use a float",
                        );
                    }
                }
            }
        } else if c == '@' {
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-') {
                i += 1;
            }
            let word = |b: &u8| b.is_ascii_alphanumeric() || *b == b':';
            let clock = |b: &[u8]| matches!(b, [b' ', h, m, b':', ..] if h.is_ascii_digit() && m.is_ascii_digit());
            if i == start + 11 && clock(&bytes[i..]) {
                i += 1;
            }
            if i > start + 11 {
                while bytes.get(i).is_some_and(word)
                    || bytes.get(i) == Some(&b'.')
                        && bytes.get(i + 1).is_some_and(u8::is_ascii_digit)
                {
                    i += 1;
                }
            }
            let text = &src[start + 1..i];
            match (date::parse(text), date::parse_time(text)) {
                (Some(v), _) => Tok::Date(v),
                (_, Some(v)) => Tok::Time(v),
                _ if text.len() > 10
                    && date::parse(text.get(..10).unwrap_or_default()).is_some() =>
                {
                    return err_help(
                        Span { start, end: i },
                        "this is not a date with a time",
                        "write the time in hours and minutes, such as `@2026-12-31 14:30`, or with seconds",
                    );
                }
                _ => {
                    return err_help(
                        Span { start, end: i },
                        "this is not a date",
                        "write year, month and day, such as `@2026-12-31`",
                    );
                }
            }
        } else if c == 'r' && bytes.get(i + 1) == Some(&b'"') {
            // Backslashes mean themselves, as patterns need them.
            let text = &src[i + 2..];
            let Some(len) = text.find(['"', '\n']).filter(|n| text.as_bytes()[*n] == b'"') else {
                return err(Span { start, end: i + 2 }, "this text is missing its closing quote");
            };
            i += len + 3;
            Tok::Str(text[..len].into())
        } else if c == '"' {
            i += 1;
            let mut text = String::new();
            // SQL is often longer than a line.
            let long = matches!(out.last(), Some((Tok::Ident(w), _)) if w == "query");
            loop {
                match src[i..].chars().next() {
                    Some('\r') if long => i += 1,
                    Some('\n') if long => {
                        text.push('\n');
                        i += 1;
                    }
                    None | Some('\n') => {
                        return err(
                            Span { start, end: i },
                            "this text is missing its closing quote",
                        );
                    }
                    Some('"') => {
                        i += 1;
                        break;
                    }
                    Some('\\') => {
                        let next = src[i + 1..].chars().next();
                        text.push(match next {
                            Some('n') => '\n',
                            Some('t') => '\t',
                            Some('"') => '"',
                            Some('\\') => '\\',
                            _ => {
                                return err_help(
                                    Span { start: i, end: i + 1 },
                                    "unknown escape",
                                    "the escapes are \\n, \\t, \\\" and \\\\; in r\"...\", backslashes mean themselves",
                                );
                            }
                        });
                        i += 2;
                    }
                    Some(ch) => {
                        text.push(ch);
                        i += ch.len_utf8();
                    }
                }
            }
            Tok::Str(text)
        } else if c == '`' {
            let Some(len) = src[i + 1..].find(['`', '\n']).filter(|n| bytes[i + 1 + n] == b'`')
            else {
                return err(
                    Span { start, end: i + 1 },
                    "this name is missing its closing backquote",
                );
            };
            i += len + 2;
            Tok::Quoted(src[start + 1..i - 1].to_string())
        } else if c.is_alphabetic() || c == '_' {
            while let Some(ch) =
                src[i..].chars().next().filter(|c| c.is_alphanumeric() || *c == '_')
            {
                i += ch.len_utf8();
            }
            Tok::Ident(src[start..i].to_string())
        } else if let Some(sym) = SYMBOLS.iter().find(|s| src[i..].starts_with(**s)) {
            i += sym.len();
            match *sym {
                "(" | "[" | "{" => open.push(sym),
                ")" | "]" | "}" => {
                    open.pop();
                }
                _ => {}
            }
            Tok::Sym(sym)
        } else {
            return Err(Error {
                message: format!("unexpected character `{c}`"),
                span: Span { start, end: i + c.len_utf8() },
                help: hints::character(&src[i..]).map(str::to_string),
                notes: Vec::new(),
            });
        };
        out.push((tok, Span { start, end: i }));
    }
    let end = Span { start: src.len(), end: src.len() };
    out.push((Tok::Newline, end));
    out.push((Tok::Eof, end));
    Ok(out)
}
