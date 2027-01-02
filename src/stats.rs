//! The steps `describe`, `correlate`, `covariance`, `regress` and `compare`. Each makes a new table
//! of the columns that it was given.
use crate::aggregates::between;
use crate::keys;
use crate::parallel;
use crate::table::{Column, Table};
use crate::text;
use crate::types::*;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Stat {
    /// Every listed column against every other.
    Correlate,
    /// The same with covariances.
    Covariance,
    /// A row with the main numbers for each column. These may have gaps.
    Describe,
    /// The first column explained by the others with least squares.
    Regress,
    /// The mean of the first column in each group of the second.
    Compare,
    /// The mean of a column against a number.
    Against(f64),
    /// The differences between two columns in the same rows.
    Paired,
}

impl Stat {
    pub fn name(self) -> &'static str {
        match self {
            Stat::Correlate => "correlate",
            Stat::Regress => "regress",
            Stat::Covariance => "covariance",
            Stat::Describe => "describe",
            Stat::Compare | Stat::Against(_) | Stat::Paired => "compare",
        }
    }

    /// The columns of the result, given those that go in.
    pub fn schema(self, inputs: &[Field]) -> Schema {
        let field =
            |name: &str, ty| Field { name: name.into(), ty, seen: None, origin: None, made: 0 };
        let mut out = Vec::new();
        match self {
            Stat::Correlate | Stat::Covariance => {
                out.push(field("column", STR));
                out.extend(inputs.iter().map(|f| field(&f.name, FLOAT.maybe())));
            }
            Stat::Regress => {
                out.push(field("term", STR));
                let numbers = ["estimate", "std_error", "low", "high", "p_value", "r_squared"];
                out.extend(numbers.map(|n| field(n, FLOAT)));
            }
            Stat::Describe => {
                out.push(field("column", STR));
                out.extend(["rows", "missing", "distinct"].map(|n| field(n, INT)));
                let numbers = ["mean", "std", "min", "q1", "median", "q3", "max"];
                out.extend(numbers.map(|n| field(n, FLOAT.maybe())));
            }
            Stat::Against(_) | Stat::Paired => {
                let mean = Ty { unit: inputs[0].ty.unit, ..FLOAT };
                out.push(field("rows", INT));
                out.extend(["mean", "difference", "low", "high"].map(|n| field(n, mean)));
                out.push(field("p_value", FLOAT));
            }
            Stat::Compare => {
                out.push(field(&inputs[1].name, inputs[1].ty));
                out.push(field("rows", INT));
                let mean = Ty { unit: inputs[0].ty.unit, ..FLOAT };
                out.push(field("mean", mean));
                let numbers = ["difference", "low", "high"];
                out.extend(numbers.map(|n| field(n, mean.maybe())));
                out.push(field("p_value", FLOAT.maybe()));
            }
        }
        out
    }

    pub fn run(self, table: &Table, schema: Arc<Schema>) -> Result<Table, String> {
        let columns = match self {
            Stat::Correlate => together(table, true),
            Stat::Covariance => together(table, false),
            Stat::Describe => describe(table),
            Stat::Against(value) => one_mean(table, |_| value)?,
            Stat::Paired => {
                let other = floats(table, 1);
                one_mean(table, |row| other[row])?
            }
            Stat::Regress => regress(table)?,
            Stat::Compare => compare(table)?,
        };
        Ok(Table { schema, rows: columns[0].len(), columns, large: None })
    }
}

fn floats(table: &Table, c: usize) -> Vec<f64> {
    let is_float = table.schema[c].ty.base == Base::Float;
    let read = |raw: &i64| if is_float { f64::from_bits(*raw as u64) } else { *raw as f64 };
    table.columns[c].iter().map(read).collect()
}

