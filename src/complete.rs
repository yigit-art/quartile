//! What can be written at a place in a script, for editors.
//!
//! The script up to that place is finished with a marker and checked against
//! its data like any other. Where the compiler meets the marker, it knows
//! which columns there are.
use crate::ast::Program;
use crate::check::{self, Given};
use crate::files;
use crate::import;
use crate::json::quote;
use crate::large;
use crate::lexer::{Tok, lex};
use crate::parser;
use crate::table::{Table, value_text};
use crate::types::*;
use crate::units;
use std::path::Path;
use std::sync::Arc;

/// Stands for the word that is being written.
pub const MARKER: &str = "__quartile_is_writing_here__";

#[derive(Debug)]
pub struct Offer {
    pub name: String,
    pub kind: &'static str,
    /// Its type, or how it is used.
    pub detail: String,
    pub about: String,
    pub origin: Option<(usize, usize)>,
}

impl Offer {
    pub fn new(kind: &'static str, name: &str, detail: &str, about: &str) -> Offer {
        let text = |s: &str| s.to_string();
        Offer { name: text(name), kind, detail: text(detail), about: text(about), origin: None }
    }

    pub fn column(field: &Field) -> Offer {
        let about = match field.seen {
            Some((missing, rows)) if missing > 0 => {
                format!("{missing} of {rows} rows have no value")
            }
            _ => String::new(),
        };
        let detail = field.ty.to_string();
        Offer { origin: field.origin, ..Offer::new("column", &field.name, &detail, &about) }
    }

    /// What to write for it. A call ends with its bracket.
    fn insert(&self) -> String {
        match self.kind {
            "function" if self.detail.contains("()") => format!("{}()", self.name),
            "function" => format!("{}(", self.name),
            "column" if !is_plain(&self.name) => format!("`{}`", self.name),
            _ => self.name.clone(),
        }
    }
}

pub fn is_plain(name: &str) -> bool {
    matches!(&lex(name).as_deref(), Ok([(Tok::Ident(word), _), ..]) if word == name)
        && !parser::RESERVED.contains(&name)
}

pub const STEPS: &[(&str, &str, &str)] = &[
    ("where", "where price > 10", "Keeps the rows that match."),
    ("derive", "derive paid = price * 2", "Adds or replaces columns."),
    ("select", "select a, b", "Keeps only these columns."),
    ("drop", "drop a", "Removes columns, or with `drop missing a` the rows without a value."),
    ("rename", "rename new = old", "Gives columns another name."),
    ("units", "units price: USD", "Says what numbers are in, so that mistakes are found."),
    ("sort", "sort -price, city", "Sorts the rows; `-` is largest first."),
    (
        "distinct",
        "distinct city",
        "Keeps the first row for each value, or of equal rows if no column is named.",
    ),
    ("take", "take 10", "Keeps the first rows."),
    ("describe", "describe price, size", "The main numbers of each column, or of all columns."),
    ("correlate", "correlate price, size", "How strongly columns go together."),
    ("covariance", "covariance price, size", "How much columns vary together."),
    ("regress", "regress price on size", "A linear model of one column by others."),
    ("compare", "compare revenue by variant", "The mean of each group, and how they differ."),
    ("bars", "bars revenue by city", "Draws a bar for each row."),
    ("boxes", "boxes price by city", "Draws how the values of each group are spread."),
    ("histogram", "histogram price", "Draws how many rows there are in each range."),
    ("plot", "plot revenue by day", "Draws a line or dots."),
    ("group", "group city { n = count() }", "One row for each group."),
    ("summarize", "summarize { n = count() }", "One row for the whole table."),
    ("compute", "compute mean(price)", "A single value instead of a table."),
    (
        "window",
        "window city { total = running_sum(price) }",
        "Adds columns that look at other rows, such as running totals.",
    ),
    ("pivot", "pivot city by year { sum(price) }", "Turns the values of a column into columns."),
    ("unpivot", "unpivot jan, feb to month, price", "Turns columns into rows."),
    (
        "complete",
        "complete day every day by city",
        "Adds a row for each day or month that no row has.",
    ),
    ("join", "join cities on city", "Adds the columns of matching rows of another table."),
    ("left_join", "left_join cities on city", "Like `join`, but keeps rows without a match."),
    (
        "expect",
        "expect price > 0, order is unique, city in cities",
        "Stops the script if the data is not like this, and shows the rows that are not.",
    ),
    ("show", "show", "Prints the first 20 rows."),
    ("save", "save \"out.csv\"", "Writes a file."),
];

/// Where a text stops.
enum Place {
    Code,
    /// In a text or a backquoted name that starts here.
    Text(usize),
    Quoted(usize),
    Comment,
}

