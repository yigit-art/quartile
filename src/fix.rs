//! `quartile fix`: a script that cleans a file, from what `inspect` finds in it.
//!
//! Steps that only change how a value is written are switched on. Everything that
//! would lose rows, columns or values is written as a comment, for the user to decide.
use crate::ast::Part;
use crate::complete::is_plain;
use crate::csv::{to_float, to_int};
use crate::date;
use crate::inspect::{Finding, is_stand_in};

/// What to do about a finding.
pub struct Fix {
    /// The place among the other steps.
    pub order: Order,
    pub on: bool,
    /// Steps without `|>`. There are none if only the user can know what is right.
    pub steps: Vec<String>,
    /// What to know about them.
    pub note: String,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Order {
    Trim,
    Spelling,
    Convert,
    StandIn,
    Empty,
    Copies,
    Repeats,
    Missing,
    Far,
}

impl Fix {
    pub fn on(order: Order, steps: Vec<String>) -> Fix {
        Fix { order, on: true, steps, note: String::new() }
    }

    pub fn ask(order: Order, steps: Vec<String>, note: &str) -> Fix {
        Fix { order, on: false, steps, note: note.into() }
    }
}

pub struct Script {
    pub text: String,
    /// How many findings have steps that are switched on, and how many do not.
    pub on: usize,
    pub ask: usize,
}

/// Whether a script can name a column. There is no way to write a backquote in a name.
pub fn can_name(column: &str) -> bool {
    !column.contains(['`', '\n'])
}

/// The name of a column, as it is written in a script.
pub fn name(column: &str) -> String {
    if is_plain(column) { column.into() } else { format!("`{column}`") }
}

/// A text, as it is written in a script.
pub fn literal(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\n' => out += "\\n",
            '\t' => out += "\\t",
            '"' | '\\' => out.extend(['\\', c]),
            _ => out.push(c),
        }
    }
    out + "\""
}

pub fn list<'a>(texts: impl Iterator<Item = &'a str>) -> String {
    let texts: Vec<String> = texts.map(literal).collect();
    format!("[{}]", texts.join(", "))
}

/// Writes `|> derive` for a text column, where `e` uses the column as `x`.
fn derive(column: &str, e: impl Fn(&str) -> String, maybe: bool) -> String {
    let n = name(column);
    let x = if maybe { format!("({n} ?? \"\")") } else { n.clone() };
    format!("derive {n} = {}", e(&x))
}

/// Brackets around the only argument of a call are not needed.
fn bare(x: &str) -> &str {
    x.strip_prefix('(').and_then(|x| x.strip_suffix(')')).unwrap_or(x)
}

/// Applies a function that gives a text. An empty result is a missing value, if there are any.
fn apply(function: &str, column: &str, maybe: bool, empty: bool) -> String {
    let e = |x: &str| match format!("{function}({})", bare(x)) {
        call if maybe || empty => format!("if {call} == \"\" {{ missing }} else {{ {call} }}"),
        call => call,
    };
    derive(column, e, maybe)
}

pub fn trim(column: &str, maybe: bool, empty: bool) -> String {
    apply("trim", column, maybe, empty)
}

pub fn lower(column: &str, maybe: bool) -> String {
    apply("lower", column, maybe, false)
}

/// Puts `to` where one of `from` is.
pub fn replace(column: &str, from: &[&str], to: &str, maybe: bool) -> String {
    let (n, from) = (name(column), list(from.iter().copied()));
    derive(column, |x| format!("if {x} in {from} {{ {} }} else {{ {n} }}", literal(to)), maybe)
}

pub fn without(column: &str, words: &[&str], maybe: bool) -> String {
    let (n, words) = (name(column), list(words.iter().copied()));
    derive(
        column,
        |x| format!("if lower(trim({})) in {words} {{ missing }} else {{ {n} }}", bare(x)),
        maybe,
    )
}

/// A way to read texts as another type.
struct Reading {
    /// What to do with `x`.
    code: String,
    /// The texts that it cannot read.
    fails: Vec<String>,
    note: String,
    /// Whether the texts could also mean something else.
    unsure: bool,
}

/// Whether the digits of a number are in groups of three, with `sep` between them.
fn in_groups(s: &str, sep: char, point: char) -> bool {
    let s = s.strip_prefix(['-', '+']).unwrap_or(s);
    let (whole, rest) = s.split_once(point).unwrap_or((s, "0"));
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let mut groups = whole.split(sep);
    let first = groups.next().unwrap_or_default();
    let mut rest_of = groups.peekable();
    let grouped = rest_of.peek().is_some();
    digits(rest)
        && digits(first)
        && (!grouped || first.len() <= 3)
        && rest_of.all(|g| g.len() == 3 && digits(g))
}

const CURRENCIES: &[char] = &['$', '€', '£', '₺', '¥', '₹'];

/// A way of writing numbers, and what turns it into the usual one.
type Style<'a> = (&'a dyn Fn(&str) -> bool, &'a [(&'a str, &'a str)]);

