//! Functions from other files: `import net, tax from "prices.qtl"`.
//!
//! The texts of all files are put after each other, and every place in the program counts in the
//! whole. That way, a place also says which file it is in, and each file can have its own names.
use crate::ast::Program;
use crate::diag::{Error, Span, err_help, line_of};
use crate::{files, host, parser};
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// A script with the files that its functions come from.
pub struct Whole {
    pub program: Program,
    pub src: String,
    /// The first one is the script.
    files: Vec<File>,
    /// The first line of each file but the script, and its name.
    lines: Vec<(usize, String)>,
}

struct File {
    /// Where it is, seen from the folder of the script.
    key: PathBuf,
    /// As it is shown in errors.
    name: String,
    /// Where its text starts in the whole.
    start: usize,
}

/// The files inside a program that `quartile build` made, by `key`.
pub static INSIDE: OnceLock<HashMap<PathBuf, String>> = OnceLock::new();

/// The `lines` of the script that runs, for errors.
static LINES: Mutex<Vec<(usize, String)>> = Mutex::new(Vec::new());

/// Reads a script and the files that it imports from. `name` is for errors, and `dir` is its folder.
pub fn read(name: &str, src: &str, dir: &Path) -> Result<Whole, String> {
    match parser::parse(src) {
        Ok(program) => join(program, name, src, dir),
        Err(e) => Err(e.render(name, src)),
    }
}

/// Adds the files that a program imports from.
pub fn join(program: Program, name: &str, src: &str, dir: &Path) -> Result<Whole, String> {
    let script = File { key: PathBuf::new(), name: name.into(), start: 0 };
    let mut whole = Whole { program, src: src.into(), files: vec![script], lines: Vec::new() };
    let mut i = 0;
    while i < whole.program.imports.len() {
        let (path, span) = (whole.program.imports[i].file.clone(), whole.program.imports[i].span);
        let from = &whole.files[whole.file_at(span.start)].key;
        let key = plain(&from.parent().unwrap_or(Path::new("")).join(&path));
        let known = whole.files[1..].iter().position(|f| f.key == key).map(|i| i + 1);
        whole.program.imports[i].from = match known {
            Some(known) => known,
            None => {
                let text = text(&path, &key, dir, span).map_err(|e| whole.explain(&e))?;
                whole.src.push('\n');
                let start = whole.src.len();
                let name = dir.join(&key).display().to_string();
                let added = parser::parse_at(&text, start).map_err(|mut e| {
                    e.span = moved(e.span, start);
                    e.render(&name, &text)
                })?;
                whole.src += &text;
                whole.program.funcs.extend(added.funcs);
                whole.program.imports.extend(added.imports);
                whole.program.starts.push(start);
                whole.lines.push((line_of(&whole.src, start), name.clone()));
                whole.files.push(File { key, name, start });
                whole.files.len() - 1
            }
        };
        i += 1;
    }
    Ok(whole)
}

fn moved(span: Span, start: usize) -> Span {
    Span { start: span.start.saturating_sub(start), end: span.end.saturating_sub(start) }
}

fn text(path: &str, key: &Path, dir: &Path, span: Span) -> crate::diag::Result<String> {
    if files::is_address(path) {
        return err_help(
            span,
            "functions can only come from a file on this computer",
            "download the file, and read it before you use it",
        );
    }
    let inside = INSIDE.get().and_then(|files| files.get(key));
    let bytes = match inside {
        Some(text) => Ok(text.clone().into_bytes()),
        None => host::read_file(&dir.join(key)),
    };
    let bytes = bytes.or_else(|e| {
        err_help(
            span,
            format!("cannot read \"{path}\": {e}"),
            "the path starts at the folder of this file",
        )
    })?;
    String::from_utf8(bytes)
        .or_else(|_| crate::diag::err(span, format!("\"{path}\" is not a text file")))
}

/// A path without `.` and, where possible, without `..`.
fn plain(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir
                if matches!(out.components().next_back(), Some(Component::Normal(_))) =>
            {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out
}

impl Whole {
    /// To be called before it runs. Looking at a script, such as for suggestions while another one
    /// runs, must not change what the errors of that one say.
    pub fn starts(&self) {
        LINES.lock().unwrap().clone_from(&self.lines);
    }

    fn file_at(&self, place: usize) -> usize {
        self.files.partition_point(|f| f.start <= place) - 1
    }

    /// Whether an error is in the script itself.
    pub fn is_own(&self, e: &Error) -> bool {
        self.file_at(e.span.start) == 0
    }

    pub fn explain(&self, e: &Error) -> String {
        let at = self.file_at(e.span.start);
        let start = self.files[at].start;
        let end = self.files.get(at + 1).map_or(self.src.len(), |f| f.start - 1);
        let e = Error {
            span: moved(e.span, start),
            message: e.message.clone(),
            help: e.help.clone(),
            notes: e.notes.clone(),
        };
        e.render(&self.files[at].name, &self.src[start..end])
    }

    /// The files but the script, as they are kept in a program that `quartile build` makes.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn others(&self) -> Vec<(String, &str)> {
        let all = self.files.iter().enumerate().skip(1);
        all.map(|(i, f)| {
            let end = self.files.get(i + 1).map_or(self.src.len(), |f| f.start - 1);
            (f.key.to_string_lossy().replace('\\', "/"), &self.src[f.start..end])
        })
        .collect()
    }
}

/// How to call a line of the whole while a script runs.
pub fn at(line: usize) -> String {
    let lines = LINES.lock().unwrap();
    match lines.iter().rev().find(|(first, _)| *first <= line) {
        Some((first, name)) => format!("line {} of {name}", line - first + 1),
        None => format!("line {line}"),
    }
}
