//! `quartile inspect`: what is in a file, and what looks wrong with it.
//!
//! A finding is a reason to look, not a verdict, so each one says what was
//! counted and shows an example.
use crate::csv::{to_float, to_int};
use crate::date;
use crate::fix::{self, Fix, Kind, Order};
use crate::parallel;
use crate::table::{Table, cell, grid};
use crate::text::{self, FastMap};
use crate::types::*;
use std::collections::HashMap;

/// Texts that people write for "there is no value".
const STAND_INS: &[&str] =
    &["-", "--", "?", "none", "unknown", "n.a.", "#n/a", "missing", "undefined"];

/// Names of columns that should not repeat a value.
const ID_WORDS: &[&str] = &["id", "code", "key", "uuid", "email", "number", "no"];

/// Something that looks wrong, and what to do about it.
pub struct Finding {
    pub text: String,
    pub fix: Option<Fix>,
}

impl From<String> for Finding {
    fn from(text: String) -> Finding {
        Finding { text, fix: None }
    }
}

struct Look {
    /// One line of the overview.
    line: Vec<String>,
    findings: Vec<Finding>,
}

pub fn is_stand_in(s: &str) -> bool {
    STAND_INS.contains(&s.trim().to_lowercase().as_str())
}

fn looks(table: &Table) -> Vec<Look> {
    let columns: Vec<usize> = (0..table.columns.len()).collect();
    let mut looks = Vec::new();
    for some in columns.chunks(parallel::cores()) {
        looks.extend(parallel::each(some.to_vec(), |c| look(&table.schema[c], &table.columns[c])));
    }
    for (look, _) in looks.iter_mut().zip(&table.schema[..]).filter(|l| !fix::can_name(&l.1.name)) {
        look.findings.iter_mut().for_each(|f| f.fix = None);
    }
    looks
}

/// Everything that looks wrong, for `quartile fix`.
pub fn findings(table: &Table) -> Vec<Finding> {
    let rows = repeated_rows(table).into_iter();
    rows.chain(looks(table).into_iter().flat_map(|l| l.findings)).collect()
}

pub fn report(name: &str, table: &Table) -> String {
    let looks = looks(table);
    let mut out =
        format!("{name}: {} rows, {} columns\n\n", grouped(table.rows), table.columns.len());
    let header = ["column", "type", "missing", "distinct", "lowest", "middle", "highest"];
    let mut lines = vec![header.map(str::to_string).to_vec()];
    lines.extend(looks.iter().map(|l| l.line.clone()));
    out += &grid(&lines, &[true, true, false, false, true, true, true]);

    let findings: Vec<Finding> = repeated_rows(table)
        .into_iter()
        .chain(looks.into_iter().flat_map(|l| l.findings))
        .collect();
    if findings.is_empty() {
        return out + "\nNothing stands out.\n";
    }
    let can_fix = findings.iter().any(|f| f.fix.is_some());
    out += "\nWorth a look (rows are counted without the header):\n";
    for f in findings {
        out += &format!("  • {}\n", f.text);
    }
    if can_fix {
        out += "\n`quartile fix` writes a script that cleans this.\n";
    }
    out
}

pub fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(d);
    }
    out
}

fn percent(part: usize, all: usize) -> String {
    match part as f64 * 100.0 / all.max(1) as f64 {
        p if part > 0 && p < 0.1 => "<0.1%".into(),
        p => format!("{p:.1}%"),
    }
}

fn values(n: usize) -> String {
    if n == 1 { "1 value".into() } else { format!("{} values", grouped(n)) }
}

/// A text as an example, short and on one line.
fn quoted(s: &str) -> String {
    let short: String = s.chars().take(40).collect();
    let dots = if short.len() < s.len() { "…" } else { "" };
    format!("{short:?}{dots}")
}