fn numbers(texts: &[&str]) -> Result<Reading, String> {
    let mut signs: Vec<char> =
        texts.iter().flat_map(|t| t.chars()).filter(|c| CURRENCIES.contains(c)).collect();
    signs.sort_unstable();
    signs.dedup();
    if signs.len() > 1 {
        let signs: Vec<String> = signs.iter().map(char::to_string).collect();
        return Err(format!(
            "There is more than one currency ({}), so these numbers do not belong together as they are.",
            signs.join(" ")
        ));
    }
    let percents = texts.iter().filter(|t| t.ends_with('%')).count();
    if percents > 0 && percents < texts.len() {
        return Err("Some values have a % and some do not, so look at what they mean first.".into());
    }
    let mut affixes: Vec<String> = signs.iter().map(char::to_string).collect();
    if percents > 0 {
        affixes.push("%".into());
    }
    let strip = |t: &str| {
        let mut t = t.to_string();
        for a in &affixes {
            t = t.replace(a, "");
        }
        t.trim().to_string()
    };
    let bodies: Vec<String> = texts.iter().map(|t| strip(t)).collect();
    let styles: [Style; 5] = [
        (&|s| to_int(s).is_some() || to_float(s).is_some(), &[]),
        (&|s| in_groups(s, ',', '.'), &[(",", "")]),
        (&|s| in_groups(s, '.', ','), &[(".", ""), (",", ".")]),
        (&|s| in_groups(s, ' ', '.'), &[(" ", "")]),
        (&|s| in_groups(s, '\u{a0}', ','), &[("\u{a0}", ""), (",", ".")]),
    ];
    let fails = |s: &Style| bodies.iter().filter(|b| !s.0(b)).count();
    let best = styles.iter().min_by_key(|s| fails(s)).unwrap();
    let change = |t: &str| best.1.iter().fold(t.to_string(), |t, (a, b)| t.replace(a, b));
    let read = |b: &str| {
        best.0(b) && to_float(&change(b)).or(to_int(&change(b)).map(|v| v as f64)).is_some()
    };
    let good: Vec<String> = bodies.iter().filter(|b| read(b)).map(|b| change(b)).collect();
    let whole = good.iter().all(|b| to_int(b).is_some());
    let mut code = "x".to_string();
    for (a, b) in affixes.iter().map(|a| (a.as_str(), "")).chain(best.1.iter().copied()) {
        code = format!("replace({code}, {}, {})", literal(a), literal(b));
    }
    code = format!("{}({code})", if whole { "to_int" } else { "to_float" });
    let (mut note, mut unsure) = (String::new(), false);
    // Prices do not have three decimals.
    let comma = best.1.first() == Some(&(",", "")) && fails(best) == fails(&styles[2]);
    if comma && signs.is_empty() {
        unsure = true;
        let example = texts.iter().find(|t| t.contains(',')).unwrap_or(&"");
        note = format!(
            "This takes the comma in {example:?} for a separator of thousands. If it is a decimal comma, \
             write replace(..., \",\", \".\") and to_float instead."
        );
    }
    if percents > 0 {
        note = format!("12% becomes 12, not 0.12. {note}");
    }
    let fails = texts.iter().zip(&bodies).filter(|(_, b)| !read(b));
    Ok(Reading { code, fails: fails.map(|(t, _)| t.to_string()).collect(), note, unsure })
}

/// Where year, month and day are in a date such as 31/12/2026.
#[derive(Clone, Copy, PartialEq)]
enum Parts {
    YearFirst,
    DayFirst,
    MonthFirst,
}

fn parse_date(s: &str, parts: Parts) -> Option<i64> {
    let b = s.as_bytes();
    let between = |i: usize, j: usize| b[i] == b[j] && matches!(b[i], b'/' | b'.' | b'-');
    if b.len() != 10 || !s.is_ascii() {
        return None;
    }
    let (y, m, d) = match parts {
        Parts::YearFirst if between(4, 7) => (&s[..4], &s[5..7], &s[8..]),
        Parts::DayFirst if between(2, 5) => (&s[6..], &s[3..5], &s[..2]),
        Parts::MonthFirst if between(2, 5) => (&s[6..], &s[..2], &s[3..5]),
        _ => return None,
    };
    date::parse(&format!("{y}-{m}-{d}"))
}

/// Whether a text is a date, but not in the way that Quartile reads by itself.
pub fn is_other_date(s: &str) -> bool {
    let any = [Parts::YearFirst, Parts::DayFirst, Parts::MonthFirst];
    date::parse(s).is_none() && any.iter().any(|p| parse_date(s, *p).is_some())
}