fn place(src: &str) -> Place {
    let mut place = Place::Code;
    let mut chars = src.char_indices();
    while let Some((i, c)) = chars.next() {
        place = match (&place, c) {
            (Place::Code, '"') => Place::Text(i),
            (Place::Code, '`') => Place::Quoted(i),
            (Place::Code, '#') => Place::Comment,
            (Place::Text(_), '\\') => {
                chars.next();
                continue;
            }
            (Place::Text(_), '"') | (Place::Quoted(_), '`') | (_, '\n') => Place::Code,
            _ => continue,
        }
    }
    place
}

/// Everything that fits at the end of `src`, as JSON. `replace` is the number
/// of characters before the end that belong to the word being written.
pub fn complete(src: &str, dir: &Path, given: &[Given]) -> String {
    let (start, offers) = match place(src) {
        Place::Comment => (src.len(), Vec::new()),
        Place::Text(start) => (start, in_text(&src[..start], dir, given)),
        Place::Quoted(start) => {
            let mut offers = in_code(&src[..start], dir, given).0;
            offers.retain(|o| o.kind == "column");
            (start, offers)
        }
        Place::Code => {
            let word = |c: char| c.is_alphanumeric() || c == '_';
            let start = src.trim_end_matches(word).len();
            // A number is not the start of a name.
            let number = src[start..].starts_with(|c: char| c.is_numeric());
            (start, if number { Vec::new() } else { in_code(&src[..start], dir, given).0 })
        }
    };
    let items: Vec<String> = offers
        .iter()
        .map(|o| {
            format!(
                "{{\"name\": {}, \"kind\": {}, \"insert\": {}, \"detail\": {}, \"about\": {}}}",
                quote(&o.name),
                quote(o.kind),
                quote(&o.insert()),
                quote(&o.detail),
                quote(&o.about)
            )
        })
        .collect();
    format!("{{\"replace\": {}, \"items\": [{}]}}", src[start..].chars().count(), items.join(", "))
}

type Offers = (Vec<Offer>, Vec<Arc<Table>>);

/// The functions that take a table, so that they work as a step.
fn own_steps(toks: &[&Tok]) -> Vec<String> {
    let name = |w: &[&Tok]| match w {
        [
            Tok::Ident(f),
            Tok::Ident(name),
            Tok::Sym("("),
            Tok::Ident(_),
            Tok::Sym(":"),
            Tok::Ident(t),
        ] if f == "fn" && t == "table" => Some(name.clone()),
        _ => None,
    };
    toks.windows(6).filter_map(name).collect()
}

/// `before` ends where a new word starts.
fn in_code(before: &str, dir: &Path, given: &[Given]) -> Offers {
    let none = (Vec::new(), Vec::new());
    let Ok(toks) = lex(before) else { return none };
    let toks: Vec<&Tok> = toks.iter().map(|t| &t.0).filter(|t| **t != Tok::Eof).collect();
    let last = toks.iter().rev().find(|t| ***t != Tok::Newline);
    if last == Some(&&Tok::Sym("|>")) {
        let steps = STEPS.iter().map(|(name, form, about)| Offer::new("step", name, form, about));
        let own = own_steps(&toks);
        let own = own.iter().map(|name| Offer::new("step", name, "a function of this script", ""));
        let mut all: Vec<Offer> = steps.chain(own).collect();
        for import in parser::imports(before) {
            let text = crate::host::read_file(&dir.join(&import.file)).unwrap_or_default();
            let Ok(toks) = lex(&String::from_utf8_lossy(&text)) else { continue };
            let toks: Vec<&Tok> = toks.iter().map(|t| &t.0).collect();
            for name in own_steps(&toks) {
                if import.names.iter().any(|n| n.text == name) {
                    all.push(Offer::new("step", &name, &format!("from {}", import.file), ""));
                }
            }
        }
        return (all, Vec::new());
    }
    // After `as`, and after a colon in `units`.
    let step = toks.iter().rposition(|t| **t == Tok::Sym("|>")).map(|i| toks[i + 1]);
    let in_units = matches!(step, Some(Tok::Ident(w)) if w == "units");
    if matches!(last, Some(Tok::Ident(w)) if w == "as")
        || in_units && matches!(last, Some(Tok::Sym(":")))
    {
        let own = toks.windows(2).filter_map(|w| match w {
            [Tok::Ident(f), Tok::Ident(name)] if f == "unit" => Some(name),
            _ => None,
        });
        let own = own.map(|name| Offer::new("unit", name, "a unit of this script", ""));
        let known = units::known().iter().map(|u| Offer::new("unit", u.name, u.size, u.about));
        return (own.chain(known).collect(), Vec::new());
    }
    let mut open = Vec::new();
    for t in &toks {
        match t {
            Tok::Sym(s @ ("(" | "[" | "{")) => open.push(*s),
            Tok::Sym(")" | "]" | "}") => {
                open.pop();
            }
            _ => {}
        }
    }
    let close: String = open
        .iter()
        .rev()
        .map(|s| match *s {
            "(" => ")",
            "[" => "]",
            _ => "}",
        })
        .collect();
    // What a step still needs after the word, so that the script can be read.
    const ENDS: &[&str] = &[
        "",
        "()",
        " { count() }",
        " { x = count() }",
        " by x { count() }",
        " by x",
        " on x",
        " to x, y",
        " every day",
        " = 1",
        ": m",
        " .. 1 { }",
    ];
    for end in ENDS {
        let script = format!("{before}{MARKER}{end}{close}");
        if let Ok(program) = parser::parse(&script) {
            return offers(&program, &script, dir, given);
        }
    }
    none
}