fn column(values: impl IntoIterator<Item = f64>) -> Column {
    // Adding zero turns -0.0 into 0.0. NaN is how a missing float is stored.
    values.into_iter().map(|v| (v + 0.0).to_bits() as i64).collect()
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

/// Subtracts the mean from every value and returns it.
fn center(values: &mut [f64]) -> f64 {
    let n = values.len() as f64;
    let mean = values.iter().sum::<f64>() / n;
    values.iter_mut().for_each(|v| *v -= mean);
    // What rounding left behind.
    let rest = values.iter().sum::<f64>() / n;
    values.iter_mut().for_each(|v| *v -= rest);
    mean + rest
}

/// Whether a centered column is only rounding noise around its mean.
fn is_constant(length: f64, mean: f64, n: usize) -> bool {
    length <= mean.abs() * (n as f64).sqrt() * 1e-14
}

/// The main numbers of each column. For texts and dates only the counts make sense.
fn describe(table: &Table) -> Vec<Column> {
    let one = |(field, c): (&Field, &Column)| {
        let base = field.ty.base;
        let missing = c.iter().filter(|v| base.is_missing(**v)).count();
        let (_, first) = keys::group_ids(std::slice::from_ref(c), table.rows);
        let distinct = first.len() - (missing > 0) as usize;
        let mut numbers = [f64::NAN; 7];
        if missing < table.rows && matches!(base, Base::Int | Base::Float | Base::Bool) {
            let read = |v: &i64| match base {
                Base::Float => f64::from_bits(*v as u64),
                _ => *v as f64,
            };
            let there = c.iter().filter(|v| !base.is_missing(**v));
            numbers = main_numbers(there.map(read).collect());
        }
        ([table.rows - missing, missing, distinct], numbers)
    };
    let columns: Vec<_> = table.schema.iter().zip(&table.columns).collect();
    // Each column needs memory, so there are never more at once than cores.
    let found: Vec<_> =
        columns.chunks(parallel::cores()).flat_map(|c| parallel::each(c.to_vec(), one)).collect();
    let names = table.schema.iter().map(|f| text::intern(&f.name)).collect();
    let counts = (0..3).map(|i| found.iter().map(|f| f.0[i] as i64).collect());
    let numbers = (0..7).map(|i| column(found.iter().map(|f| f.1[i])));
    [names].into_iter().chain(counts).chain(numbers).collect()
}

/// Mean, standard deviation, smallest value, quartiles and largest value.
fn main_numbers(mut v: Vec<f64>) -> [f64; 7] {
    let n = v.len();
    let (min, max) =
        v.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| (a.min(*v), b.max(*v)));
    let mut sorted = 0;
    let quarters = [0.25, 0.5, 0.75].map(|share| {
        let at = (n - 1) as f64 * share;
        // What is before the last quarter is smaller and not needed again.
        let (_, low, above) =
            v[sorted..].select_nth_unstable_by(at as usize - sorted, f64::total_cmp);
        sorted = at as usize;
        let high = above.iter().copied().min_by(f64::total_cmp);
        between(*low, high.unwrap_or(*low), at.fract())
    });
    let mean = center(&mut v);
    let std = if n > 1 { (dot(&v, &v) / (n - 1) as f64).sqrt() } else { f64::NAN };
    [mean, std, min, quarters[0], quarters[1], quarters[2], max]
}

/// The t-test of whether the mean of a column differs from `other`, which can be another value in
/// each row.
fn one_mean(table: &Table, other: impl Fn(usize) -> f64) -> Result<Vec<Column>, String> {
    let n = table.rows;
    if n < 2 {
        return Err(format!("needs at least 2 rows, but got {n}"));
    }
    let values = floats(table, 0);
    let mut differences: Vec<f64> =
        values.iter().enumerate().map(|(row, v)| v - other(row)).collect();
    let mean = values.iter().sum::<f64>() / n as f64;
    let difference = center(&mut differences);
    let free = (n - 1) as f64;
    let length = dot(&differences, &differences);
    let error = match is_constant(length.sqrt(), difference, n) {
        true => 0.0,
        false => (length / free / n as f64).sqrt(),
    };
    let reach = if error == 0.0 { 0.0 } else { t_limit(free) * error };
    let numbers = [
        mean,
        difference,
        difference - reach,
        difference + reach,
        p_value(difference, error, free),
    ];
    Ok([vec![n as i64].into()].into_iter().chain(numbers.map(|v| column([v]))).collect())
}

/// Correlations, or covariances.
fn together(table: &Table, is_scaled: bool) -> Vec<Column> {
    let count = table.columns.len();
    let mut lengths = Vec::new();
    let columns: Vec<Vec<f64>> = (0..count)
        .map(|c| {
            let mut v = floats(table, c);
            let mean = if v.is_empty() { 0.0 } else { center(&mut v) };
            let length = dot(&v, &v).sqrt();
            lengths.push(if is_constant(length, mean, v.len()) { f64::NAN } else { length });
            v
        })
        .collect();
    let mut out = vec![table.schema.iter().map(|f| text::intern(&f.name)).collect()];
    let mut all = vec![vec![0.0; count]; count];
    let free = table.rows as f64 - 1.0;
    for a in 0..count {
        for b in 0..=a {
            if !is_scaled {
                let v = if free > 0.0 { dot(&columns[a], &columns[b]) / free } else { f64::NAN };
                (all[a][b], all[b][a]) = (v, v);
                continue;
            }
            let r = dot(&columns[a], &columns[b]) / lengths[a] / lengths[b];
            let r = if a == b && !r.is_nan() { 1.0 } else { r.clamp(-1.0, 1.0) };
            (all[a][b], all[b][a]) = (r, r);
        }
    }
    out.extend(all.into_iter().map(column));
    out
}

