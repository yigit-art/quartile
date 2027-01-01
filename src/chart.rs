//! The steps `bars`, `histogram` and `plot`. A chart is drawn with characters,
//! or written as an SVG image.
use crate::date;
use crate::table::{Table, value_text};
use crate::types::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Chart {
    /// The first column as a bar for each row, named by the second.
    Bars,
    /// How often the values of a column occur.
    Histogram,
    /// The first column over the second, as a line or as dots.
    Plot,
}

impl Chart {
    pub fn name(self) -> &'static str {
        match self {
            Chart::Bars => "bars",
            Chart::Histogram => "histogram",
            Chart::Plot => "plot",
        }
    }

    /// Draws all columns of a table. `svg` chooses an image over characters.
    pub fn draw(self, table: &Table, svg: bool) -> Result<String, String> {
        let y = numbers(table, 0);
        if y.is_empty() {
            return Err("has no rows to draw".into());
        }
        let name = |c: usize| table.schema[c].name.as_str();
        Ok(match self {
            Chart::Bars => {
                let base = table.schema[1].ty.base;
                let label = |raw: &i64| value_text(base, *raw).replace(['\n', '\r', '\t'], " ");
                let bars: Vec<Bar> = table.columns[1]
                    .iter()
                    .zip(&y)
                    .take(MOST_BARS)
                    .map(|(raw, v)| Bar { label: label(raw), value: *v })
                    .collect();
                let title = format!("{} by {}", name(0), name(1));
                let more = y.len() - bars.len();
                if svg { bars_svg(&title, &bars, more) } else { bars_text(&title, &bars, more) }
            }
            Chart::Histogram => {
                let bins = Bins::new(&y, table.schema[0].ty.base == Base::Int);
                let title = format!("rows by {}", name(0));
                if svg { bins.svg(&title, name(0)) } else { bars_text(&title, &bins.bars(), 0) }
            }
            Chart::Plot => {
                let x = numbers(table, 1);
                let base = table.schema[1].ty.base;
                let points = Points::new(x.into_iter().zip(y).collect(), base);
                let title = format!("{} by {}", name(0), name(1));
                if svg { points.svg(&title, name(1)) } else { points.text(&title) }
            }
        })
    }
}

const MOST_BARS: usize = 40;

fn numbers(table: &Table, c: usize) -> Vec<f64> {
    let base = table.schema[c].ty.base;
    let read = |raw: &i64| match base {
        Base::Float => f64::from_bits(*raw as u64),
        // In days, like dates.
        Base::Time => *raw as f64 / date::DAY as f64,
        _ => *raw as f64,
    };
    table.columns[c].iter().map(read).collect()
}

