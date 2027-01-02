//! `quartile fmt`: the same script with the same spaces and indents as every other one.
//!
//! It works on the words of the script and what stands between them, so comments stay where they
//! are. Where a line ends is left to the author.
use crate::diag::{Result, Span, err};
use crate::lexer::{Tok, lex};
use crate::parser;

const INDENT: usize = 4;

/// Words that a value can come after, and that nothing else is called.
const WORDS: &[&str] =
    &["and", "or", "not", "if", "else", "in", "return", "assert", "let", "for", "while", "as"];

/// Those that columns can be called as well.
const STEPS: &[&str] = &["by", "to", "with", "compute", "expect", "from"];

struct Opened {
    /// Where its line starts, and where lines inside it do.
    line: usize,
    inside: usize,
    bracket: &'static str,
    /// Whether a line has started in it, which the next one can go on with.
    begun: bool,
    /// Whether that line has steps, so that a comma does not end it.
    steps: bool,
    /// Where the lines after a comma start.
    list: Option<usize>,
}

/// The script in the usual form. Errors if it is not a script.
pub fn format(src: &str) -> Result<String> {
    parser::parse(src)?;
    let out = spaced(src)?;
    // Nothing but spaces may change, whatever the script looks like.
    let same = lex(&out).is_ok_and(|new| lex(src).is_ok_and(|old| meaning(&old) == meaning(&new)))
        && comments(src) == comments(&out);
    if !same {
        return err(
            Span { start: 0, end: 0 },
            "this script cannot be formatted without changing it; please report this as a bug",
        );
    }
    Ok(if src.contains("\r\n") { out.replace("\r\n", "\n").replace('\n', "\r\n") } else { out })
}

/// The words of a script. Several empty lines are the same as one.
fn meaning(toks: &[(Tok, Span)]) -> Vec<&Tok> {
    let mut words: Vec<&Tok> = toks.iter().map(|t| &t.0).collect();
    words.dedup_by(|a, b| **a == Tok::Newline && **b == Tok::Newline);
    words.drain(..words.iter().take_while(|t| ***t == Tok::Newline).count());
    words
}

fn comments(src: &str) -> Vec<&str> {
    let Ok(toks) = lex(src) else { return Vec::new() };
    let mut end = 0;
    let words = toks.iter().filter(|t| t.0 != Tok::Newline);
    let between = words.flat_map(|(_, span)| {
        let gap = &src[end..span.start];
        end = span.end;
        gap.lines()
    });
    between.map(str::trim).filter(|t| !t.is_empty()).collect()
}

fn spaced(src: &str) -> Result<String> {
    let all = lex(src)?;
    let toks: Vec<&(Tok, Span)> =
        all.iter().filter(|t| !matches!(t.0, Tok::Newline | Tok::Eof)).collect();
    let mut out = String::with_capacity(src.len());
    let new = |line, inside, bracket| Opened {
        line,
        inside,
        bracket,
        begun: false,
        steps: false,
        list: None,
    };
    let mut opened = vec![new(0, 0, "")];
    let mut line = 0;
    let mut end = 0;
    for i in 0..=toks.len() {
        let start = toks.get(i).map_or(src.len(), |t| t.1.start);
        let between = &src[end..start];
        let tok = toks.get(i).map(|t| &t.0);
        let closes = matches!(tok, Some(Tok::Sym(")" | "]" | "}")));
        if i == 0 || between.contains('\n') || tok.is_none() {
            let here = opened.last_mut().unwrap();
            let after = i.checked_sub(1).map(|i| &toks[i].0);
            let inside = if !here.begun || closes || tok.is_none() {
                here.inside
            } else if tok == Some(&Tok::Sym("|>")) {
                here.list = None;
                here.inside + INDENT
            } else if matches!(here.bracket, "(" | "[") {
                here.inside
            } else if after == Some(&Tok::Sym(",")) && (here.steps || here.bracket.is_empty()) {
                *here.list.get_or_insert(line + INDENT)
            } else if after.is_some_and(wants_more) {
                here.inside + INDENT
            } else {
                (here.steps, here.list) = (false, None);
                here.inside
            };
            // Comments go with the line after them, or with the block that ends there.
            lines(&mut out, between, inside, tok.is_some());
            line = if closes { here.line } else { inside };
            if tok.is_some() {
                out.extend(std::iter::repeat_n(' ', line));
            }
        } else if space(&toks, i, between) {
            out.push(' ');
        }
        let Some(tok) = tok else { break };
        end = toks[i].1.end;
        out.push_str(&src[start..end]);
        if closes {
            // The script is correct, so each one has a partner.
            opened.pop();
            continue;
        }
        let here = opened.last_mut().unwrap();
        here.begun = true;
        here.steps |= *tok == Tok::Sym("|>") || is(tok, &["with"]);
        if let Tok::Sym(s @ ("(" | "[" | "{")) = tok {
            opened.push(new(line, line + INDENT, s));
        }
    }
    Ok(out)
}

