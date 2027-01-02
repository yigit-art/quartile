//! Schema files: what the data files of a script look like, so that the
//! script can be checked where the data is not.
//!
//! ```text
//! "orders.csv"
//!     city: str in ["Lima", "Osaka"]
//!     discount: float?
//! ```
use crate::ast::Part;
use crate::complete::is_plain;
use crate::diag::{Result, Span, closest, err, err_help};
use crate::json::quote;
use crate::lexer::{Tok, lex};
use crate::table::{Table, value_text};
use crate::text;
use crate::types::*;
use std::collections::HashMap;
use std::sync::Arc;

/// A `load` in a script, and its place among the tables.
pub struct Load {
    pub file: String,
    pub part: Part,
    /// The columns to which the script gives a type.
    pub typed: Vec<String>,
    pub table: usize,
}

/// A file as the schema describes it.
pub struct Described {
    pub file: String,
    pub part: Part,
    pub schema: Schema,
    /// The values of the columns that list them, by number.
    pub values: HashMap<usize, Vec<i64>>,
}

pub fn title(file: &str, part: &Part) -> String {
    let (word, name) = match part {
        Part::Only => return quote(file),
        Part::Sheet(name) => ("sheet", name),
        Part::Table(name) => ("table", name),
        Part::Query(sql) => ("query", sql),
        Part::Encoding(name) => ("encoding", name),
    };
    format!("{} {word} {}", quote(file), quote(name))
}

/// Writes a schema file. `values` are those of the columns that `pivot` turned
/// into columns, by table and column.
pub fn write(
    loads: &[Load],
    tables: &[Arc<Table>],
    values: &HashMap<(usize, usize), Vec<i64>>,
) -> String {
    let mut out = String::from(
        "# What the files of the script look like. A type with `?` may be missing; add it where\n\
         # the data could have gaps one day, even if it has none now.\n",
    );
    for (i, load) in loads.iter().enumerate() {
        // The same file can be loaded with several types.
        if loads[..i].iter().any(|l| l.file == load.file && l.part == load.part) {
            continue;
        }
        out += &format!("\n{}\n", title(&load.file, &load.part));
        for (c, field) in tables[load.table].schema.iter().enumerate() {
            let name = match is_plain(&field.name) {
                true => field.name.clone(),
                false => format!("`{}`", field.name),
            };
            out += &format!("    {name}: {}", field.ty);
            if let Some(values) = values.get(&(load.table, c)) {
                let literal = |v: &i64| match field.ty.base {
                    Base::Str => quote(text::get(*v)),
                    base @ (Base::Date | Base::Time) => format!("@{}", value_text(base, *v)),
                    base => value_text(base, *v),
                };
                let values: Vec<String> = values.iter().map(literal).collect();
                out += &format!(" in [{}]", values.join(", "));
            }
            out.push('\n');
        }
    }
    out
}

pub fn parse(src: &str) -> Result<Vec<Described>> {
    let toks = lex(src)?;
    let mut files: Vec<Described> = Vec::new();
    for line in toks.split(|t| matches!(t.0, Tok::Newline | Tok::Eof)) {
        let span = match line {
            [] => continue,
            [first, .., last] => first.1.to(last.1),
            [only] => only.1,
        };
        let kinds: Vec<&Tok> = line.iter().map(|t| &t.0).collect();
        let (file, part) = match kinds[..] {
            [Tok::Str(file)] => (file, Part::Only),
            [Tok::Str(file), Tok::Ident(word), Tok::Str(name)] if word == "sheet" => {
                (file, Part::Sheet(name.clone()))
            }
            [Tok::Str(file), Tok::Ident(word), Tok::Str(name)] if word == "table" => {
                (file, Part::Table(name.clone()))
            }
            [Tok::Str(file), Tok::Ident(word), Tok::Str(sql)] if word == "query" => {
                (file, Part::Query(sql.clone()))
            }
            [Tok::Str(file), Tok::Ident(word), Tok::Str(name)] if word == "encoding" => {
                (file, Part::Encoding(name.clone()))
            }
            _ => {
                let Some(file) = files.last_mut() else {
                    return err_help(
                        span,
                        "expected the name of a file",
                        "write it in quotes, such as \"orders.csv\", and its columns below it",
                    );
                };
                column(line, span, file)?;
                continue;
            }
        };
        if files.iter().any(|f| f.file == *file && f.part == part) {
            return err(span, format!("{} is described twice", title(file, &part)));
        }
        let (schema, values) = Default::default();
        files.push(Described { file: file.clone(), part, schema, values });
    }
    Ok(files)
}

