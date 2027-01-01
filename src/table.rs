use crate::large::Large;
use crate::text;
use crate::types::*;
use std::sync::Arc;

pub type Column = Arc<Vec<i64>>;

#[derive(Clone, Debug)]
pub struct Table {
    pub schema: Arc<Schema>,
    pub columns: Vec<Column>,
    pub rows: usize,
    /// Set for a file that is read when it is used; `columns` is then empty.
    pub large: Option<Arc<Large>>,
}

/// A float the way `print` writes it: always with a decimal point.
pub fn float_text(v: f64) -> String {
    if v.is_nan() {
        "missing".into()
    } else if v != 0.0 && v.is_finite() && !(1e-5..1e16).contains(&v.abs()) {
        format!("{v:e}")
    } else {
        format!("{v:?}")
    }
}

pub fn value_text(base: Base, raw: i64) -> String {
    if base.is_missing(raw) {
        return "missing".into();
    }
    match base {
        Base::Int => raw.to_string(),
        Base::Float => float_text(f64::from_bits(raw as u64)),
        Base::Bool => (raw != 0).to_string(),
        Base::Str => text::get(raw).to_string(),
        Base::Date => crate::date::text(raw),
        Base::Time => crate::date::time_text(raw),
    }
}

pub const SHOWN: usize = 20;

impl Table {
    pub fn show(&self) -> String {
        let shown = self.rows.min(SHOWN);
        let mut lines = vec![self.schema.iter().map(|f| f.name.clone()).collect::<Vec<_>>()];
        for r in 0..shown {
            let row = self.schema.iter().zip(&self.columns);
            lines.push(row.map(|(f, c)| cell(f.ty.base, c[r])).collect());
        }
        let left: Vec<bool> = self
            .schema
            .iter()
            .map(|f| matches!(f.ty.base, Base::Str | Base::Bool | Base::Date | Base::Time))
            .collect();
        let mut out = grid(&lines, &left);
        if self.rows > shown {
            out += &format!("… {} more rows\n", self.rows - shown);
        }
        out
    }
}

/// Lines of cells, the first being the header, in columns that line up.
pub fn grid(lines: &[Vec<String>], left: &[bool]) -> String {
    let width = |c: usize| lines.iter().map(|l| l[c].chars().count()).max().unwrap();
    let widths: Vec<usize> = (0..left.len()).map(width).collect();
    let mut out = String::new();
    for (i, cells) in lines.iter().enumerate() {
        let mut line = String::new();
        for ((text, width), left) in cells.iter().zip(&widths).zip(left) {
            let pad = " ".repeat(width - text.chars().count());
            line += &if *left { format!("{text}{pad}  ") } else { format!("{pad}{text}  ") };
        }
        out += line.trim_end();
        out.push('\n');
        if i == 0 {
            let rule: Vec<String> = widths.iter().map(|w| "─".repeat(*w)).collect();
            out += &rule.join("──");
            out.push('\n');
        }
    }
    out
}

/// A shorter form for tables: at most 4 decimals, 4 digits for tiny numbers, control characters escaped.
pub fn cell(base: Base, raw: i64) -> String {
    let v = f64::from_bits(raw as u64);
    if base == Base::Float && (0.001..1e12).contains(&v.abs()) {
        let s = format!("{v:.4}");
        let s = s.trim_end_matches('0');
        return if s.ends_with('.') { format!("{s}0") } else { s.to_string() };
    }
    if base == Base::Float && v != 0.0 && v.abs() < 0.001 {
        return float_text(format!("{v:.3e}").parse().unwrap());
    }
    value_text(base, raw).replace('\n', "\\n").replace('\r', "\\r").replace('\t', "\\t")
}