fn is(tok: &Tok, words: &[&str]) -> bool {
    matches!(tok, Tok::Ident(w) if words.contains(&w.as_str()))
}

/// Whether what stands after this on the next line belongs to it.
fn wants_more(tok: &Tok) -> bool {
    match tok {
        Tok::Sym(s) => !matches!(*s, ")" | "]" | "}" | "," | "?"),
        _ => is(tok, &["and", "or", "not", "in", "with"]),
    }
}

/// Whether a word of a unit such as `km/hour` stands before this one.
fn in_unit(toks: &[&(Tok, Span)], i: usize) -> bool {
    let part = |t: &Tok| {
        matches!(t, Tok::Ident(_) | Tok::Quoted(_) | Tok::Sym("*" | "/") | Tok::Int(1))
            && !is(t, &["as", "in"])
    };
    let Some(first) = (0..i).rev().find(|i| !part(&toks[*i].0)) else { return false };
    let before = |n: usize| first.checked_sub(n).map_or(&Tok::Eof, |i| &toks[i].0);
    match &toks[first].0 {
        Tok::Sym(":") => true,
        Tok::Sym("(") => is(before(1), &["as", "in"]),
        Tok::Sym("=") => is(before(2), &["unit"]),
        Tok::Int(_) | Tok::Float(_) => is(before(3), &["unit"]),
        word => {
            is(word, &["in"]) && (is(before(1), &["int", "float"]) || *before(1) == Tok::Sym("?"))
        }
    }
}

/// Whether `-` at `i` belongs to what comes after it.
fn is_sign(toks: &[&(Tok, Span)], i: usize) -> bool {
    let Some(before) = i.checked_sub(1).map(|i| &toks[i].0) else { return true };
    match before {
        Tok::Sym(s) => !matches!(*s, ")" | "]" | "}"),
        Tok::Ident(_) if i > 1 && toks[i - 2].0 == Tok::Sym("|>") => true,
        // `to -x` or `to - x`: only the author knows whether `to` is a column.
        _ if is(before, STEPS) => {
            let (sign, after) = (toks[i].1, toks[i + 1].1);
            toks[i - 1].1.end < sign.start && sign.end == after.start
        }
        _ => is(before, WORDS),
    }
}

/// Whether there is a space between the words `i - 1` and `i` of a line.
fn space(toks: &[&(Tok, Span)], i: usize, between: &str) -> bool {
    match (&toks[i - 1].0, &toks[i].0) {
        (Tok::Sym("{"), Tok::Sym("}")) | (Tok::Sym("(" | "["), _) | (Tok::Sym(".."), _) => false,
        (_, Tok::Sym(")" | "]" | "," | ":" | "?" | "..")) => false,
        (Tok::Sym("-"), _) if is_sign(toks, i - 1) => false,
        (Tok::Sym("/" | "*"), _) if in_unit(toks, i - 1) => false,
        (_, Tok::Sym("/" | "*")) if in_unit(toks, i) => false,
        (before, Tok::Sym("(")) if is(before, WORDS) => true,
        (step, Tok::Sym("("))
            if i > 1 && toks[i - 2].0 == Tok::Sym("|>") && is(step, parser::STEPS) =>
        {
            true
        }
        // A call, or a step such as `expect (a, b) in t`.
        (Tok::Ident(_) | Tok::Quoted(_), Tok::Sym("(")) => !between.is_empty(),
        _ => true,
    }
}

/// Writes the end of a line and the comments and empty lines before the next one.
fn lines(out: &mut String, between: &str, indent: usize, more: bool) {
    let first = out.is_empty();
    let mut empty = 0;
    let parts: Vec<&str> = between.split('\n').collect();
    for (i, part) in parts.iter().enumerate() {
        let text = part.trim();
        if i == 0 && !first {
            if !text.is_empty() {
                // Comments at the end of lines often stand below each other.
                let before = part.len() - part.trim_start().len();
                out.extend(std::iter::repeat_n(' ', before.max(1)));
                out.push_str(text);
            }
            out.push('\n');
        } else if !text.is_empty() {
            if empty > 0 && !out.is_empty() {
                out.push('\n');
            }
            empty = 0;
            out.extend(std::iter::repeat_n(' ', indent));
            out.push_str(text);
            out.push('\n');
        } else if i + 1 < parts.len() {
            empty += 1;
        }
    }
    if empty > 0 && more && !out.is_empty() {
        out.push('\n');
    }
}
