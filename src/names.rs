//! `quartile names`: where variables and functions are made and used, for editors. This needs only
//! the script, so it is as fast for a large file as for a small one.
use crate::ast::Name;
use crate::diag::{Result, Span};
use crate::lexer::{Tok, lex};
use crate::lint::{self, Look};

/// A list of names, each with the places where it stands: the first one makes it. Places count
/// UTF-16 units from the start of the script, as editors do.
pub fn names(src: &str) -> Result<String> {
    let Look { variables, called, program, .. } = lint::look(src)?;
    let calls = |name: &str| called.iter().filter(|c| c.text == name).map(|c| c.span).collect();
    let mut all: Vec<(&str, &Name, Vec<Span>, &str)> = Vec::new();
    for v in &variables {
        let uses = v.changes.iter().chain(&v.uses).copied().collect();
        all.push(("variable", &v.name, uses, ""));
    }
    for f in &program.funcs {
        all.push(("function", &f.name, calls(&f.name.text), ""));
    }
    for i in &program.imports {
        for name in &i.names {
            all.push(("import", name, calls(&name.text), &i.file));
        }
    }
    all.sort_by_key(|n| n.1.span.start);
    // The units before each byte.
    let mut units = vec![0; src.len() + 1];
    let mut count = 0;
    for (at, c) in src.char_indices() {
        units[at] = count;
        count += c.len_utf16();
    }
    units[src.len()] = count;
    let items = all.into_iter().map(|(kind, name, uses, file)| {
        let mut places: Vec<Span> =
            uses.into_iter().filter_map(|s| word(src, s, &name.text)).collect();
        places.sort_by_key(|s| s.start);
        places.dedup();
        places.insert(0, name.span);
        let places: Vec<[usize; 2]> =
            places.iter().map(|s| [units[s.start], units[s.end]]).collect();
        serde_json::json!({ "name": name.text, "kind": kind, "file": file, "places": places })
    });
    Ok(serde_json::Value::Array(items.collect()).to_string())
}

/// The name itself in an expression, which can have brackets around it.
fn word(src: &str, within: Span, name: &str) -> Option<Span> {
    let toks = lex(src.get(within.start..within.end)?).ok()?;
    let found =
        toks.iter().find(|t| matches!(&t.0, Tok::Ident(w) | Tok::Quoted(w) if w == name))?;
    Some(Span { start: within.start + found.1.start, end: within.start + found.1.end })
}