fn look(field: &Field, column: &[i64]) -> Look {
    let base = field.ty.base;
    let name = format!("`{}`", field.name);
    let plain = fix::name(&field.name);
    let mut found: Vec<Finding> = Vec::new();
    let mut sorted: Vec<i64> = column.iter().copied().filter(|v| !base.is_missing(*v)).collect();
    match base {
        Base::Float => sorted.sort_unstable_by(|a, b| {
            f64::from_bits(*a as u64).total_cmp(&f64::from_bits(*b as u64))
        }),
        _ => sorted.sort_unstable(),
    }
    let present = sorted.len();
    let missing = column.len() - present;
    let mut counts: Vec<(i64, usize)> = Vec::new();
    for v in &sorted {
        match counts.last_mut() {
            Some((last, n)) if last == v => *n += 1,
            _ => counts.push((*v, 1)),
        }
    }
    let row_of = |raw: i64| column.iter().position(|v| *v == raw).unwrap() + 1;

    let mut line = vec![
        field.name.clone(),
        field.ty.sure().to_string(),
        if missing == 0 {
            "0".into()
        } else {
            format!("{} ({})", grouped(missing), percent(missing, column.len()))
        },
        grouped(counts.len()),
    ];
    match base {
        _ if present == 0 => line.resize(7, "".into()),
        Base::Str => {
            let by_name = |a: &&(i64, usize), b: &&(i64, usize)| text::get(a.0).cmp(text::get(b.0));
            for v in [counts.iter().min_by(by_name), None, counts.iter().max_by(by_name)] {
                line.push(v.map_or("".into(), |v| {
                    let whole = cell(base, v.0);
                    let short: String = whole.chars().take(20).collect();
                    if short.len() < whole.len() { short + "…" } else { short }
                }));
            }
        }
        _ => line.extend([0, present / 2, present - 1].map(|i| cell(base, sorted[i]))),
    }

    if present == 0 && !column.is_empty() {
        found.push(Finding {
            text: format!("{name} is empty in every row."),
            fix: Some(Fix::ask(Order::Empty, vec![format!("drop {plain}")], "")),
        });
        return Look { line, findings: found };
    }
    if missing > 0 {
        let row = column.iter().position(|v| base.is_missing(*v)).unwrap() + 1;
        found.push(Finding {
            text: format!(
                "{name} is missing in {} of {} rows, first in row {row}.",
                grouped(missing),
                grouped(column.len())
            ),
            fix: Some(Fix::ask(Order::Missing, vec![format!("drop missing {plain}")], "")),
        });
    }
    if counts.len() == 1 && present > 1 {
        found.push(
            format!("{name} has the same value everywhere: {}.", cell(base, sorted[0])).into(),
        );
    }
    let repeats = present - counts.len();
    let is_id = field
        .name
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| ID_WORDS.contains(&w));
    if is_id && repeats > 0 && counts.len() * 10 >= present * 9 {
        let (v, n) = counts.iter().max_by_key(|c| c.1).unwrap();
        // All rows without an identifier would count as one.
        let steps = if missing == 0 { vec![format!("distinct {plain}")] } else { Vec::new() };
        let note = "Look at these rows first; `distinct` keeps the first one for each value.";
        let fix = Some(Fix::ask(Order::Repeats, steps, if missing == 0 { note } else { "" }));
        let text = format!(
            "{name} looks like an identifier, but {} earlier ones, such as {} ({n} times).",
            if repeats == 1 {
                "1 value repeats one of the".into()
            } else {
                format!("{} values repeat", grouped(repeats))
            },
            cell(base, *v)
        );
        found.push(Finding { text, fix });
    }
    match base {
        Base::Int | Base::Float => far_away(field, &sorted, row_of, &mut found),
        Base::Str => texts(field, is_id, &counts, present, row_of, &mut found),
        _ => {}
    }
    Look { line, findings: found }
}