fn regress(table: &Table) -> Result<Vec<Column>, String> {
    let (n, terms) = (table.rows, table.columns.len() - 1);
    if n < terms + 2 {
        return Err(format!(
            "got {n} rows, but needs at least {} to explain `{}`",
            terms + 2,
            table.schema[0].name
        ));
    }
    let name = |c: usize| &table.schema[c].name;
    let mut y = floats(table, 0);
    let y_mean = center(&mut y);
    let total = dot(&y, &y);
    if is_constant(total.sqrt(), y_mean, n) {
        return Err(format!("has nothing to explain, because `{}` never changes", name(0)));
    }
    // Gram-Schmidt on the centered columns, done twice to stay accurate:
    // columns = q * r, with r upper triangular.
    let mut means = Vec::new();
    let mut q: Vec<Vec<f64>> = Vec::new();
    let mut r = vec![vec![0.0; terms]; terms];
    for c in 0..terms {
        let mut v = floats(table, c + 1);
        let mean = center(&mut v);
        means.push(mean);
        let before = dot(&v, &v).sqrt();
        if is_constant(before, mean, n) {
            return Err(format!("cannot use `{}`, because it never changes", name(c + 1)));
        }
        for _ in 0..2 {
            for (i, unit) in q.iter().enumerate() {
                let along = dot(unit, &v);
                r[i][c] += along;
                v.iter_mut().zip(unit).for_each(|(v, u)| *v -= along * u);
            }
        }
        let length = dot(&v, &v).sqrt();
        if length <= before * 1e-10 {
            return Err(format!(
                "cannot use `{}`, because it follows exactly from the other columns; leave one out",
                name(c + 1)
            ));
        }
        r[c][c] = length;
        v.iter_mut().for_each(|v| *v /= length);
        q.push(v);
    }
    let mut along = Vec::new();
    for unit in &q {
        let a = dot(unit, &y);
        y.iter_mut().zip(unit).for_each(|(y, u)| *y -= a * u);
        along.push(a);
    }
    let left = dot(&y, &y);
    let free = (n - terms - 1) as f64;
    let variance = left / free;

    // The inverse of r, and from it the estimates and their errors.
    let mut inverse = vec![vec![0.0; terms]; terms];
    for c in 0..terms {
        inverse[c][c] = 1.0 / r[c][c];
        for i in (0..c).rev() {
            let sum: f64 = (i + 1..=c).map(|k| r[i][k] * inverse[k][c]).sum();
            inverse[i][c] = -sum / r[i][i];
        }
    }
    let slopes: Vec<f64> = inverse.iter().map(|row| dot(row, &along)).collect();
    let mut estimates = vec![y_mean - dot(&slopes, &means)];
    let spread: f64 =
        (0..terms).map(|c| (0..terms).map(|i| means[i] * inverse[i][c]).sum::<f64>().powi(2)).sum();
    let mut errors = vec![(variance * (1.0 / n as f64 + spread)).sqrt()];
    estimates.extend(slopes);
    errors.extend(inverse.iter().map(|row| (variance * dot(row, row)).sqrt()));

    let reach = t_limit(free);
    let both = || estimates.iter().zip(&errors);
    let terms = std::iter::once("intercept").chain(table.schema[1..].iter().map(|f| &f.name[..]));
    Ok(vec![
        terms.map(text::intern).collect(),
        column(estimates.iter().copied()),
        column(errors.iter().copied()),
        column(both().map(|(b, e)| b - reach * e)),
        column(both().map(|(b, e)| b + reach * e)),
        column(both().map(|(b, e)| p_value(*b, *e, free))),
        column(estimates.iter().map(|_| 1.0 - left / total)),
    ])
}