/// `name: type`, which can be followed by `in [values]`.
fn column(line: &[(Tok, Span)], span: Span, file: &mut Described) -> Result<()> {
    let form = "a column is written as `discount: float?`";
    let [(Tok::Ident(name) | Tok::Quoted(name), at), (Tok::Sym(":"), _), (Tok::Ident(ty), of), ..] =
        line
    else {
        return err_help(span, "expected a file or a column", form);
    };
    let base = match ty.as_str() {
        "int" => Base::Int,
        "float" => Base::Float,
        "bool" => Base::Bool,
        "str" => Base::Str,
        "date" => Base::Date,
        "datetime" => Base::Time,
        _ => {
            return err_help(
                *of,
                format!("there is no type `{ty}`"),
                "the types are int, float, bool, str and date; add `?` if a value may be missing",
            );
        }
    };
    if file.schema.iter().any(|f| f.name == *name) {
        return err(*at, format!("there are two columns called `{name}`"));
    }
    let mut rest = &line[3..];
    let maybe = matches!(rest.first(), Some((Tok::Sym("?"), _)));
    if maybe {
        rest = &rest[1..];
    }
    match rest {
        [] => {}
        [(Tok::Ident(word), _), (Tok::Sym("["), _), list @ .., (Tok::Sym("]"), _)]
            if word == "in" =>
        {
            let mut values = Vec::new();
            for item in list.split(|t| t.0 == Tok::Sym(",")) {
                let value = match (item, base) {
                    ([(Tok::Int(v), _)], Base::Int) | ([(Tok::Date(v), _)], Base::Date) => *v,
                    ([(Tok::Time(v), _)], Base::Time) => *v,
                    ([(Tok::Sym("-"), _), (Tok::Int(v), _)], Base::Int) => -v,
                    ([(Tok::Str(s), _)], Base::Str) => text::intern(s),
                    _ => {
                        let at = item.first().map_or(span, |t| t.1);
                        return err(at, format!("expected {ty} values with commas between them"));
                    }
                };
                values.push(value);
            }
            file.values.insert(file.schema.len(), values);
        }
        _ => return err_help(span, "there is something else after the type", form),
    }
    let ty = Ty::new(base, maybe);
    file.schema.push(Field { name: name.clone(), ty, seen: None, origin: None, made: 0 });
    Ok(())
}

/// What is wrong with the data, if it is not as described. More columns are
/// fine, and so is a type that promises more.
pub fn differences(files: &[Described], file: &str, part: &Part, have: &Schema) -> Vec<String> {
    let Some(want) = files.iter().find(|f| f.file == file && f.part == *part) else {
        return Vec::new();
    };
    let wrong = |f: &Field| {
        let n = &f.name;
        let Some(h) = have.iter().find(|h| h.name == *n) else {
            let near = closest(n, have.iter().map(|h| h.name.as_str()));
            let near = near.map_or(String::new(), |s| format!(", but there is `{s}`"));
            return Some(format!("there is no column `{n}`{near}"));
        };
        if !h.ty.base.fits(f.ty.base) {
            return Some(format!("`{n}` should be {}, but it is {}", f.ty, h.ty));
        }
        (h.ty.maybe && !f.ty.maybe).then(|| match h.seen {
            Some((missing, rows)) => {
                format!("`{n}` should never be missing, but it is in {missing} of {rows} rows")
            }
            None => format!("`{n}` should never be missing, but it may be"),
        })
    };
    want.schema.iter().filter_map(wrong).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_say_what_to_write() {
        let message = |src: &str| parse(src).err().unwrap().message;
        assert_eq!(message("a: int"), "expected the name of a file");
        assert_eq!(message("\"a\"\n x: number"), "there is no type `number`");
        assert_eq!(message("\"a\"\n x int"), "expected a file or a column");
        assert_eq!(message("\"a\"\n x: int, y: int"), "there is something else after the type");
        assert_eq!(
            message("\"a\"\n x: int in [1, \"b\"]"),
            "expected int values with commas between them"
        );
        assert_eq!(message("\"a\"\n x: int\n x: int"), "there are two columns called `x`");
        assert_eq!(message("\"a\"\n\"a\""), "\"a\" is described twice");
        let good =
            parse("# c\n\"a b.csv\" sheet \"1\"\n\n  `x y`: int? in [-1, 2] # d\n  z: date\n")
                .ok()
                .unwrap();
        assert_eq!(good[0].schema[0].ty, INT.maybe());
        assert_eq!(good[0].values[&0], [-1, 2]);
        let sql = "\"a.db\" query \"select 1\\nas \\\"b\\\"\"";
        let good = parse(&format!("{sql}\n b: int")).ok().unwrap();
        assert_eq!(title(&good[0].file, &good[0].part), sql);
    }
}
