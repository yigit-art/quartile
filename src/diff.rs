//! `quartile diff`: what changed from one file to another.
//!
//! Rows belong together if they have the same key, which is one column or
//! several. Without a key, whole rows are counted.
use crate::diag::closest;
use crate::inspect::grouped;
use crate::table::{Column, Table, cell, grid, value_text};
use crate::text::{self, FastMap};
use crate::types::*;
use std::sync::Arc;

/// Lines of each kind that are shown.
const SHOWN: usize = 10;

/// A column that is in both files, with values that can be compared as they are.
struct Both {
    name: String,
    base: Base,
    old: Column,
    new: Column,
}

pub struct Report {
    pub text: String,
    pub same: bool,
}

/// `by` has the names of the columns of the key, with commas between them.
pub fn report(
    files: [&str; 2],
    old: &Table,
    new: &Table,
    by: Option<&str>,
) -> Result<Report, String> {
    let both: Vec<Both> = old
        .schema
        .iter()
        .enumerate()
        .filter_map(|(o, f)| {
            let n = new.schema.iter().position(|g| g.name == f.name)?;
            Some(alike(
                &f.name,
                (f.ty.base, &old.columns[o]),
                (new.schema[n].ty.base, &new.columns[n]),
            ))
        })
        .collect();
    let mut out = format!(
        "{} → {}\n{} → {} rows, {} → {} columns\n",
        files[0],
        files[1],
        grouped(old.rows),
        grouped(new.rows),
        old.columns.len(),
        new.columns.len()
    );
    if both.is_empty() {
        return Err("the files have no column in common".into());
    }
    let key = match by {
        Some(by) => Some(named(by, files, &both)?),
        None => guess(&both),
    };
    let rows = match &key {
        Some((_, numbers)) => pair(numbers),
        None => pair(&numbers(&both.iter().collect::<Vec<_>>())),
    };

    let columns = columns(old, new, &rows.pairs);
    if !columns.is_empty() {
        out += &format!("\nColumns:\n{columns}");
    }
    let is_key =
        |b: &Both| key.as_ref().is_some_and(|(k, _)| k.iter().any(|k| both[*k].name == b.name));
    let changes: Vec<(&Both, Vec<(usize, usize)>)> = both
        .iter()
        .filter(|b| !is_key(b))
        .map(|b| {
            let other = |(o, n): &(usize, usize)| b.old[*o] != b.new[*n];
            (b, rows.pairs.iter().copied().filter(other).collect())
        })
        .filter(|(_, rows): &(_, Vec<_>)| !rows.is_empty())
        .collect();
    let mut changed: Vec<(usize, usize)> =
        changes.iter().flat_map(|c| c.1.iter().copied()).collect();
    changed.sort_unstable();
    changed.dedup();

    let how = match &key {
        Some((k, _)) => {
            let names: Vec<String> = k.iter().map(|k| format!("`{}`", both[*k].name)).collect();
            format!("Rows, matched by {}", names.join(" and "))
        }
        None => "Rows, compared as a whole because no column tells them apart".into(),
    };
    let (added, removed) = (rows.added.len(), rows.removed.len());
    let same = columns.is_empty() && added + removed + changed.len() == 0;
    if same {
        let moved = rows.pairs.windows(2).any(|w| w[0].1 > w[1].1);
        out += match moved {
            true => "\nThe rows are the same, in another order.\n",
            false => "\nNothing is different.\n",
        };
        return Ok(Report { text: out, same });
    }
    let counts = [
        (added, "added"),
        (removed, "removed"),
        (changed.len(), "changed"),
        (rows.pairs.len() - changed.len(), "the same"),
    ];
    let counts: Vec<String> =
        counts.iter().filter(|c| c.0 > 0).map(|c| format!("{} {}", grouped(c.0), c.1)).collect();
    out += &format!("\n{how}:\n  {}\n", counts.join(", "));

    if let (Some((key, _)), false) = (&key, changed.is_empty()) {
        let per: Vec<String> = changes
            .iter()
            .map(|(b, rows)| format!("`{}` in {}", b.name, grouped(rows.len())))
            .collect();
        out += &format!("\nChanged: {}\n", per.join(", "));
        let header = key.iter().map(|k| both[*k].name.as_str()).chain(["column", "old", "new"]);
        let mut lines = vec![header.map(str::to_string).collect::<Vec<_>>()];
        let all: usize = changes.iter().map(|c| c.1.len()).sum();
        'rows: for (o, n) in &changed {
            for (b, _) in changes.iter().filter(|(b, _)| b.old[*o] != b.new[*n]) {
                if lines.len() > 2 * SHOWN {
                    break 'rows;
                }
                let mut line: Vec<String> =
                    key.iter().map(|k| cell(both[*k].base, both[*k].old[*o])).collect();
                line.extend([b.name.clone(), exact(b.base, b.old[*o]), exact(b.base, b.new[*n])]);
                lines.push(line);
            }
        }
        let shown = lines.len() - 1;
        out += &indented(&grid(&lines, &vec![true; key.len() + 3]));
        out += &more(all - shown, "changed value");
    }
    for (what, table, rows) in [("Added", new, &rows.added), ("Removed", old, &rows.removed)] {
        if !rows.is_empty() {
            out +=
                &format!("\n{what}:\n{}", indented(&some(table, &rows[..rows.len().min(SHOWN)])));
            out += &more(rows.len().saturating_sub(SHOWN), "row");
        }
    }
    Ok(Report { text: out, same })
}

