//! `quartile explain`: where the values of a column come from, and which steps they went through.
//! The checker tells every step here while it goes through a script.
use crate::diag::closest;
use crate::import;
use crate::types::*;
use std::cell::RefCell;
use std::collections::BTreeSet;

/// What was used to make something, by number. 0 stands for nothing.
#[derive(Clone, Debug, Default)]
pub struct Used {
    pub values: Vec<u32>,
    /// Only how many rows there were mattered, as in `count()`.
    pub rows: Vec<u32>,
}

#[derive(Debug)]
enum Kind {
    /// A column of a file.
    File(String, String),
    /// Made a new column, or changed one.
    Column,
    /// Changed which rows there are.
    Rows,
}

/// Something that happened to a column or a value.
#[derive(Debug)]
struct Story {
    line: usize,
    text: String,
    kind: Kind,
    used: Used,
}

/// A table that is shown, saved or kept, or a single value.
struct Result {
    line: usize,
    text: String,
    /// The name of a variable, which matters less than what a script shows.
    variable: Option<String>,
    columns: Vec<Field>,
}

/// A step can go over several lines, with comments.
fn in_one_line(text: &str) -> String {
    let lines = text.lines().map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "));
    lines.filter(|l| !l.is_empty() && !l.starts_with('#')).collect::<Vec<_>>().join(" ")
}

/// A file and some of its columns.
type Columns = (String, Vec<String>);

#[derive(Default)]
pub struct Stories {
    all: RefCell<Vec<Story>>,
    results: RefCell<Vec<Result>>,
}

impl Stories {
    fn add(&self, line: usize, text: String, kind: Kind, used: Used) -> u32 {
        let mut all = self.all.borrow_mut();
        all.push(Story { line, text, kind, used });
        all.len() as u32
    }

    pub fn file(&self, line: usize, file: &str, column: &str) -> u32 {
        self.add(line, String::new(), Kind::File(file.into(), column.into()), Used::default())
    }

    pub fn column(&self, line: usize, text: &str, used: Used) -> u32 {
        self.add(line, in_one_line(text), Kind::Column, used)
    }

    pub fn rows(&self, line: usize, text: &str, used: Used) -> u32 {
        self.add(line, in_one_line(text), Kind::Rows, used)
    }

    /// One of two, such as the result of a function with an `if`.
    pub fn either(&self, a: u32, b: u32) -> u32 {
        self.add(0, String::new(), Kind::Column, Used { values: vec![a, b], rows: vec![] })
    }

    pub fn result(&self, line: usize, text: &str, variable: Option<&str>, columns: Vec<Field>) {
        let text = in_one_line(text);
        let variable = variable.map(str::to_string);
        self.results.borrow_mut().push(Result { line, text, variable, columns });
    }

    /// Everything before a column: the files with their columns, and the steps in order.
    fn before(&self, made: u32) -> (Vec<Columns>, Vec<(usize, String)>) {
        let all = self.all.borrow();
        // Whether the values matter, or only the rows.
        let mut open = vec![(made, true)];
        let mut seen = BTreeSet::new();
        while let Some((id, values)) = open.pop() {
            if id == 0 || seen.contains(&(id, true)) || !seen.insert((id, values)) {
                continue;
            }
            let used = &all[id as usize - 1].used;
            open.extend(used.values.iter().map(|id| (*id, values)));
            open.extend(used.rows.iter().map(|id| (*id, false)));
        }
        let mut files: Vec<Columns> = Vec::new();
        let mut steps: Vec<(usize, String)> = Vec::new();
        for (id, values) in seen {
            let story = &all[id as usize - 1];
            match &story.kind {
                Kind::File(file, column) => {
                    let at = files.iter().position(|f| f.0 == *file).unwrap_or_else(|| {
                        files.push((file.clone(), Vec::new()));
                        files.len() - 1
                    });
                    if values && !files[at].1.contains(column) {
                        files[at].1.push(column.clone());
                    }
                }
                // What made other columns says nothing about how many rows there are.
                Kind::Column if !values || story.text.is_empty() => {}
                Kind::Column | Kind::Rows => {
                    let step = (story.line, story.text.clone());
                    if !steps.contains(&step) {
                        steps.push(step);
                    }
                }
            }
        }
        (files, steps)
    }

    fn from(&self, made: u32) -> Vec<String> {
        let one = |(file, columns): Columns| match columns.is_empty() {
            true => format!("the rows of {file}"),
            false => format!("{file}: {}", columns.join(", ")),
        };
        self.before(made).0.into_iter().map(one).collect()
    }

    /// What a script shows and saves, and from what. If it does neither, its variables.
    pub fn overview(&self) -> String {
        let results = self.results.borrow();
        let only_variables = results.iter().all(|r| r.variable.is_some());
        let mut out = String::new();
        for r in results.iter().filter(|r| r.variable.is_none() || only_variables) {
            out += &format!("{} on {}\n", r.text, import::at(r.line));
            let names: Vec<String> =
                r.columns.iter().map(|f| format!("{}: {}", f.name, f.ty)).collect();
            let width = names.iter().map(|n| n.chars().count()).max().unwrap_or(0);
            for (name, field) in names.iter().zip(&r.columns) {
                let from = self.from(field.made);
                let from = if from.is_empty() { "the script".into() } else { from.join("; ") };
                out += &format!("    {name:width$}  from {from}\n");
            }
            out.push('\n');
        }
        out
    }

    /// The story of a column or a variable.
    pub fn of(&self, name: &str) -> std::result::Result<String, String> {
        let results = self.results.borrow();
        let found = |variables: bool| -> Vec<(&Result, &Field)> {
            let mut made = Vec::new();
            let results = results.iter().filter(|r| r.variable.is_some() == variables);
            let mut all: Vec<_> = results
                .flat_map(|r| r.columns.iter().filter(|f| f.name == name).map(move |f| (r, f)))
                .collect();
            // A table that is shown and saved has one story.
            all.retain(|(_, f)| {
                let new = !made.contains(&f.made);
                made.push(f.made);
                new
            });
            all
        };
        let mut shown = found(false);
        if shown.is_empty() {
            shown = found(true);
        }
        if shown.is_empty() {
            let names: Vec<&str> =
                results.iter().flat_map(|r| &r.columns).map(|f| f.name.as_str()).collect();
            let help = match closest(name, names.iter().copied()) {
                Some(near) => format!("\n  = help: did you mean `{near}`?"),
                None => String::new(),
            };
            return Err(format!("nothing that the script makes is called `{name}`{help}"));
        }
        let mut out = String::new();
        for (result, field) in shown {
            out +=
                &format!("{name}: {}, {} on {}\n", field.ty, result.text, import::at(result.line));
            let from = self.from(field.made);
            for (i, from) in from.iter().enumerate() {
                out += &format!("{}{from}\n", if i == 0 { "  from  " } else { "        " });
            }
            let (_, steps) = self.before(field.made);
            let places: Vec<String> = steps.iter().map(|(line, _)| import::at(*line)).collect();
            let width = places.iter().map(|p| p.chars().count()).max().unwrap_or(0);
            for ((_, text), place) in steps.iter().zip(&places) {
                out += &format!("  {place:width$}  {text}\n");
            }
            out.push('\n');
        }
        Ok(out)
    }
}
