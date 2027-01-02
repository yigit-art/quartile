//! Reading SQLite databases, and what all databases have in common.
use crate::ast::Part;
use crate::cells::{self, Cell};
use crate::diag::closest;
use crate::files;
use crate::table::Table;
use crate::types::*;
use crate::web::ANY_COPY;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, ErrorCode, OpenFlags};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

/// The SQL for a part of a database that has the tables `names`, each with its
/// name as SQL writes it.
pub fn sql(part: &Part, names: &[(String, String)]) -> Result<String, String> {
    let list = || {
        let names: Vec<&str> = names.iter().map(|n| n.0.as_str()).collect();
        match names.len() {
            0 => "the database has no tables".to_string(),
            1..=12 => format!("the tables are {}", names.join(", ")),
            n => format!("the tables are {} and {} more", names[..10].join(", "), n - 10),
        }
    };
    let all = |sql_name: &str| format!("select * from {sql_name}");
    match part {
        Part::Query(sql) => Ok(sql.trim().trim_end_matches(';').to_string()),
        Part::Table(name) => match names.iter().find(|n| n.0 == *name) {
            Some((_, sql_name)) => Ok(all(sql_name)),
            None => Err(match closest(name, names.iter().map(|n| n.0.as_str())) {
                Some(near) => format!("there is no table \"{name}\"; did you mean \"{near}\"?"),
                None => format!("there is no table \"{name}\"; {}", list()),
            }),
        },
        Part::Only if names.len() == 1 => Ok(all(&names[0].1)),
        Part::Only if names.is_empty() => Err(list()),
        Part::Only => Err(format!("say which table, as in `table \"{}\"`; {}", names[0].0, list())),
        Part::Sheet(_) | Part::Encoding(_) => Err("a database has tables, not sheets".into()),
    }
}

/// While someone is writing, the first rows say enough.
pub fn shorter(sql: String) -> String {
    // The line ends first, because it may be a comment.
    if ANY_COPY.load(Relaxed) { format!("select * from ({sql}\n) as t limit 1000") } else { sql }
}

/// Refuses two columns with the same name, which a query can give.
pub fn different(names: &[&str]) -> Result<(), String> {
    match names.iter().enumerate().find(|(i, n)| names[..*i].contains(n)) {
        Some((_, twice)) => Err(format!(
            "the query gives two columns named `{twice}`; rename one of them in it with `as`"
        )),
        None => Ok(()),
    }
}

pub fn binary(name: &str) -> String {
    format!(
        "column `{name}` holds binary data, which has no type here; choose the other columns \
         with `query \"select ...\"`"
    )
}

pub fn read(path: &Path, part: &Part) -> Result<Table, String> {
    files::survive(|| read_rows(path, part).unwrap_or_else(|e| Err(explain(e))))
}

fn explain(e: rusqlite::Error) -> String {
    match e.sqlite_error_code() {
        Some(ErrorCode::NotADatabase) => "this is not an SQLite database".into(),
        Some(ErrorCode::DatabaseCorrupt) => "the database is damaged or not complete".into(),
        Some(ErrorCode::DatabaseBusy) => "another program is changing the database".into(),
        _ => match e {
            rusqlite::Error::SqlInputError { msg, .. } => msg,
            rusqlite::Error::MultipleStatement => "write one query, not several".into(),
            e => e.to_string(),
        },
    }
}

/// The type that the definition of a column names, if it says enough. SQLite
/// itself does not hold values to it.
fn defined(name: &str) -> Option<Base> {
    let name = name.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| name.contains(w));
    Some(match () {
        _ if has(&["bool"]) => Base::Bool,
        _ if name == "date" => Base::Date,
        _ if has(&["datetime", "timestamp"]) => Base::Time,
        _ if has(&["int"]) => Base::Int,
        _ if has(&["char", "text", "clob"]) => Base::Str,
        _ if has(&["real", "floa", "doub", "dec", "numeric"]) => Base::Float,
        _ => return None,
    })
}

fn open(path: &Path) -> rusqlite::Result<Connection> {
    let only_read = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let db = Connection::open_with_flags(path, only_read)?;
    db.busy_timeout(Duration::from_secs(10))?;
    Ok(db)
}

fn tables(db: &Connection) -> rusqlite::Result<Vec<(String, String)>> {
    let mut names = db.prepare(
        "select name from sqlite_schema
         where type in ('table', 'view') and name not like 'sqlite\\_%' escape '\\' order by name",
    )?;
    let names = names.query_map([], |row| row.get::<_, String>(0))?;
    names.map(|n| n.map(|n| (n.clone(), format!("\"{}\"", n.replace('"', "\"\""))))).collect()
}

/// The names of the tables, for suggestions.
pub fn names(path: &Path) -> Vec<String> {
    let names = open(path).and_then(|db| tables(&db));
    names.unwrap_or_default().into_iter().map(|n| n.0).collect()
}

/// The outer error is SQLite's own, the inner one is ours.
fn read_rows(path: &Path, part: &Part) -> rusqlite::Result<Result<Table, String>> {
    let db = open(path)?;
    let sql = match sql(part, &tables(&db)?) {
        Ok(sql) => shorter(sql),
        Err(e) => return Ok(Err(e)),
    };
    let mut query = db.prepare(&sql)?;
    if !query.readonly() {
        return Ok(Err("the query would change the database; `load` only reads".into()));
    }
    if let Err(e) = different(&query.column_names().collect::<Vec<_>>()) {
        return Ok(Err(e));
    }
    let mut columns: Vec<(String, Vec<Cell>)> = Vec::new();
    let mut types = Vec::new();
    for column in query.columns() {
        columns.push((column.name().to_string(), Vec::new()));
        types.push(column.decl_type().and_then(defined));
    }
    if columns.is_empty() {
        return Ok(Err("the query gives no columns".into()));
    }
    let mut count = 0;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        count += 1;
        for (c, (name, cells)) in columns.iter_mut().enumerate() {
            cells.push(match row.get_ref(c)? {
                ValueRef::Null => Cell::Missing,
                ValueRef::Integer(v @ (0 | 1)) if types[c] == Some(Base::Bool) => {
                    Cell::Bool(v == 1)
                }
                ValueRef::Integer(MISSING) => Cell::Float(MISSING as f64),
                ValueRef::Integer(v) => Cell::Int(v),
                ValueRef::Real(v) => Cell::Float(v),
                ValueRef::Text(v) => Cell::text(&String::from_utf8_lossy(v)),
                ValueRef::Blob(_) => return Ok(Err(binary(name))),
            });
        }
    }
    let mut table = cells::table(columns, count);
    // Without values, only the definition says what a column would hold.
    let schema = Arc::make_mut(&mut table.schema);
    for (c, field) in schema.iter_mut().enumerate() {
        if let Some(base) = types[c]
            && table.columns[c].iter().all(|v| field.ty.base.is_missing(*v))
        {
            field.ty.base = base;
            table.columns[c] = vec![base.missing(); count].into();
        }
    }
    Ok(Ok(table))
}