/// Numbers far outside the range that holds the middle half of the values.
fn far_away(
    field: &Field,
    sorted: &[i64],
    row_of: impl Fn(i64) -> usize,
    found: &mut Vec<Finding>,
) {
    let (name, base) = (format!("`{}`", field.name), field.ty.base);
    let number =
        |raw: i64| if base == Base::Float { f64::from_bits(raw as u64) } else { raw as f64 };
    let n = sorted.len();
    if n < 20 {
        return;
    }
    let (low, high) = (number(sorted[n / 4]), number(sorted[n * 3 / 4]));
    let reach = 5.0 * (high - low);
    if reach <= 0.0 {
        return;
    }
    let below = sorted.partition_point(|v| number(*v) < low - reach);
    let above = n - sorted.partition_point(|v| number(*v) <= high + reach);
    // When many values are far away, that is just what the column looks like.
    if below + above == 0 || below + above > (n / 100).max(1) {
        return;
    }
    let worst = if number(sorted[n - 1]) - high > low - number(sorted[0]) {
        sorted[n - 1]
    } else {
        sorted[0]
    };
    // The furthest values that are not far away are the limits.
    let plain = fix::name(&field.name);
    let keep = |sign: &str, raw: i64| {
        let limit = cell(base, raw);
        match field.ty.maybe {
            true => format!("where ({plain} ?? {limit}) {sign} {limit}"),
            false => format!("where {plain} {sign} {limit}"),
        }
    };
    let mut steps = Vec::new();
    if below > 0 {
        steps.push(keep(">=", sorted[below]));
    }
    if above > 0 {
        steps.push(keep("<=", sorted[n - above - 1]));
    }
    let text = format!(
        "{name} has {} far from the rest, such as {} in row {}; half of all values are between {} and {}.",
        values(below + above),
        cell(base, worst),
        row_of(worst),
        cell(base, sorted[n / 4]),
        cell(base, sorted[n * 3 / 4])
    );
    let note = "Look at them first: they can be mistakes, or the most interesting rows.";
    found.push(Finding { text, fix: Some(Fix::ask(Order::Far, steps, note)) });
}

