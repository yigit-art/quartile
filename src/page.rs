//! `quartile report`: collects what a script shows into one HTML page that
//! needs nothing else.
use crate::chart::escape;
use crate::table::{Table, cell};
use crate::types::*;
use std::sync::Mutex;

/// What was shown so far, while a page is being made.
static PAGE: Mutex<Option<Vec<Block>>> = Mutex::new(None);

/// A page has room for more rows than a terminal.
pub const ROWS: usize = 100;

enum Block {
    /// What `print` wrote, line by line.
    Text(String),
    /// Finished HTML.
    Html(String),
}

pub fn start() {
    *PAGE.lock().unwrap() = Some(Vec::new());
}

pub fn is_on() -> bool {
    PAGE.lock().unwrap().is_some()
}

/// Puts text on the page if there is one.
pub fn print(s: &str) -> bool {
    let mut page = PAGE.lock().unwrap();
    let Some(blocks) = page.as_mut() else { return false };
    match blocks.last_mut() {
        Some(Block::Text(text)) => text.push_str(s),
        _ => blocks.push(Block::Text(s.into())),
    }
    true
}

pub fn chart(svg: &str) {
    add(format!("<figure>{svg}</figure>\n"));
}

pub fn table(table: &Table) {
    add(table_html(table, ROWS, " class=\"n\"", ""));
}

/// The first rows as HTML. Cells get an attribute for numbers or for anything else.
pub fn table_html(table: &Table, most: usize, number: &str, other: &str) -> String {
    let side = |f: &Field| match f.ty.base {
        Base::Int | Base::Float => number.to_string(),
        _ => other.to_string(),
    };
    let mut html = String::from("<div class=\"table\"><table>\n<thead><tr>");
    for f in table.schema.iter() {
        html += &format!("<th{}>{}</th>", side(f), escape(&f.title()));
    }
    html += "</tr></thead>\n<tbody>\n";
    let shown = table.columns.first().map_or(0, |c| c.len()).min(most);
    for row in 0..shown {
        html += "<tr>";
        for (f, c) in table.schema.iter().zip(&table.columns) {
            html += &match f.ty.base.is_missing(c[row]) {
                true => format!("<td{}><i>missing</i></td>", side(f)),
                false => format!("<td{}>{}</td>", side(f), escape(&cell(f.ty.base, c[row]))),
            };
        }
        html += "</tr>\n";
    }
    html += "</tbody></table></div>\n";
    match table.rows - shown {
        0 if shown == 0 => html += "<p class=\"more\">No rows.</p>\n",
        0 => {}
        more => html += &format!("<p class=\"more\">… {more} more rows</p>\n"),
    }
    html
}

fn add(html: String) {
    if let Some(blocks) = PAGE.lock().unwrap().as_mut() {
        blocks.push(Block::Html(html));
    }
}

/// Lines that start with `#` are headings, and an empty line ends a paragraph.
fn text(s: &str, title: &mut Option<String>) -> String {
    let mut html = String::new();
    let mut lines: Vec<String> = Vec::new();
    let end = |lines: &mut Vec<String>, html: &mut String| {
        if !lines.is_empty() {
            *html += &format!("<p>{}</p>\n", std::mem::take(lines).join("<br>\n"));
        }
    };
    for line in s.lines() {
        let line = line.trim();
        let level = line.len() - line.trim_start_matches('#').len();
        let heading = line[level..].strip_prefix(' ').filter(|_| (1..=3).contains(&level));
        if let Some(heading) = heading {
            end(&mut lines, &mut html);
            if level == 1 && title.is_none() {
                *title = Some(heading.trim().into());
            }
            html += &format!("<h{level}>{}</h{level}>\n", escape(heading.trim()));
        } else if line.is_empty() {
            end(&mut lines, &mut html);
        } else {
            lines.push(escape(line));
        }
    }
    end(&mut lines, &mut html);
    html
}

