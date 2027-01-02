//! How a file writes numbers and dates: `load "sales.csv" with amount: float "1.234,5"`. An example
//! shows the marks of a number, and words the order of a date. Nothing is guessed: a value that is
//! written in another way does not fit.
use crate::csv::{to_float, to_int};
use crate::date::{self, DAY};
use crate::types::Base;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Form {
    /// As the script has it.
    pub text: String,
    pub base: Base,
    kind: Kind,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Kind {
    Number { thousands: Option<char>, decimal: Option<char> },
    Date(Vec<Piece>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Piece {
    /// The place of a word in `WORDS`.
    Number(usize),
    Mark(char),
}

const WORDS: [&str; 6] = ["year", "month", "day", "hour", "minute", "second"];

/// The forms that a hint tries, by type.
const USUAL: [(Base, &[&str]); 4] = [
    (Base::Float, &["1234,5", "1.234,5", "1,234.5", "1 234,5", "1'234.5"]),
    (Base::Int, &["1.234", "1,234", "1 234", "1'234"]),
    (
        Base::Date,
        &["day/month/year", "month/day/year", "day.month.year", "day-month-year", "year/month/day"],
    ),
    (
        Base::Time,
        &[
            "day/month/year hour:minute",
            "month/day/year hour:minute",
            "day.month.year hour:minute",
            "day/month/year hour:minute:second",
            "month/day/year hour:minute:second",
            "day.month.year hour:minute:second",
        ],
    ),
];

/// One sign for all that look the same.
fn plain(mark: char) -> char {
    match mark {
        '\u{a0}' | '\u{202f}' | '\u{2009}' => ' ',
        '\u{2019}' => '\'',
        c => c,
    }
}

/// The digits without the marks between thousands, or nothing if one is in a wrong place.
fn joined(digits: &str, mark: Option<char>) -> Option<String> {
    let is_mark = |c: char| Some(plain(c)) == mark;
    let parts: Vec<&str> = digits.split(is_mark).collect();
    let fits = |(i, part): (usize, &&str)| {
        part.bytes().all(|b| b.is_ascii_digit())
            && match (parts.len(), i) {
                (1, _) => !part.is_empty(),
                (_, 0) => (1..=3).contains(&part.len()),
                _ => part.len() == 3,
            }
    };
    parts.iter().enumerate().all(fits).then(|| parts.concat())
}

impl Form {
    /// Reads how a script says that values are written. An error is a message and a help.
    pub fn new(text: &str, base: Base) -> Result<Form, (String, String)> {
        let kind = match base {
            Base::Float | Base::Int => number(text, base)?,
            Base::Date | Base::Time => dates(text, base)?,
            _ => {
                return Err((
                    "only numbers and dates can be written in several ways".into(),
                    "leave out the text after the type".into(),
                ));
            }
        };
        Ok(Form { text: text.into(), base, kind })
    }

    /// The value of a text, if it is written like this.
    pub fn value(&self, text: &str) -> Option<i64> {
        match &self.kind {
            Kind::Number { thousands, decimal } => {
                let sign = if text.starts_with('-') { "-" } else { "" };
                let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
                let (whole, part) = match decimal.and_then(|d| digits.split_once(d)) {
                    Some((whole, part)) => (whole, Some(part)),
                    None => (digits, None),
                };
                let whole = joined(whole, *thousands)?;
                if self.base == Base::Int {
                    return to_int(&format!("{sign}{whole}"));
                }
                let part = part.map_or(Some("0"), |p| joined(p, None).map(|_| p))?;
                to_float(&format!("{sign}{whole}.{part}")).map(|v| v.to_bits() as i64)
            }
            Kind::Date(pieces) => {
                let mut rest = text;
                let mut found = [0i64; WORDS.len()];
                for (i, piece) in pieces.iter().enumerate() {
                    match piece {
                        Piece::Mark(mark) => {
                            let c = rest.chars().next().filter(|c| plain(*c) == *mark)?;
                            rest = &rest[c.len_utf8()..];
                        }
                        Piece::Number(word) => {
                            let most = if *word == 0 { 4 } else { 2 };
                            // Without a mark beside it, only its length says what a number is.
                            let beside = |i: usize| matches!(pieces.get(i), Some(Piece::Number(_)));
                            let is_full = *word == 0 || beside(i + 1) || i > 0 && beside(i - 1);
                            let len =
                                rest.bytes().take(most).take_while(u8::is_ascii_digit).count();
                            if len == 0 || is_full && len < most {
                                return None;
                            }
                            found[*word] = rest[..len].parse().ok()?;
                            rest = &rest[len..];
                        }
                    }
                }
                let [year, month, day, hour, minute, second] = found;
                let date = date::from_parts(year, month, day);
                // Dates that do not exist come back as another one.
                let exists = year > 0
                    && (1..=12).contains(&month)
                    && date::parts(date) == (year, month, day);
                if !rest.is_empty() || !exists || hour > 23 || minute > 59 || second > 59 {
                    return None;
                }
                Some(match self.base {
                    Base::Time => date * DAY + ((hour * 60 + minute) * 60 + second) * 1_000_000,
                    _ => date,
                })
            }
        }
    }
}

fn number(text: &str, base: Base) -> Result<Kind, (String, String)> {
    let help = match base {
        Base::Int => "show the mark between thousands, as in \"1.234\"",
        _ => {
            "show the marks of the file in a number with a fraction, as in \"1.234,5\" or \"1234,5\""
        }
    };
    let wrong = |m: String| (m, help.to_string());
    let shown = || format!("\"{}\"", text.escape_debug());
    let mut marks: Vec<char> = text.chars().filter(|c| !c.is_ascii_digit()).map(plain).collect();
    if marks.iter().any(|m| !['.', ',', ' ', '\''].contains(m)) {
        return Err(wrong(format!(
            "{} is not a number that shows how others are written",
            shown()
        )));
    }
    let decimal = if base == Base::Float { marks.pop() } else { None };
    marks.dedup();
    if (marks.is_empty() && decimal.is_none()) || (marks.is_empty() && base == Base::Int) {
        return Err(wrong(format!(
            "{} has no mark, so it does not show how numbers are written",
            shown()
        )));
    }
    let thousands = marks.first().copied();
    if marks.len() > 1 || thousands.is_some() && thousands == decimal {
        return Err(wrong(format!("{} does not show which mark is which", shown())));
    }
    if decimal.is_some_and(|d| !['.', ','].contains(&d)) {
        return Err(wrong(format!(
            "the last mark in {} should be the decimal point or comma",
            shown()
        )));
    }
    if let (None, Some(d)) = (thousands, decimal)
        && text.split_once(d).is_some_and(|(_, part)| part.len() == 3)
    {
        return Err((
            format!("{} can be read in two ways", shown()),
            format!(
                "write \"1234{d}5\" if `{d}` comes before a fraction, or \"1{d}234{}5\" if it is between thousands",
                if d == '.' { ',' } else { '.' }
            ),
        ));
    }
    let kind = Kind::Number { thousands, decimal };
    let form = Form { text: String::new(), base, kind };
    match form.value(text) {
        Some(_) => Ok(form.kind),
        None => {
            Err(wrong(format!("{} is not a number that shows how others are written", shown())))
        }
    }
}

fn dates(text: &str, base: Base) -> Result<Kind, (String, String)> {
    let example = match base {
        Base::Time => "\"day/month/year hour:minute\"",
        _ => "\"day/month/year\"",
    };
    let help = || format!("write the order with words, as in {example}");
    let mut pieces = Vec::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if let Some(word) = WORDS.iter().position(|w| rest.starts_with(w)) {
            if pieces.contains(&Piece::Number(word)) {
                return Err((format!("`{}` is there twice", WORDS[word]), help()));
            }
            pieces.push(Piece::Number(word));
            rest = &rest[WORDS[word].len()..];
        } else if c.is_alphanumeric() || c == '%' {
            let message = format!("\"{}\" does not say how a date is written", text.escape_debug());
            let help =
                format!("{}; the words are year, month, day, hour, minute and second", help());
            return Err((message, help));
        } else {
            pieces.push(Piece::Mark(plain(c)));
            rest = &rest[c.len_utf8()..];
        }
    }
    let has = |word: usize| pieces.contains(&Piece::Number(word));
    if let Some(word) = (0..3).find(|w| !has(*w)) {
        return Err((format!("the {} is missing in this order", WORDS[word]), help()));
    }
    let has_time = (3..6).any(has);
    match base {
        Base::Date if has_time => Err((
            "a `date` has no time of day".into(),
            "use `datetime` for a day with a time".into(),
        )),
        Base::Time if has(5) && !has(4) || has(4) && !has(3) || !has_time => {
            Err(("the order needs at least the hour".into(), help()))
        }
        _ => Ok(Kind::Date(pieces)),
    }
}

/// The usual forms for a type.
pub fn usual(base: Base) -> Vec<Form> {
    let texts = USUAL.iter().find(|u| u.0 == base).map_or(&[][..], |u| u.1);
    texts.iter().map(|t| Form::new(t, base).unwrap()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn float(form: &str, text: &str) -> Option<f64> {
        Form::new(form, Base::Float).unwrap().value(text).map(|v| f64::from_bits(v as u64))
    }

    #[test]
    fn numbers() {
        assert_eq!(float("1.234,5", "-1.234.567,25"), Some(-1234567.25));
        assert_eq!(float("1.234,5", "1234567,25"), Some(1234567.25));
        assert_eq!(float("1.234,5", "1.234"), Some(1234.0));
        assert_eq!(float("1 234,5", "1\u{202f}234,5"), Some(1234.5));
        assert_eq!(float("1'234.5", "1’234.5"), Some(1234.5));
        for wrong in [
            "1.23",
            "1,234.5",
            "12.34,5",
            "1.234,",
            ",5",
            "",
            "-",
            "1.234,5,6",
            "1,5e3",
            "007,5",
            "1 234,5",
        ] {
            assert_eq!(float("1.234,5", wrong), None, "{wrong}");
        }
        assert_eq!(float("1234,5", "1.234"), None);
        let int = Form::new("1.234", Base::Int).unwrap();
        assert_eq!(
            (int.value("-12.345"), int.value("12.34"), int.value("7")),
            (Some(-12345), None, Some(7))
        );
        for wrong in ["1,234", "1234", "", "1.234.5", "a", "1.2,3,4", "1 5", "1,2345,6"] {
            assert!(Form::new(wrong, Base::Float).is_err(), "{wrong}");
        }
        assert!(Form::new("1234", Base::Int).is_err() && Form::new("1.234,5", Base::Int).is_err());
    }

    #[test]
    fn dates() {
        let day = Form::new("day/month/year", Base::Date).unwrap();
        assert_eq!(day.value("31/12/2026"), date::parse("2026-12-31"));
        assert_eq!(day.value("3/4/2026"), date::parse("2026-04-03"));
        for wrong in [
            "12/31/2026",
            "31/12/26",
            "30/02/2026",
            "31/12/2026 ",
            "31-12-2026",
            "0/1/2026",
            "1/0/2026",
        ] {
            assert_eq!(day.value(wrong), None, "{wrong}");
        }
        let short = Form::new("yearmonthday", Base::Date).unwrap();
        assert_eq!(
            (short.value("20261231"), short.value("2026123")),
            (date::parse("2026-12-31"), None)
        );
        let time = Form::new("day.month.year hour:minute", Base::Time).unwrap();
        assert_eq!(time.value("31.12.2026 9:05"), date::parse_time("2026-12-31 09:05"));
        assert_eq!(time.value("31.12.2026 24:00"), None);
        for wrong in [
            "dd/mm/yyyy",
            "%d/%m/%Y",
            "day/month",
            "day/day/month/year",
            "day/month/year hour:minute",
        ] {
            assert!(Form::new(wrong, Base::Date).is_err(), "{wrong}");
        }
        assert!(Form::new("day/month/year", Base::Time).is_err());
        (0..4).for_each(|i| assert!(!usual(USUAL[i].0).is_empty()));
    }
}
