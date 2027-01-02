//! Compile errors that point at the source.

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    pub fn to(self, other: Span) -> Span {
        Span { start: self.start, end: other.end }
    }
}

#[derive(Debug)]
pub struct Error {
    pub message: String,
    pub span: Span,
    pub help: Option<String>,
    /// Where it happened, for a function that is checked for each call.
    pub notes: Vec<String>,
}

pub type Result<T> = std::result::Result<T, Error>;

pub fn err<T>(span: Span, message: impl Into<String>) -> Result<T> {
    Err(Error { message: message.into(), span, help: None, notes: Vec::new() })
}

pub fn err_help<T>(span: Span, message: impl Into<String>, help: impl Into<String>) -> Result<T> {
    Err(Error { message: message.into(), span, help: Some(help.into()), notes: Vec::new() })
}

/// 1-based line number of a byte offset.
pub fn line_of(src: &str, offset: usize) -> usize {
    src.as_bytes()[..offset.min(src.len())].iter().filter(|b| **b == b'\n').count() + 1
}

impl Error {
    pub fn render(&self, file: &str, src: &str) -> String {
        let start = self.span.start.min(src.len());
        let line_no = line_of(src, start);
        let line_start = src[..start].rfind('\n').map_or(0, |i| i + 1);
        let line = src[line_start..].lines().next().unwrap_or("");
        let col = src[line_start..start].chars().count();
        let end = self.span.end.clamp(start, (line_start + line.len()).max(start));
        let width = src[start..end].chars().count().max(1);
        let pad = " ".repeat(line_no.to_string().len());
        let mut out = format!(
            "{}{}\n{pad}--> {file}:{line_no}:{}\n{pad} |\n{line_no} | {line}\n{pad} | {}{}\n",
            crate::errors::head(&self.message),
            self.message,
            col + 1,
            " ".repeat(col),
            "^".repeat(width)
        );
        if let Some(help) = &self.help {
            out += &format!("{pad} = help: {help}\n");
        }
        for note in &self.notes {
            out += &format!("{pad} = note: {note}\n");
        }
        out
    }
}

/// The closest candidate to `name`, if it is close enough to be a likely typo.
pub fn closest<'a>(name: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let limit = (name.chars().count() / 3).max(1);
    candidates
        .into_iter()
        .map(|c| (distance(&name.to_lowercase(), &c.to_lowercase()), c))
        .filter(|(d, _)| *d <= limit)
        .min_by_key(|(d, _)| *d)
        .map(|(_, c)| c)
}

fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let next = (diagonal + (ca != *cb) as usize).min(row[j] + 1).min(row[j + 1] + 1);
            diagonal = std::mem::replace(&mut row[j + 1], next);
        }
    }
    row[b.len()]
}