/// A number for people: few decimals, and commas between the thousands. Four
/// digits are easy to read without, and may be a year.
fn short(v: f64) -> String {
    if v != 0.0 && !(1e-3..1e15).contains(&v.abs()) {
        return format!("{v:.2e}");
    }
    let decimals = if v.abs() >= 100.0 { 1 } else { 3 };
    let text = format!("{:.decimals$}", v.abs());
    let (whole, part) = text.split_once('.').unwrap();
    let mut out = String::new();
    for (i, d) in whole.chars().enumerate() {
        if i > 0 && whole.len() > 4 && (whole.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(d);
    }
    let part = part.trim_end_matches('0');
    if !part.is_empty() {
        out = format!("{out}.{part}");
    }
    if v < 0.0 && out != "0" { format!("-{out}") } else { out }
}

/// A round distance that splits `range` into about `parts` parts.
fn round_step(range: f64, parts: f64) -> f64 {
    let raw = range / parts;
    let power = 10f64.powf(raw.log10().floor());
    let step = [1.0, 2.0, 5.0, 10.0].into_iter().find(|s| s * power >= raw * 0.999);
    step.unwrap_or(10.0) * power
}

/// Round values between `low` and `high`.
fn ticks(low: f64, high: f64, parts: f64) -> Vec<f64> {
    let step = round_step(high - low, parts);
    let first = (low / step - 1e-9).ceil() as i64;
    let last = (high / step + 1e-9).floor() as i64;
    (first..=last).map(|i| i as f64 * step).collect()
}

/// Starts of days, months or years between two dates.
fn date_ticks(low: f64, high: f64, parts: f64) -> Vec<f64> {
    let days = (high - low) / parts;
    if days < 0.9 {
        const MINUTES: [i64; 12] = [1, 2, 5, 10, 15, 30, 60, 120, 180, 360, 720, 1440];
        let seconds = days * 86_400.0;
        let all = [1, 2, 5, 10, 15, 30].into_iter().chain(MINUTES.map(|m| m * 60));
        let step = all.into_iter().find(|s| *s as f64 >= seconds * 0.99).unwrap_or(86_400) as f64;
        let (first, last) = (low * 86_400.0 / step, high * 86_400.0 / step);
        let (first, last) = ((first - 1e-6).ceil() as i64, (last + 1e-6).floor() as i64);
        return (first..=last).map(|i| i as f64 * step / 86_400.0).collect();
    }
    let low = low.ceil();
    if days < 20.0 {
        let step = [1.0, 2.0, 7.0, 14.0].into_iter().find(|s| *s >= days).unwrap_or(14.0);
        return (0..).map(|i| low + i as f64 * step).take_while(|d| *d <= high).collect();
    }
    let months = days / 30.4;
    let steps = [1, 3, 6, 12, 24, 60, 120, 240, 600, 1200, 6000];
    let step = steps.into_iter().find(|s| *s as f64 >= months * 0.99).unwrap_or(6000);
    let (year, month, _) = date::parts(low as i64);
    let first = (year * 12 + month - 1) / step * step;
    (0..)
        .map(|i| first + i * step)
        .map(|m| date::from_parts(m / 12, m % 12 + 1, 1) as f64)
        .skip_while(|d| *d < low)
        .take_while(|d| *d <= high)
        .collect()
}

struct Bar {
    label: String,
    value: f64,
}

fn width(s: &str) -> usize {
    s.chars().count()
}

fn cut(s: &str, most: usize) -> String {
    if width(s) <= most {
        return s.into();
    }
    s.chars().take(most - 1).chain(['…']).collect()
}

/// The lowest and highest value, with zero always between them.
fn around_zero(bars: &[Bar]) -> (f64, f64) {
    bars.iter().fold((0.0, 0.0), |(l, h), b| (b.value.min(l), b.value.max(h)))
}

fn bars_text(title: &str, bars: &[Bar], more: usize) -> String {
    const WIDE: f64 = 50.0;
    let labels: Vec<String> = bars.iter().map(|b| cut(&b.label, 24)).collect();
    let pad = labels.iter().map(|l| width(l)).max().unwrap();
    let (low, high) = around_zero(bars);
    let scale = if high > low { WIDE / (high - low) } else { 0.0 };
    // Bars below zero end where the others start.
    let left = (-low * scale).round() as usize;
    let mut out = format!("{title}\n\n");
    for (b, label) in bars.iter().zip(labels) {
        let eighths = (b.value.abs() * scale * 8.0).round() as usize;
        let gap = " ".repeat(pad - width(&label));
        let line = if b.value < 0.0 {
            let n = eighths.div_ceil(8).min(left);
            format!("{}{} {}", " ".repeat(left - n), "█".repeat(n), short(b.value))
        } else {
            let part = ["", "▏", "▎", "▍", "▌", "▋", "▊", "▉"][eighths % 8];
            let bar = format!("{}{part}", "█".repeat(eighths / 8));
            format!("{}{bar} {}", " ".repeat(left), short(b.value))
        };
        out += &format!("{gap}{label}  {line}\n");
    }
    if more > 0 {
        out += &format!("… {more} more rows\n");
    }
    out
}

/// Equal parts of the range of a column, with round borders.
struct Bins {
    low: f64,
    step: f64,
    counts: Vec<usize>,
    /// Whether each bin holds a single whole number.
    single: bool,
}

impl Bins {
    fn new(values: &[f64], whole: bool) -> Bins {
        let low = values.iter().copied().fold(f64::INFINITY, f64::min);
        let high = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let single = whole && high - low < 20.0;
        let step = if single || high == low { 1.0 } else { round_step(high - low, 15.0) };
        let step = if whole { step.max(1.0) } else { step };
        // 0.3 / 0.1 is a little less than 3, but 0.3 belongs to the bin from 0.3.
        let bin = |v: f64| (v / step + 1e-9).floor();
        let first = bin(low);
        let last = (bin(high) - first) as usize;
        let mut counts = vec![0; last + 1];
        for v in values {
            counts[((bin(*v) - first) as usize).min(last)] += 1;
        }
        Bins { low: first * step, step, counts, single }
    }

    fn label(&self, i: usize) -> String {
        let from = self.low + i as f64 * self.step;
        if self.single {
            short(from)
        } else {
            format!("{} to {}", short(from), short(from + self.step))
        }
    }

    fn bars(&self) -> Vec<Bar> {
        let bar = |(i, n): (usize, &usize)| Bar { label: self.label(i), value: *n as f64 };
        self.counts.iter().enumerate().map(bar).collect()
    }

    fn svg(&self, title: &str, x_name: &str) -> String {
        let n = self.counts.len();
        let most = *self.counts.iter().max().unwrap() as f64;
        let mut svg = Svg::new(title, 400.0);
        let (top, bottom) = (svg.top, svg.height - 56.0);
        let y_ticks: Vec<f64> =
            ticks(0.0, most, 5.0).into_iter().filter(|t| t.fract() == 0.0).collect();
        let left = svg.left_of(&y_ticks);
        let slot = (WIDTH - 24.0 - left) / n as f64;
        let y = |v: f64| bottom - v / most * (bottom - top);
        svg.y_axis(left, &y_ticks, y);
        // Single numbers are named below their column, others at the borders.
        let every = (n as f64 * 60.0 / (WIDTH - left)).ceil().max(1.0) as usize;
        for i in (0..n + !self.single as usize).step_by(every) {
            let x = left + slot * (i as f64 + if self.single { 0.5 } else { 0.0 });
            svg.text(x, bottom + 18.0, "middle", "", &short(self.low + i as f64 * self.step));
        }
        for (i, count) in self.counts.iter().enumerate().filter(|c| *c.1 > 0) {
            let wide = if self.single { (slot - 2.0).min(24.0) } else { (slot - 2.0).max(0.5) };
            let x = left + slot * i as f64 + (slot - wide) / 2.0;
            let (y, r) = (y(*count as f64), 4f64.min(wide / 2.0));
            let r = r.min(bottom - y);
            svg.mark(
                &format!(
                    "M{x:.1} {bottom:.1}V{:.1}q0 -{r:.1} {r:.1} -{r:.1}h{:.1}q{r:.1} 0 {r:.1} {r:.1}V{bottom:.1}z",
                    y + r,
                    wide - 2.0 * r
                ),
                &format!("{}: {}", self.label(i), short(*count as f64)),
            );
        }
        svg.line(left, bottom, WIDTH - 24.0, bottom, AXIS);
        svg.text((left + WIDTH - 24.0) / 2.0, bottom + 42.0, "middle", "", x_name);
        svg.done()
    }
}

struct Points {
    points: Vec<(f64, f64)>,
    base: Base,
    /// Whether to connect the points.
    line: bool,
    x: (f64, f64),
    y: (f64, f64),
}

impl Points {
    fn new(mut points: Vec<(f64, f64)>, base: Base) -> Points {
        let rising = |p: &[(f64, f64)]| p.windows(2).all(|w| w[0].0 < w[1].0);
        // Groups by day come in any order, but time has one.
        let is_date = matches!(base, Base::Date | Base::Time);
        if is_date {
            points.sort_by(|a, b| a.0.total_cmp(&b.0));
        }
        let line = points.len() > 1 && rising(&points);
        let range = |values: &mut dyn Iterator<Item = f64>| {
            let (l, h) =
                values.fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), v| (v.min(l), v.max(h)));
            if l == h { (l - 1.0, h + 1.0) } else { (l, h) }
        };
        let x = range(&mut points.iter().map(|p| p.0));
        let (low, high) = range(&mut points.iter().map(|p| p.1));
        // Round borders leave some room above and below.
        let step = round_step(high - low, 5.0);
        let y = ((low / step).floor() * step, (high / step).ceil() * step);
        Points { points, base, line, x, y }
    }

    fn x_text(&self, v: f64) -> String {
        match self.base {
            Base::Date => date::text(v as i64),
            Base::Time => date::time_text((v * 86_400.0).round() as i64 * 1_000_000),
            _ => short(v),
        }
    }

    /// Below the chart there is no room for what all names share.
    fn x_names(&self, parts: f64) -> Vec<(f64, String)> {
        let ticks = self.x_ticks(parts);
        let mut names: Vec<String> = ticks.iter().map(|t| self.x_text(*t)).collect();
        if self.base == Base::Time {
            if names.iter().all(|n| n.ends_with(" 00:00:00")) {
                names.iter_mut().for_each(|n| n.truncate(10));
            } else if names.iter().all(|n| n.ends_with(":00")) {
                names.iter_mut().for_each(|n| *n = n[5..16].into());
            } else {
                names.iter_mut().for_each(|n| *n = n[11..].into());
            }
        }
        ticks.into_iter().zip(names).collect()
    }

    fn is_date(&self) -> bool {
        matches!(self.base, Base::Date | Base::Time)
    }

    fn x_ticks(&self, parts: f64) -> Vec<f64> {
        let find = if self.is_date() { date_ticks } else { ticks };
        find(self.x.0, self.x.1, parts)
    }

    fn text(&self, title: &str) -> String {
        const WIDE: usize = 64;
        const HIGH: usize = 16;
        // Each character is a grid of 2 by 4 dots.
        let mut cells = vec![[0u8; WIDE]; HIGH];
        let mut dot = |x: usize, y: usize| {
            const BITS: [[u8; 2]; 4] = [[0x01, 0x08], [0x02, 0x10], [0x04, 0x20], [0x40, 0x80]];
            cells[y / 4][x / 2] |= BITS[y % 4][x % 2];
        };
        let at = |v: f64, (low, high): (f64, f64), most: usize| {
            ((v - low) / (high - low) * most as f64).round() as usize
        };
        let place = |p: &(f64, f64)| {
            (at(p.0, self.x, WIDE * 2 - 1), HIGH * 4 - 1 - at(p.1, self.y, HIGH * 4 - 1))
        };
        if self.line {
            for w in self.points.windows(2) {
                let (a, b) = (place(&w[0]), place(&w[1]));
                let steps = a.0.abs_diff(b.0).max(a.1.abs_diff(b.1)).max(1);
                for i in 0..=steps {
                    let between = |a: usize, b: usize| {
                        (a as f64 + (b as f64 - a as f64) * i as f64 / steps as f64).round()
                            as usize
                    };
                    dot(between(a.0, b.0), between(a.1, b.1));
                }
            }
        } else {
            self.points.iter().map(place).for_each(|(x, y)| dot(x, y));
        }
        let mut names = vec![String::new(); HIGH];
        for t in ticks(self.y.0, self.y.1, 5.0) {
            names[HIGH - 1 - at(t, self.y, HIGH - 1)] = short(t);
        }
        let pad = names.iter().map(|n| width(n)).max().unwrap();
        let mut out = format!("{title}\n\n");
        for (name, row) in names.iter().zip(&cells) {
            let mark = if name.is_empty() { '│' } else { '┤' };
            let row: String =
                row.iter().map(|c| char::from_u32(0x2800 + *c as u32).unwrap()).collect();
            // An empty cell is a character of its own; end the line before those.
            let row = row.trim_end_matches('\u{2800}').replace('\u{2800}', " ");
            out += &format!("{}{name} {mark}{row}\n", " ".repeat(pad - width(name)));
        }
        let mut axis: Vec<char> = vec!['─'; WIDE];
        let mut below = String::new();
        for (t, name) in self.x_names(5.0) {
            let i = at(t, self.x, WIDE - 1);
            let start = (i + 1).saturating_sub(width(&name) / 2);
            if below.is_empty() || start > width(&below) + 1 {
                axis[i] = '┬';
                below += &" ".repeat(start - width(&below).min(start));
                below += &name;
            }
        }
        let gap = " ".repeat(pad + 1);
        out + &format!("{gap}└{}\n{gap}{below}\n", axis.into_iter().collect::<String>())
    }

    fn svg(&self, title: &str, x_name: &str) -> String {
        let mut svg = Svg::new(title, 420.0);
        let (top, bottom, right) = (svg.top, svg.height - 56.0, WIDTH - 32.0);
        let y_ticks = ticks(self.y.0, self.y.1, 5.0);
        let left = svg.left_of(&y_ticks);
        // Dots at the edge stay clear of the axis.
        let inner = left + if self.line { 0.0 } else { 8.0 };
        let x = |v: f64| inner + (v - self.x.0) / (self.x.1 - self.x.0) * (right - inner);
        let y = |v: f64| bottom - (v - self.y.0) / (self.y.1 - self.y.0) * (bottom - top);
        svg.y_axis(left, &y_ticks, y);
        svg.line(left, bottom, right, bottom, AXIS);
        for (t, name) in self.x_names(if self.is_date() { 6.0 } else { 8.0 }) {
            svg.text(x(t), bottom + 18.0, "middle", "", &name);
        }
        svg.text((left + right) / 2.0, bottom + 42.0, "middle", "", x_name);
        let hover = |p: &(f64, f64)| format!("{}: {}", self.x_text(p.0), short(p.1));
        if self.line {
            let path: Vec<String> = thin(&self.points, |p| x(p.0) as i64)
                .iter()
                .map(|p| format!("{:.1} {:.1}", x(p.0), y(p.1)))
                .collect();
            svg.body += &format!(
                "<path d=\"M{}\" fill=\"none\" stroke=\"{MARK}\" stroke-width=\"2\" stroke-linejoin=\"round\" stroke-linecap=\"round\"/>\n",
                path.join("L")
            );
            if self.points.len() <= 40 {
                self.points.iter().for_each(|p| svg.dot(x(p.0), y(p.1), &hover(p)));
            }
        } else {
            // Dots that cover each other would only make the file larger.
            let mut taken = std::collections::HashSet::new();
            for p in &self.points {
                if taken.insert(((x(p.0) / 2.0) as i64, (y(p.1) / 2.0) as i64)) {
                    svg.dot(x(p.0), y(p.1), &hover(p));
                }
            }
        }
        svg.done()
    }
}