/// Welch's t-test of every group against the first one.
fn compare(table: &Table) -> Result<Vec<Column>, String> {
    let (values, groups) = (floats(table, 0), &table.columns[1]);
    let mut keys: Vec<i64> = groups.to_vec();
    keys.sort_unstable();
    keys.dedup();
    if table.schema[1].ty.base == Base::Str {
        keys.sort_by_key(|k| text::get(*k));
    }
    let name = &table.schema[1].name;
    if keys.len() < 2 {
        return Err(format!("needs at least 2 groups, but `{name}` has {}", keys.len()));
    }
    let numbers: text::FastMap<i64, usize> = keys.iter().copied().zip(0..).collect();
    let ids: Vec<usize> = groups.iter().map(|g| numbers[g]).collect();
    let mut counts = vec![0.0; keys.len()];
    let mut means = vec![0.0; keys.len()];
    let mut squares = vec![0.0; keys.len()];
    for (v, g) in values.iter().zip(&ids) {
        counts[*g] += 1.0;
        means[*g] += v;
    }
    means.iter_mut().zip(&counts).for_each(|(m, n)| *m /= n);
    for (v, g) in values.iter().zip(&ids) {
        squares[*g] += (v - means[*g]).powi(2);
    }
    // The squared error of each mean; NaN, so missing, for a single row.
    let errors: Vec<f64> = squares.iter().zip(&counts).map(|(s, n)| s / (n - 1.0) / n).collect();
    let mut results = vec![[f64::NAN; 4]];
    for g in 1..keys.len() {
        let difference = means[g] - means[0];
        let (a, b) = (errors[0], errors[g]);
        if (a + b).is_nan() {
            results.push([difference, f64::NAN, f64::NAN, f64::NAN]);
            continue;
        }
        let error = (a + b).sqrt();
        let free = (a + b).powi(2) / (a * a / (counts[0] - 1.0) + b * b / (counts[g] - 1.0));
        let reach = if error == 0.0 { 0.0 } else { t_limit(free) * error };
        results.push([
            difference,
            difference - reach,
            difference + reach,
            p_value(difference, error, free),
        ]);
    }
    let mut out = vec![keys.into(), counts.iter().map(|n| *n as i64).collect(), column(means)];
    out.extend((0..4).map(|i| column(results.iter().map(|r| r[i]))));
    Ok(out)
}

/// How often chance alone gives an estimate at least this far from zero.
fn p_value(estimate: f64, error: f64, free: f64) -> f64 {
    match (estimate == 0.0, error == 0.0) {
        (true, _) => 1.0,
        (_, true) => 0.0,
        _ => t_tails(estimate / error, free),
    }
}

/// The part of Student's t distribution further from zero than `t`.
fn t_tails(t: f64, free: f64) -> f64 {
    beta(free / (free + t * t), free / 2.0, 0.5)
}

/// Where the outer 5% of the t distribution begin.
fn t_limit(free: f64) -> f64 {
    let (mut low, mut high) = (1.0, 13.0);
    for _ in 0..60 {
        let middle = (low + high) / 2.0;
        if t_tails(middle, free) > 0.05 { low = middle } else { high = middle }
    }
    low
}

/// The regularized incomplete beta function, from its continued fraction
/// (Lentz's method).
fn beta(x: f64, a: f64, b: f64) -> f64 {
    if x <= 0.0 || x >= 1.0 {
        return x.clamp(0.0, 1.0);
    }
    if x > (a + 1.0) / (a + b + 2.0) {
        return 1.0 - beta(1.0 - x, b, a);
    }
    let front =
        (ln_gamma(a + b) - ln_gamma(a) - ln_gamma(b) + a * x.ln() + b * (1.0 - x).ln()).exp() / a;
    let safe = |v: f64| if v.abs() < 1e-300 { 1e-300 } else { v };
    let mut c = 1.0;
    let mut d = 1.0 / safe(1.0 - (a + b) * x / (a + 1.0));
    let mut out = d;
    for m in 1..100_000 {
        let m = m as f64;
        let even = m * (b - m) * x / ((a + 2.0 * m - 1.0) * (a + 2.0 * m));
        let odd = -(a + m) * (a + b + m) * x / ((a + 2.0 * m) * (a + 2.0 * m + 1.0));
        let mut change = 1.0;
        for k in [even, odd] {
            d = 1.0 / safe(1.0 + k * d);
            c = safe(1.0 + k / c);
            change = c * d;
            out *= change;
        }
        if (change - 1.0).abs() < 1e-15 {
            break;
        }
    }
    front * out
}

/// Stirling's series, after moving `x` up to where it is exact enough.
fn ln_gamma(mut x: f64) -> f64 {
    let mut product = 1.0;
    while x < 15.0 {
        product *= x;
        x += 1.0;
    }
    let s = 1.0 / (x * x);
    let series = (1.0 / 12.0 - s * (1.0 / 360.0 - s * (1.0 / 1260.0 - s / 1680.0))) / x;
    (x - 0.5) * x.ln() - x + 0.5 * std::f64::consts::TAU.ln() + series - f64::ln(product)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) {
        assert!((a - b).abs() <= 1e-10 * b.abs(), "{a} is not {b}");
    }

    /// With 1 and 2 degrees of freedom there are formulas to compare with.
    #[test]
    fn the_t_distribution_matches_its_formulas() {
        for t in [0.1, 1.0, 3.0, 40.0] {
            close(t_tails(t, 1.0), 1.0 - 2.0 / std::f64::consts::PI * f64::atan(t));
            close(t_tails(t, 2.0), 1.0 - t / f64::sqrt(2.0 + t * t));
        }
        close(t_limit(2.0), 4.302652729911275);
        close(ln_gamma(0.5), std::f64::consts::PI.sqrt().ln());
    }
}