fn more(n: usize, what: &str) -> String {
    match n {
        0 => String::new(),
        1 => format!("  … 1 more {what}\n"),
        n => format!("  … {} more {what}s\n", grouped(n)),
    }
}

fn indented(text: &str) -> String {
    text.lines().map(|l| format!("  {l}\n")).collect()
}

/// Nothing that could look the same: numbers are not rounded.
fn exact(base: Base, raw: i64) -> String {
    match base {
        Base::Float => value_text(base, raw),
        // Not the same as a missing one, and easy to overlook.
        Base::Str if raw != MISSING && text::get(raw).is_empty() => "\"\"".into(),
        _ => cell(base, raw),
    }
}

fn some(table: &Table, rows: &[usize]) -> String {
    let mut lines = vec![table.schema.iter().map(|f| f.name.clone()).collect::<Vec<_>>()];
    let line = |r: &usize| {
        table.schema.iter().zip(&table.columns).map(|(f, c)| cell(f.ty.base, c[*r])).collect()
    };
    lines.extend(rows.iter().map(line));
    let left = |f: &Field| !matches!(f.ty.base, Base::Int | Base::Float);
    grid(&lines, &table.schema.iter().map(left).collect::<Vec<_>>())
}

/// Brings two columns to one type: numbers to `float`, anything else to text.
fn alike(name: &str, old: (Base, &Column), new: (Base, &Column)) -> Both {
    let base = match (old.0, new.0) {
        (a, b) if a == b => a,
        (Base::Int | Base::Float, Base::Int | Base::Float) => Base::Float,
        _ => Base::Str,
    };
    let to = |(from, values): (Base, &Column)| {
        let value = |v: &i64| match base {
            _ if from.is_missing(*v) => base.missing(),
            Base::Float if from == Base::Int => (*v as f64).to_bits() as i64,
            // There are two zeros.
            Base::Float => (f64::from_bits(*v as u64) + 0.0).to_bits() as i64,
            Base::Str if from != Base::Str => text::intern(&value_text(from, *v)),
            _ => *v,
        };
        match base == from && base != Base::Float {
            true => values.clone(),
            false => Arc::new(values.iter().map(value).collect()),
        }
    };
    Both { name: name.into(), base, old: to(old), new: to(new) }
}

/// A number for every row of both files, which is the same for the same values.
type Numbers = (Vec<u32>, Vec<u32>);

fn numbers(columns: &[&Both]) -> Numbers {
    let (old, new) = (columns[0].old.len(), columns[0].new.len());
    let mut all = (vec![0; old], vec![0; new]);
    for column in columns {
        let mut seen: FastMap<(u32, i64), u32> = FastMap::default();
        for (numbers, values) in [(&mut all.0, &column.old), (&mut all.1, &column.new)] {
            for (number, value) in numbers.iter_mut().zip(values.iter()) {
                let next = seen.len() as u32;
                *number = *seen.entry((*number, *value)).or_insert(next);
            }
        }
    }
    all
}

/// The first row with a number that an earlier row has.
fn repeated(numbers: &[u32]) -> Option<usize> {
    let mut seen = vec![false; numbers.iter().max().map_or(0, |m| *m as usize + 1)];
    numbers.iter().position(|n| std::mem::replace(&mut seen[*n as usize], true))
}

/// The key that someone asked for.
fn named(by: &str, files: [&str; 2], both: &[Both]) -> Result<(Vec<usize>, Numbers), String> {
    let place = |name: &str| both.iter().position(|b| b.name == name);
    let key = match place(by) {
        // A name can have a comma in it.
        Some(one) => vec![one],
        None => {
            let find = |name: &str| {
                place(name).ok_or_else(|| {
                    let near = closest(name, both.iter().map(|b| b.name.as_str()));
                    let near = near.map_or(String::new(), |n| format!("; did you mean `{n}`?"));
                    format!("there is no column `{name}` in both files{near}")
                })
            };
            by.split(',').map(str::trim).map(find).collect::<Result<_, _>>()?
        }
    };
    let columns: Vec<&Both> = key.iter().map(|k| &both[*k]).collect();
    let numbers = numbers(&columns);
    for (file, is_new, numbers) in [(files[0], false, &numbers.0), (files[1], true, &numbers.1)] {
        let Some(row) = repeated(numbers) else { continue };
        let value = |b: &&Both| cell(b.base, if is_new { b.new[row] } else { b.old[row] });
        let values: Vec<String> = columns.iter().map(value).collect();
        return Err(format!(
            "`{by}` does not tell the rows apart: {} is in several rows of {file}; \
             name more columns, as in `--by {by},...`",
            values.join(", ")
        ));
    }
    Ok((key, numbers))
}