/// The points that decide how a line looks: of those in one column of
/// pixels, the first, lowest, highest and last.
fn thin(points: &[(f64, f64)], column: impl Fn(&(f64, f64)) -> i64) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    for part in points.chunk_by(|a, b| column(a) == column(b)) {
        let by_y = |a: &usize, b: &usize| part[*a].1.total_cmp(&part[*b].1);
        let mut keep = vec![0, part.len() - 1];
        keep.extend((0..part.len()).min_by(by_y));
        keep.extend((0..part.len()).max_by(by_y));
        keep.sort_unstable();
        keep.dedup();
        out.extend(keep.into_iter().map(|i| part[i]));
    }
    out
}

const WIDTH: f64 = 760.0;
const MARK: &str = "#257de0";
const INK: &str = "#191919";
const SOFT: &str = "#666666";
const GRID: &str = "#e7e7e7";
const AXIS: &str = "#c2c2c2";

struct Svg {
    height: f64,
    /// Where the drawing starts, below the title.
    top: f64,
    body: String,
}

pub fn escape(s: &str) -> String {
    // XML does not allow control characters, not even escaped.
    let s: String = s.chars().filter(|c| !c.is_control()).collect();
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// About how wide a text is drawn.
fn drawn(s: &str) -> f64 {
    width(s) as f64 * 7.0
}

impl Svg {
    fn new(title: &str, height: f64) -> Svg {
        let mut svg = Svg { height, top: 60.0, body: String::new() };
        let style = format!("fill=\"{INK}\" font-size=\"16\" font-weight=\"600\"");
        svg.text(24.0, 32.0, "start", &style, &cut(title, 80));
        svg
    }
    fn text(&mut self, x: f64, y: f64, anchor: &str, style: &str, text: &str) {
        self.body += &format!(
            "<text x=\"{x:.1}\" y=\"{y:.1}\" text-anchor=\"{anchor}\" {style}>{}</text>\n",
            escape(text)
        );
    }
    fn line(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, color: &str) {
        self.body += &format!(
            "<path d=\"M{x1:.1} {y1:.1}L{x2:.1} {y2:.1}\" stroke=\"{color}\" fill=\"none\"/>\n"
        );
    }
    /// A filled shape. Browsers show `about` when the mouse is on it.
    fn mark(&mut self, path: &str, about: &str) {
        self.body += &format!(
            "<path d=\"{path}\" fill=\"{MARK}\"><title>{}</title></path>\n",
            escape(about)
        );
    }
    fn dot(&mut self, x: f64, y: f64, about: &str) {
        self.body += &format!(
            "<circle cx=\"{x:.1}\" cy=\"{y:.1}\" r=\"4\" fill=\"{MARK}\" stroke=\"#ffffff\" stroke-width=\"1\"><title>{}</title></circle>\n",
            escape(about)
        );
    }
    /// Where the drawing starts, right of these numbers.
    fn left_of(&self, ticks: &[f64]) -> f64 {
        36.0 + ticks.iter().map(|t| drawn(&short(*t))).fold(0.0, f64::max)
    }
    fn y_axis(&mut self, left: f64, ticks: &[f64], y: impl Fn(f64) -> f64) {
        for t in ticks {
            self.line(left, y(*t), WIDTH - 24.0, y(*t), GRID);
            self.text(left - 8.0, y(*t) + 4.0, "end", "", &short(*t));
        }
    }
    fn done(self) -> String {
        let h = self.height;
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {WIDTH} {h}\" width=\"{WIDTH}\" height=\"{h}\" \
             font-family=\"system-ui, sans-serif\" font-size=\"12\" fill=\"{SOFT}\">\n\
             <rect width=\"100%\" height=\"100%\" fill=\"#ffffff\"/>\n{}</svg>\n",
            self.body
        )
    }
}

