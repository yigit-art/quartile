//! The page that lists everything, made from the program itself so that it is never out of date.
use quartile::{aggregates, functions, steps, units, window};

fn safe(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Text in backquotes becomes code.
fn prose(text: &str) -> String {
    let parts = text.split('`').map(safe).enumerate();
    parts.map(|(i, p)| if i % 2 == 1 { format!("<code>{p}</code>") } else { p }).collect()
}

fn table(title: &str, head: &[&str], rows: impl Iterator<Item = Vec<String>>) -> String {
    let cells = |tag: &str, cells: &[String]| -> String {
        cells.iter().map(|c| format!("<{tag}>{}</{tag}>", prose(c))).collect()
    };
    let id = title.split(' ').next().unwrap_or_default().to_lowercase();
    let head: Vec<String> = head.iter().map(|h| h.to_string()).collect();
    let mut out =
        format!("<h2 id=\"{id}\">{title}</h2>\n<table>\n<tr>{}</tr>\n", cells("th", &head));
    for row in rows {
        out += &format!("<tr>{}</tr>\n", cells("td", &row));
    }
    out + "</table>\n"
}

pub fn page(help: &str) -> String {
    let code = |text: &str| format!("`{text}`");
    let all_steps = steps().iter().map(|(_, form, about)| vec![code(form), about.to_string()]);
    let all_functions = functions::all().map(|f| {
        let (params, ret) = f.code.signature();
        let params: Vec<String> = params.iter().map(|p| p.to_string()).collect();
        vec![
            code(&format!("{}({}) -> {ret}", f.name, params.join(", "))),
            f.about.into(),
            format!("`{}` gives `{}`", f.example, f.gives),
        ]
    });
    let all_aggregates = aggregates::all().map(|a| {
        let inputs: Vec<String> = a.kinds.iter().map(|k| k.input.to_string()).collect();
        let takes = if a.name == "count" { String::new() } else { inputs.join(" or ") };
        let share = if a.name == aggregates::WITH_SHARE { ", 0.25" } else { "" };
        let example: Vec<String> = a.example.iter().map(|v| v.to_string()).collect();
        vec![
            code(&format!("{}({takes}{share})", a.name)),
            a.about.into(),
            format!("for `{}` it gives `{}`", example.join(", "), a.gives),
        ]
    });
    let windows = window::WINDOWS.iter().map(|w| vec![code(w.form), w.about.into()]);
    let all_units =
        units::known().iter().map(|u| vec![code(u.name), u.about.into(), u.size.into()]);
    format!(
        include_str!("reference.html"),
        env!("CARGO_PKG_VERSION"),
        table("Steps", &["Step", "What it does"], all_steps),
        table("Functions", &["Function", "What it gives", "Example"], all_functions),
        table("Aggregates", &["Aggregate", "What it gives", "Example"], all_aggregates),
        table("Window functions", &["Function", "What it gives"], windows),
        table("Units", &["Unit", "What it is", "Size"], all_units),
        safe(help),
    )
}