/// Looks for a column, or else two, with different values in every row, and
/// takes what most rows have in common.
fn guess(both: &[Both]) -> Option<(Vec<usize>, Numbers)> {
    let fits = |b: &Both| {
        !matches!(b.base, Base::Float | Base::Bool)
            && !b.old.iter().chain(b.new.iter()).any(|v| b.base.is_missing(*v))
    };
    let some: Vec<usize> = (0..both.len()).filter(|c| fits(&both[*c])).collect();
    let singles = some.iter().map(|c| vec![*c]).collect();
    let few = &some[..some.len().min(8)];
    let pairs = few.iter().enumerate().flat_map(|(i, a)| few[i + 1..].iter().map(|b| vec![*a, *b]));
    [singles, pairs.collect::<Vec<_>>()].into_iter().find_map(|keys| {
        let mut best = None;
        for key in keys {
            let columns: Vec<&Both> = key.iter().map(|k| &both[*k]).collect();
            // Most columns repeat a value soon.
            let (first, last) = (columns[0], columns[columns.len() - 1]);
            let mut seen: FastMap<(i64, i64), ()> = FastMap::default();
            let mut rows = first.old.iter().zip(last.old.iter());
            if rows.any(|(a, b)| seen.insert((*a, *b), ()).is_some()) {
                continue;
            }
            let numbers = numbers(&columns);
            if repeated(&numbers.1).is_some() {
                continue;
            }
            // Numbers below the count of old rows were seen there.
            let shared = numbers.1.iter().filter(|n| (**n as usize) < numbers.0.len()).count();
            if shared > best.as_ref().map_or(0, |(most, _)| *most) {
                best = Some((shared, (key, numbers)));
            }
        }
        best.map(|(_, key)| key)
    })
}

struct Rows {
    /// An old row and the new one that it became.
    pairs: Vec<(usize, usize)>,
    added: Vec<usize>,
    removed: Vec<usize>,
}

/// Finds the partner of every row. Of rows that repeat, the first ones go together.
fn pair((old, new): &Numbers) -> Rows {
    let most = old.iter().chain(new).max().map_or(0, |m| *m as usize + 1);
    let mut waiting: Vec<Vec<usize>> = vec![Vec::new(); most];
    for (row, number) in new.iter().enumerate().rev() {
        waiting[*number as usize].push(row);
    }
    let (mut pairs, mut removed) = (Vec::new(), Vec::new());
    for (row, number) in old.iter().enumerate() {
        match waiting[*number as usize].pop() {
            Some(partner) => pairs.push((row, partner)),
            None => removed.push(row),
        }
    }
    let mut added: Vec<usize> = waiting.into_iter().flatten().collect();
    added.sort_unstable();
    Rows { pairs, added, removed }
}

/// Columns that came, went, or have another name or type, one on each line.
fn columns(old: &Table, new: &Table, pairs: &[(usize, usize)]) -> String {
    let only = |a: &Table, b: &Table| -> Vec<usize> {
        let missing = |f: &Field| !b.schema.iter().any(|g| g.name == f.name);
        (0..a.schema.len()).filter(|c| missing(&a.schema[*c])).collect()
    };
    let (removed, mut added) = (only(old, new), only(new, old));
    let mut out = String::new();
    for o in removed {
        let (field, values) = (&old.schema[o], &old.columns[o]);
        let base = field.ty.base;
        // Another name for the same values, if they say anything.
        let renamed = added.iter().position(|n| {
            let other = &new.columns[*n];
            new.schema[*n].ty.base == base
                && pairs.iter().any(|(a, _)| values[*a] != values[pairs[0].0])
                && pairs.iter().all(|(a, b)| {
                    values[*a] == other[*b]
                        || base.is_missing(values[*a]) && base.is_missing(other[*b])
                })
        });
        out += &match renamed {
            Some(at) => {
                format!("  `{}` is now `{}`\n", field.name, new.schema[added.remove(at)].name)
            }
            None => format!("  removed `{}`: {}\n", field.name, field.ty),
        };
    }
    for n in added {
        out += &format!("  added `{}`: {}\n", new.schema[n].name, new.schema[n].ty);
    }
    // Without values, a type means nothing.
    let empty = |f: &Field, values: &Column| values.iter().all(|v| f.ty.base.is_missing(*v));
    for (f, values) in old.schema.iter().zip(&old.columns) {
        let mut after = new.schema.iter().zip(&new.columns);
        let Some((g, others)) = after.find(|g| g.0.name == f.name) else { continue };
        if g.ty != f.ty && !empty(f, values) && !empty(g, others) {
            out += &format!("  `{}` was {} and is now {}\n", f.name, f.ty, g.ty);
        }
    }
    out
}