fn offers(program: &Program, script: &str, dir: &Path, given: &[Given]) -> Offers {
    let (mut offers, tables) = match parser::parse(script).map(|p| import::join(p, "", script, dir))
    {
        Ok(Ok(whole)) => check::offers(&whole.program, &whole.src, dir, given),
        _ => check::offers(program, script, dir, given),
    };
    for o in offers.iter_mut().filter(|o| o.about.is_empty()) {
        let Some((table, column)) = o.origin else { continue };
        let table = &tables[table];
        if table.large.is_some() {
            continue;
        }
        let base = table.schema[column].ty.base;
        let mut some: Vec<String> = Vec::new();
        for v in table.columns[column].iter().take(50).map(|v| value_text(base, *v)) {
            if some.len() < 4 && !some.contains(&v) {
                some.push(v);
            }
        }
        o.about = format!("such as {}", some.join(", "));
    }
    (offers, tables)
}

/// In a text, files after `load` and the values of a column that it is
/// compared with.
fn in_text(before: &str, dir: &Path, given: &[Given]) -> Vec<Offer> {
    let Ok(toks) = lex(before) else { return Vec::new() };
    let toks: Vec<_> =
        toks.into_iter().filter(|t| !matches!(t.0, Tok::Eof | Tok::Newline)).collect();
    let word = |i: usize, w: &str| matches!(&toks[i].0, Tok::Ident(s) if s == w);
    let n = toks.len();
    if n >= 1 && word(n - 1, "load") {
        return data_files(dir);
    }
    if n >= 3 && word(n - 1, "from") {
        return files_ending(dir, &["qtl"], "a script");
    }
    if n >= 3
        && word(n - 3, "load")
        && let Tok::Str(file) = &toks[n - 2].0
        && word(n - 1, "table")
    {
        let names = files::tables(&files::place(dir, file));
        return names.iter().map(|n| Offer::new("table", &quote(n), "a table", "")).collect();
    }
    // `city == "` or `by city in ["Lima", "`
    let column = match toks.iter().rposition(|t| t.0 == Tok::Sym("[")) {
        _ if n >= 2 && matches!(toks[n - 1].0, Tok::Sym("==" | "!=")) => n - 2,
        Some(open)
            if open >= 2
                && word(open - 1, "in")
                && toks[open..]
                    .iter()
                    .all(|t| matches!(t.0, Tok::Sym("[" | ",") | Tok::Str(_))) =>
        {
            open - 2
        }
        _ => return Vec::new(),
    };
    let (Tok::Ident(name) | Tok::Quoted(name), span) = &toks[column] else { return Vec::new() };
    let (offers, tables) = in_code(&before[..span.start], dir, given);
    let origin = offers.iter().find(|o| o.kind == "column" && o.name == *name);
    let Some((table, column)) = origin.and_then(|o| o.origin) else { return Vec::new() };
    let table = &tables[table];
    if table.schema[column].ty.base != Base::Str {
        return Vec::new();
    }
    let value = |v: i64| {
        let text = value_text(Base::Str, v);
        Offer::new("value", &quote(&text), &format!("a value of `{name}`"), "")
    };
    large::values(table, column, 1000).unwrap_or_default().into_iter().map(value).collect()
}

fn data_files(dir: &Path) -> Vec<Offer> {
    const ENDINGS: &[&str] = &[
        "csv", "tsv", "parquet", "pq", "json", "jsonl", "ndjson", "xlsx", "xlsm", "xlsb", "xls",
        "ods", "sqlite", "sqlite3", "db", "db3",
    ];
    files_ending(dir, ENDINGS, "a data file")
}