fn texts(
    field: &Field,
    is_id: bool,
    counts: &[(i64, usize)],
    present: usize,
    row_of: impl Fn(i64) -> usize,
    found: &mut Vec<Finding>,
) {
    let (name, maybe) = (format!("`{}`", field.name), field.ty.maybe);
    let values_of = || counts.iter().map(|c| text::get(c.0));
    // A text of only spaces is as good as none, and becomes missing when spaces are removed.
    let empty = values_of().any(|s| s.trim().is_empty());
    // How many values pass, and the most frequent one that does not.
    let split = |ok: &dyn Fn(&str) -> bool| {
        let (mut good, mut bad, mut worst) = (0, 0, None::<(i64, usize)>);
        for (id, n) in counts {
            if ok(text::get(*id)) {
                good += n;
            } else {
                bad += n;
                if worst.is_none_or(|w| *n > w.1) {
                    worst = Some((*id, *n));
                }
            }
        }
        (good, bad, worst.map_or(0, |w| w.0))
    };
    let mostly = |good: usize| present >= 5 && good * 10 >= present * 8;
    let is_number = |s: &str| to_int(s).is_some() || to_float(s).is_some();
    let plain = |s: &str| s.replace([',', ' ', '$', '€', '£', '₺', '%', '\u{a0}'], "");
    // `split` counts what does not pass.
    let (blank, _, _) = split(&is_stand_in);
    let at = found.len();
    if blank > 0 {
        let example = counts.iter().find(|c| is_stand_in(text::get(c.0))).unwrap().0;
        let mut words: Vec<String> =
            values_of().filter(|s| is_stand_in(s)).map(|s| s.trim().to_lowercase()).collect();
        words.sort_unstable();
        words.dedup();
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let text = format!(
            "{name} has {} that may stand for a missing one, such as {} in row {}.",
            values(blank),
            quoted(text::get(example)),
            row_of(example)
        );
        let steps = vec![fix::without(&field.name, &words, maybe || empty)];
        found.push(Finding { text, fix: Some(Fix::ask(Order::StandIn, steps, "")) });
    }
    // Codes such as 007 are text on purpose.
    let codes = counts.iter().any(|c| crate::csv::is_code(text::get(c.0)));
    type Test<'a> = (&'a str, Kind, &'a dyn Fn(&str) -> bool);
    let kinds: [Test; 3] = [
        ("numbers", Kind::Number, &|s| !codes && is_number(s)),
        ("dates", Kind::Date, &|s| date::parse(s).is_some()),
        ("dates with a time", Kind::Time, &|s| s.len() > 10 && date::parse_time(s).is_some()),
    ];
    let convert = |kind| Some(fix::convert(&field.name, values_of(), kind, maybe));
    let mut explained = false;
    for (what, kind, test) in kinds {
        let (good, bad, example) = split(test);
        if mostly(good) && bad > 0 {
            let text = format!(
                "{name} is read as text although {} of {} values are {what}; one that is not is {} in row {}.",
                grouped(good),
                grouped(present),
                quoted(text::get(example)),
                row_of(example)
            );
            found.push(Finding { text, fix: convert(kind) });
            explained = true;
        }
    }
    if !explained && !codes {
        let (good, _, _) = split(&|s| is_number(&plain(s)));
        if mostly(good) && split(&is_number).0 < present {
            let example = counts.iter().find(|c| !is_number(text::get(c.0))).unwrap().0;
            found.push(Finding {
                text: format!(
                    "{name} looks like numbers that are written as text, such as {} in row {}.",
                    quoted(text::get(example)),
                    row_of(example)
                ),
                fix: convert(Kind::Number),
            });
            explained = true;
        }
    }
    if !explained && mostly(split(&|s| fix::is_other_date(s.trim())).0) {
        let example = counts.iter().find(|c| fix::is_other_date(text::get(c.0).trim())).unwrap().0;
        found.push(Finding {
            text: format!(
                "{name} looks like dates that are not written as year-month-day, such as {} in row {}.",
                quoted(text::get(example)),
                row_of(example)
            ),
            fix: convert(Kind::OtherDate),
        });
        explained = true;
    }
    let converts = |f: &Finding| f.fix.as_ref().is_some_and(|f| !f.steps.is_empty());
    if explained && blank > 0 && found.last().is_some_and(converts) {
        // They become missing together with the change of the type.
        found[at].fix = None;
    }
    let (_, spaced, example) = split(&|s| s.trim() == s);
    if spaced > 0 && !explained {
        found.push(Finding {
            text: format!(
                "{name} has {} with spaces around it, such as {} in row {}; `trim` removes them.",
                values(spaced),
                quoted(text::get(example)),
                row_of(example)
            ),
            fix: Some(Fix::on(Order::Trim, vec![fix::trim(&field.name, maybe, empty)])),
        });
    }
    // Different spellings of what is probably one value.
    let mut spellings: HashMap<String, Vec<(i64, usize)>> = HashMap::new();
    for c in counts {
        let words: Vec<&str> = text::get(c.0).split_whitespace().collect();
        spellings.entry(same_case(&words.join(" "))).or_default().push(*c);
    }
    let mut mixed: Vec<Vec<(i64, usize)>> = spellings
        .into_values()
        // Spaces around a value have their own finding.
        .filter(|s| s.iter().any(|c| text::get(c.0).trim() != text::get(s[0].0).trim()))
        .collect();
    for s in &mut mixed {
        s.sort_by_key(|(id, n)| (std::cmp::Reverse(*n), text::get(*id)));
    }
    if let Some(most) = mixed.iter().max_by_key(|s| {
        (s.iter().map(|c| c.1).sum::<usize>(), std::cmp::Reverse(text::get(s[0].0)))
    }) {
        let forms: Vec<String> = most
            .iter()
            .take(3)
            .map(|(id, n)| format!("{} ({})", quoted(text::get(*id)), grouped(*n)))
            .collect();
        let more = if mixed.len() > 1 {
            format!(", and {} more like it", mixed.len() - 1)
        } else {
            String::new()
        };
        let text =
            format!("{name} spells the same thing in several ways: {}{more}.", forms.join(", "));
        // In codes and identifiers, small and capital letters can be different things.
        let fix = (!explained && !is_id).then(|| one_spelling(&field.name, maybe || empty, &mixed));
        found.push(Finding { text, fix });
    }
}