/// The finished page, or `None` if nothing was shown. `script` is added to it
/// if given.
pub fn finish(name: &str, script: Option<&str>, date: &str) -> Option<String> {
    let blocks = PAGE.lock().unwrap().take().filter(|b| !b.is_empty())?;
    let mut title = None;
    let mut body = String::new();
    for block in blocks {
        body += &match block {
            Block::Text(s) => text(&s, &mut title),
            Block::Html(html) => html,
        };
    }
    let heading = match title {
        Some(_) => String::new(),
        None => format!("<h1>{}</h1>\n", escape(name)),
    };
    let title = escape(title.as_deref().unwrap_or(name));
    let script = script.map_or(String::new(), |s| {
        format!("<details><summary>The script</summary><pre>{}</pre></details>\n", escape_lines(s))
    });
    let version = env!("CARGO_PKG_VERSION");
    Some(format!(
        "<!DOCTYPE html>
<html>
<head>
<meta charset=\"utf-8\">
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">
<title>{title}</title>
<style>
{STYLE}</style>
</head>
<body>
{heading}{body}<footer>
{script}<p>Made on {date} with <a href=\"https://github.com/yigit-art/quartile\">Quartile {version}</a></p>
</footer>
</body>
</html>
"
    ))
}

/// `escape` leaves out line ends.
fn escape_lines(s: &str) -> String {
    s.replace('\t', "    ").lines().map(escape).collect::<Vec<_>>().join("\n")
}

const STYLE: &str = "\
:root { color-scheme: light dark; --back: #fff; --ink: #191919; --soft: #666; --line: #e2e2e2; --band: #f6f6f6; --link: #1f6bc4 }
@media (prefers-color-scheme: dark) {
  :root { --back: #16181b; --ink: #eceef0; --soft: #a2a7ad; --line: #33373c; --band: #1e2125; --link: #7ab4f5 }
}
body { max-width: 60rem; margin: 0 auto; padding: 2.5rem 1.25rem; background: var(--back); color: var(--ink); font: 16px/1.55 system-ui, sans-serif }
h1, h2, h3 { line-height: 1.25; margin: 2.2rem 0 .6rem; text-wrap: balance }
h1 { font-size: 1.9rem; margin-top: 0 }
h2 { font-size: 1.35rem }
h3 { font-size: 1.1rem }
p { max-width: 42rem; margin: .6rem 0; overflow-wrap: anywhere }
a { color: var(--link) }
.table { overflow-x: auto; max-height: 34rem; margin: 1rem 0 .4rem; border: 1px solid var(--line); border-radius: 6px }
table { border-collapse: collapse; width: 100%; font-size: .9rem; font-variant-numeric: tabular-nums }
th, td { padding: .4rem .8rem; text-align: left; white-space: nowrap }
th { position: sticky; top: 0; background: var(--band); font-weight: 600; box-shadow: inset 0 -1px var(--line) }
tbody tr + tr td { border-top: 1px solid var(--line) }
.n { text-align: right }
i, .more { color: var(--soft) }
.more { font-size: .85rem; margin: 0 0 1rem }
figure { margin: 1rem 0 }
svg { max-width: 100%; height: auto; fill: var(--soft) }
svg > rect[width=\"100%\"] { fill: var(--back) }
svg [fill=\"#191919\"] { fill: var(--ink) }
svg [stroke=\"#ffffff\"] { stroke: var(--back) }
svg [stroke=\"#c2c2c2\"], svg [stroke=\"#e7e7e7\"] { stroke: var(--line) }
footer { margin-top: 3rem; padding-top: 1rem; border-top: 1px solid var(--line); color: var(--soft); font-size: .85rem }
summary { cursor: pointer }
pre { overflow-x: auto; padding: 1rem; border-radius: 6px; background: var(--band); color: var(--ink); font: .85rem/1.5 ui-monospace, monospace }
@media print { .table { max-height: none; overflow: visible } tr, figure { break-inside: avoid } footer details { display: none } }
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_becomes_headings_and_paragraphs() {
        let mut title = None;
        let html =
            text("# Sales <2026>\nTotal: 3\nMean: 1\n\n## By city\n#1 is Lima\n", &mut title);
        assert_eq!(title.as_deref(), Some("Sales <2026>"));
        assert_eq!(
            html,
            "<h1>Sales &lt;2026&gt;</h1>\n<p>Total: 3<br>\nMean: 1</p>\n<h2>By city</h2>\n<p>#1 is Lima</p>\n"
        );
    }
}