fn bars_svg(title: &str, bars: &[Bar], more: usize) -> String {
    const ROW: f64 = 28.0;
    let mut svg =
        Svg::new(title, 84.0 + ROW * bars.len() as f64 + if more > 0 { 20.0 } else { 0.0 });
    let labels: Vec<String> = bars.iter().map(|b| cut(&b.label, 30)).collect();
    let left = 36.0 + labels.iter().map(|l| drawn(l)).fold(0.0, f64::max);
    let (low, high) = around_zero(bars);
    // Room for the numbers at the ends.
    let number = bars.iter().map(|b| drawn(&short(b.value))).fold(0.0, f64::max) + 8.0;
    let from = left + if low < 0.0 { number } else { 0.0 };
    let scale = if high > low { (WIDTH - 24.0 - number - from) / (high - low) } else { 0.0 };
    let zero = from - low * scale;
    let end = svg.top + ROW * bars.len() as f64;
    for (i, (b, label)) in bars.iter().zip(&labels).enumerate() {
        let y = svg.top + ROW * i as f64 + 4.0;
        let long = b.value.abs() * scale;
        let r = 4f64.min(long);
        let (s, sweep) = if b.value < 0.0 { (-1.0, 0) } else { (1.0, 1) };
        svg.text(left - 8.0, y + 14.0, "end", "", label);
        svg.mark(
            &format!(
                "M{zero:.1} {y:.1}h{:.1}a{r:.1} {r:.1} 0 0 {sweep} {:.1} {r:.1}v{:.1}a{r:.1} {r:.1} 0 0 {sweep} {:.1} {r:.1}H{zero:.1}z",
                s * (long - r),
                s * r,
                20.0 - 2.0 * r,
                -s * r
            ),
            &format!("{}: {}", b.label, short(b.value)),
        );
        let anchor = if b.value < 0.0 { "end" } else { "start" };
        let ink = format!("fill=\"{INK}\"");
        svg.text(zero + s * (long + 6.0), y + 14.0, anchor, &ink, &short(b.value));
    }
    svg.line(zero, svg.top, zero, end, AXIS);
    if more > 0 {
        svg.text(left, end + 20.0, "start", "", &format!("{more} more rows are not shown"));
    }
    svg.done()
}