/// Small letters, with one `i` for the four that there are in Turkish: `İstanbul`, `ISTANBUL` and
/// `istanbul` are the same.
fn same_case(s: &str) -> String {
    s.to_lowercase().replace("i\u{307}", "i").replace('ı', "i")
}

/// Steps that write each value in its most frequent way.
fn one_spelling(column: &str, maybe: bool, mixed: &[Vec<(i64, usize)>]) -> Fix {
    const MOST: usize = 20;
    let mut steps = Vec::new();
    for group in mixed {
        let mut forms: Vec<(&str, usize)> = Vec::new();
        for (id, n) in group {
            // Spaces around a value are gone by then.
            let form = text::get(*id).trim();
            match forms.iter_mut().find(|f| f.0 == form) {
                Some(f) => f.1 += n,
                None => forms.push((form, *n)),
            }
        }
        // If several are as frequent, `New York` looks better than `NEW YORK` or `New  York`.
        let one_case = |s: &str| s.to_lowercase() == s || s.to_uppercase() == s;
        forms.sort_by_key(|f| (std::cmp::Reverse(f.1), f.0.len(), one_case(f.0), f.0));
        let others: Vec<&str> = forms[1..].iter().map(|f| f.0).collect();
        steps.push(fix::replace(column, &others, forms[0].0, maybe));
    }
    steps.sort_unstable();
    if steps.len() > MOST {
        let note = format!(
            "There are {} such values, so this writes all of them in small letters.",
            grouped(steps.len())
        );
        // That has to give one spelling for each value, which for Turkish letters it may not.
        let small = |c: &(i64, usize)| text::get(c.0).trim().to_lowercase();
        if mixed.iter().all(|g| g.iter().all(|c| small(c) == small(&g[0]))) {
            return Fix::ask(Order::Spelling, vec![fix::lower(column, maybe)], &note);
        }
    }
    Fix::on(Order::Spelling, steps)
}

fn repeated_rows(table: &Table) -> Option<Finding> {
    let mut seen: FastMap<Vec<i64>, usize> = FastMap::default();
    let (mut repeats, mut first) = (0, None);
    // Comparing whole rows only where their hashes agree keeps this small.
    let mut hashes: FastMap<u64, usize> = FastMap::default();
    use std::hash::{BuildHasher, Hasher};
    let hasher = hashes.hasher().clone();
    let hash = |row: usize| {
        let mut h = hasher.build_hasher();
        table.columns.iter().for_each(|c| h.write_i64(c[row]));
        h.finish()
    };
    for row in 0..table.rows {
        match hashes.entry(hash(row)) {
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(row);
            }
            std::collections::hash_map::Entry::Occupied(e) => {
                let earlier = *e.get();
                let same = |a: usize| table.columns.iter().all(|c| c[a] == c[row]);
                let whole = || table.columns.iter().map(|c| c[row]).collect::<Vec<_>>();
                // Two different rows with one hash are rare; keep those apart.
                let earlier = if same(earlier) { Some(earlier) } else { seen.insert(whole(), row) };
                if let Some(earlier) = earlier {
                    repeats += 1;
                    first.get_or_insert((row + 1, earlier + 1));
                }
            }
        }
    }
    first.map(|(row, earlier)| {
        let what = if repeats == 1 {
            "1 row is an exact copy".into()
        } else {
            format!("{} rows are exact copies", grouped(repeats))
        };
        Finding {
            text: format!("{what} of an earlier one, such as row {row} of row {earlier}."),
            fix: Some(Fix::ask(Order::Copies, vec!["distinct".into()], "")),
        }
    })
}