fn other_dates(texts: &[&str]) -> Reading {
    let all = [Parts::YearFirst, Parts::DayFirst, Parts::MonthFirst];
    let fails = |p: &Parts| texts.iter().filter(|t| parse_date(t, *p).is_none()).count();
    let best = *all.iter().min_by_key(|p| fails(p)).unwrap();
    let code = match best {
        Parts::YearFirst => "slice(x, 0, 4) + \"-\" + slice(x, 5, 2) + \"-\" + slice(x, 8, 2)",
        Parts::DayFirst => "slice(x, 6, 4) + \"-\" + slice(x, 3, 2) + \"-\" + slice(x, 0, 2)",
        Parts::MonthFirst => "slice(x, 6, 4) + \"-\" + slice(x, 0, 2) + \"-\" + slice(x, 3, 2)",
    };
    let (mut note, mut unsure) = (String::new(), false);
    if best == Parts::DayFirst && fails(&best) == fails(&Parts::MonthFirst) {
        unsure = true;
        note = format!(
            "This takes {:?} for day, month, year. If the month is first, swap 3 and 0.",
            texts.iter().find(|t| parse_date(t, best).is_some()).unwrap_or(&"")
        );
    }
    Reading {
        code: format!("to_date({code})"),
        fails: texts
            .iter()
            .filter(|t| parse_date(t, best).is_none())
            .map(|t| t.to_string())
            .collect(),
        note,
        unsure,
    }
}

#[derive(Clone, Copy)]
pub enum Kind {
    Number,
    Date,
    Time,
    OtherDate,
}

/// Turns a column of texts into numbers or dates. `texts` are its different values.
pub fn convert<'a>(
    column: &str,
    texts: impl Iterator<Item = &'a str>,
    kind: Kind,
    maybe: bool,
) -> Fix {
    let all: Vec<&str> = texts.collect();
    // The functions that read numbers and dates do not mind spaces, but `slice` does.
    let spaced = matches!(kind, Kind::OtherDate) && all.iter().any(|t| t.trim() != *t);
    let texts: Vec<&str> =
        all.iter().map(|t| t.trim()).filter(|t| !t.is_empty() && !is_stand_in(t)).collect();
    let simple = |code: &str, read: &dyn Fn(&str) -> bool| Reading {
        code: code.into(),
        fails: texts.iter().filter(|t| !read(t)).map(|t| t.to_string()).collect(),
        note: String::new(),
        unsure: false,
    };
    let reading = match kind {
        Kind::Number => match numbers(&texts) {
            Ok(r) => r,
            Err(why) => return Fix::ask(Order::Convert, Vec::new(), &why),
        },
        Kind::Date => simple("to_date(x)", &|t| date::parse(t).is_some()),
        Kind::Time => simple("to_datetime(x)", &|t| date::parse_time(t).is_some()),
        Kind::OtherDate => other_dates(&texts),
    };
    let text = |x: &str| {
        let x = if spaced { format!("trim({})", bare(x)) } else { bare(x).to_string() };
        reading.code.replace('x', &x)
    };
    let step = derive(column, text, maybe);
    let mut fails = reading.fails;
    fails.sort_unstable();
    fails.dedup();
    let mut note = reading.note;
    if !fails.is_empty() {
        let some: Vec<String> = fails.iter().take(5).map(|f| format!("{f:?}")).collect();
        let more = match fails.len() {
            n if n > 5 => format!(" and {} others", n - 5),
            _ => String::new(),
        };
        note = format!("{} would become missing. {note}", some.join(", ") + &more);
    }
    let note = note.trim();
    let on = fails.is_empty() && !reading.unsure;
    Fix { order: Order::Convert, on, steps: vec![step], note: note.into() }
}

/// Writes a comment on lines that are not too long.
fn comment(out: &mut String, text: &str) {
    let mut line = String::from("    #");
    for word in text.split(' ') {
        if line.chars().count() + word.chars().count() > 98 && line.len() > 5 {
            *out += &(line + "\n");
            line = "    #".into();
        }
        line += " ";
        line += word;
    }
    *out += &(line + "\n");
}

/// The script. `load` is how it names the file, `to` is the file that it makes.
pub fn script(shown: &str, load: &str, part: &Part, to: &str, findings: Vec<Finding>) -> Script {
    let mut fixes: Vec<(String, Fix)> =
        findings.into_iter().filter_map(|f| Some((f.text, f.fix?))).collect();
    fixes.sort_by_key(|f| (!f.1.on, f.1.order));
    let on = fixes.iter().filter(|f| f.1.on).count();
    let mut out = format!(
        "# Cleans {}. Made by `quartile fix`: read it, and change what does not fit.\n\
         # The file stays as it is, and the result goes to {}.\n\n\
         load {}{}\n",
        shown.escape_debug(),
        to.escape_debug(),
        literal(load),
        match part {
            Part::Sheet(s) => format!(" sheet {}", literal(s)),
            Part::Table(t) => format!(" table {}", literal(t)),
            _ => String::new(),
        }
    );
    let mut asked = false;
    for (text, fix) in &fixes {
        out += "\n";
        if !fix.on && !std::mem::replace(&mut asked, true) {
            comment(
                &mut out,
                "The rest needs your decision, because rows, columns or values could get lost. \
                 Remove the `#` in front of a step to use it.",
            );
            out += "\n";
        }
        comment(&mut out, text);
        if !fix.note.is_empty() {
            comment(&mut out, &fix.note);
        }
        for step in &fix.steps {
            out += &format!("    {}|> {step}\n", if fix.on { "" } else { "# " });
        }
    }
    out += &format!("\n    |> save {}\n", literal(to));
    Script { text: out, on, ask: fixes.len() - on }
}