fn files_ending(dir: &Path, endings: &[&str], what: &str) -> Vec<Offer> {
    let dir = if dir.as_os_str().is_empty() { Path::new(".") } else { dir };
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else { return out };
    // Files next to the script and one folder further down.
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let inside = match entry.file_type() {
            Ok(t) if t.is_dir() => std::fs::read_dir(entry.path()).ok(),
            _ => None,
        };
        let mut names = vec![name.clone()];
        for file in inside.into_iter().flatten().flatten() {
            names.push(format!("{name}/{}", file.file_name().to_string_lossy()));
        }
        for name in names {
            let gzip = files::gzip_name(Path::new(&name)).ok().flatten();
            let plain = gzip.unwrap_or(Path::new(&name));
            let ending = plain.extension().unwrap_or_default().to_string_lossy();
            if endings.contains(&ending.to_lowercase().as_str()) {
                out.push(Offer::new("file", &quote(&name), what, ""));
            }
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_step_is_offered() {
        let names: Vec<&str> = STEPS.iter().map(|s| s.0).collect();
        assert_eq!(names, parser::STEPS);
    }

    /// The names that are offered at the end of a script in `tests/data`.
    fn at(script: &str) -> Vec<String> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
        let all = complete(script, &dir, &[]);
        let names = all.split("{\"name\": ").skip(1);
        names.map(|n| n.split(", \"kind\"").next().unwrap().trim_matches('"').into()).collect()
    }

    #[test]
    fn columns_are_those_at_that_step() {
        let people = ["name", "age", "city", "height", "active", "zip"];
        let load = "let people = load \"people.csv\"\npeople ";
        for step in [
            "|> where ",
            "|> where ag",
            "|> where (age ?? 0) > 3 and ",
            "|> derive x = upper(",
            "|> derive x = 1,\n  y = ",
            "|> select name, ",
            "|> drop missing ",
            "|> sort -",
            "|> group city { a = count(), b = max(",
            "|> window city {\n  a = count()\n  b = previous(",
            "|> compute max(",
            // `age` may be missing, which is an error of its own.
            "|> where age > 30 and ",
            "|> derive x = age + 1, y = ",
            "|> window { x = running_sum(age + ",
            "|> where `ag",
        ] {
            let found = at(&format!("{load}{step}"));
            assert_eq!(found.get(..6), Some(&people.map(String::from)[..]), "{step}");
        }
        for step in [
            "|> group ",
            "|> window ",
            "|> pivot ",
            "|> pivot name by ",
            "|> bars ",
            "|> compare height by ",
            "|> regress ",
            "|> unpivot age, ",
            "|> complete ",
            "|> rename x = ",
        ] {
            assert_eq!(at(&format!("{load}{step}")), people, "{step}");
        }
        let later = at(&format!("{load}|> group city {{ n = count() }} |> sort "));
        assert_eq!(later, ["city", "n"]);
        let own = at(&format!("{load}|> select name |> derive len2 = len(name) |> where "));
        assert_eq!(own[..2], ["name", "len2"]);
        // Only what both tables have can join them.
        let both = "let b = table { city = [\"a\"], x = [1] }\n";
        assert_eq!(at(&format!("{both}{load}|> join b on ")), ["city"]);
        assert_eq!(at(&format!("{both}{load}|> join ")), ["b", "people"]);
    }

    #[test]
    fn other_places() {
        let steps = at("load \"people.csv\" |> ");
        assert!(steps.contains(&"where".to_string()) && steps.len() == STEPS.len());
        let own = at("fn best(t: table) -> table { t |> take 1 }\nload \"people.csv\"\n  |> be");
        assert_eq!(own.last().unwrap(), "best");
        let calls = at("load \"people.csv\" |> group city { n = ");
        assert!(calls.contains(&"median".into()) && !calls.contains(&"rank".into()));
        let calls = at("load \"people.csv\" |> window { n = ");
        assert!(calls.contains(&"median".into()) && calls.contains(&"rank".into()));
        let inside = at("fn f(price: float) -> float {\n  let rate = 2\n  price * ");
        assert!(inside.contains(&"price".into()) && inside.contains(&"rate".into()));
        assert!(at("load \"").contains(&"\\\"people.csv\\".into()));
        let city = at("load \"people.csv\" |> where (age ?? 1) > 1 and city == \"");
        assert!(city.contains(&"\\\"Oslo\\".into()), "{city:?}");
        let city = at("load \"people.csv\" |> pivot name by city in [\"Oslo\", \"");
        assert!(city.contains(&"\\\"London\\".into()), "{city:?}");
        for units in ["unit egg\nlet x = 2 as ", "unit egg\nload \"people.csv\" |> units age: "] {
            let found = at(units);
            assert!(found[0] == "egg" && found.contains(&"km".into()), "{found:?}");
        }
        assert_eq!(at("load \"people.csv\" |> units ")[..2], ["name", "age"]);
        for nothing in ["# where ", "load \"people.csv\" |> take 1", "let x", "print(\"a", "", ")"]
        {
            let found = at(nothing);
            assert!(found.iter().all(|f| f != "age"), "{nothing}: {found:?}");
        }
    }
}
