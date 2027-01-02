//! The names of errors, such as `missing-value`, which `docs/errors.md` explains.
//!
//! An error is known by its words, so that whoever writes a new one needs nothing else. If a test
//! says that one has no name, put a few of its words in `KINDS`.

/// Words of a message, without what stands in quotes, and the kind of error that has them. The first
/// that fits counts. `^` stands for the start.
#[rustfmt::skip]
const KINDS: &[(&str, &[&str])] = &[
    ("syntax", &["missing its closing"]),
    ("wrong-type", &["cannot be used together", "only be joined"]),
    ("wrong-data", &["should be _, but on line", "should be float, but", "should be int, but", "should be date, but",
        "should be datetime, but", "should be bool, but", "in the file, not", "the data has changed", "changed while", "which is not the start"]),
    ("unclear-form", &["can be read in two ways", "does not say how", "can be written in several ways"]),
    ("pattern", &["this pattern"]),
    ("file", &["^cannot load", "^cannot save", "^cannot read", "^cannot write", "databases can be read", "saved as SVG",
        "only Excel files", "its first bytes", "has no units"]),
    ("broken-rule", &["the data is not as"]),
    ("memory", &["not enough memory"]),
    ("recursion", &["too many levels deep", "cannot call itself", "nested too deeply", "calls itself"]),
    ("zero-division", &["division by zero"]),
    ("no-answer", &["without an answer", "has no answer"]),
    ("too-large", &["grew beyond 64 bits", "does not fit in", "left the years", "too large"]),
    ("too-few-rows", &["got no rows", "has no rows", "but needs at least", "needs at least 2 groups", "follows exactly from",
        "rows, but", "are all the same", "is always the same"]),
    ("missing-value", &["may be missing", "nothing equals", "is missing", "does not say which type"]),
    ("never-used", &["is never used", "can never run"]),
    ("not-known-yet", &["are not known before", "has to be written out"]),
    ("uneven-groups", &["may not group together", "does not say which group"]),
    ("unknown-name", &["there is no", "has no column", "does not know"]),
    ("wrong-unit", &["_ is in "]),
    ("name-taken", &["is both a column", "listed twice", "selected twice", "already", "is kept for the language", "two columns named",
        "two functions named", "two parameters named", "of its own", "both tables have", "is a word of the language",
        "is a unit of the language"]),
    ("wrong-unit", &["cannot become", "no unit", "this is in ", "the other side is in ", "a plain number", "left and int in",
        "unit of this", "is not a unit", "this unit", "a unit has to", "a unit for", "have a unit", "has units"]),
    ("not-changeable", &["cannot be changed", "cannot change variables"]),
    ("wrong-arguments", &["does not take", "needs a column", "needs a number of rows", "number of rows must", "takes no", "takes one column",
        "takes a column", "has a second value only", "share is not between", "the share", "at most", "is true of every join",
        "takes", "needs two"]),
    ("wrong-place", &["cannot be used", "must come last", "has to come last", "works with whole tables", "works on values",
        "works with tables", "summarizes many rows", "looks at other rows", "gives a value for every row", "stands alone",
        "only works inside", "only be defined", "only be at", "starts from a table", "inside a step", "only be"]),
    ("wrong-type", &["but this", "the other side is", "needs a", "does not work on", "must be",
        "only whole days", "has no hours", "should be", "needs numbers", "only numbers", "does not give", "but _ is", "gives a value", "gives no value", "promises",
        "has no type", "have no order", "cannot do arithmetic", "same columns", "only a value", "only contain", "never gives", "this gives", "holds"]),
    ("syntax", &["^expected", "unexpected", "this is not a date", "cannot be chained", "is not needed here",
        "only names of columns", "unknown escape", "fit in 64 bits", "a name is missing", "a comma", "no columns", "is empty", "name is missing", "at least one column"]),
];

/// The explanations, one under each name.
#[cfg(not(target_arch = "wasm32"))]
const PAGE: &str = include_str!("../docs/errors.md");

/// The name of an error.
pub fn kind(message: &str) -> Option<&'static str> {
    let first = message.lines().next().unwrap_or("");
    // What is in quotes comes from the script or its data.
    let mut plain = String::new();
    let mut inside = None;
    for c in first.chars() {
        match inside {
            Some(end) if c == end => inside = None,
            Some(_) => {}
            None if c == '`' || c == '"' => {
                inside = Some(c);
                plain.push('_');
            }
            None => plain.push(c),
        }
    }
    let fits = |words: &str| match words.strip_prefix('^') {
        Some(start) => plain.starts_with(start),
        None => plain.contains(words),
    };
    KINDS.iter().find(|(_, all)| all.iter().any(|w| fits(w))).map(|k| k.0)
}

/// How a message starts, such as `error[missing-value]: `.
pub fn head(message: &str) -> String {
    match kind(message) {
        Some(kind) => format!("error[{kind}]: "),
        None => "error: ".into(),
    }
}

/// What the page says about a kind of error, or the names that there are.
#[cfg(not(target_arch = "wasm32"))]
pub fn why(name: &str) -> Result<String, Vec<&'static str>> {
    let name = name.trim_start_matches("error").trim_matches(['[', ']', ':']);
    let parts = || PAGE.split("\n## ").skip(1);
    let found = parts().find(|p| p.lines().next() == Some(name));
    found
        .map(|p| format!("{}\n", p.trim_end()))
        .ok_or_else(|| parts().filter_map(|p| p.lines().next()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_is_explained() {
        let mut names: Vec<&str> = KINDS.iter().map(|k| k.0).collect();
        let mut explained = why("").unwrap_err();
        names.sort();
        names.dedup();
        explained.sort();
        assert_eq!(names, explained);
    }

    #[test]
    fn what_is_in_quotes_does_not_count() {
        assert_eq!(kind("there is no column `may be missing`"), Some("unknown-name"));
        assert_eq!(kind("something new"), None);
    }
}
