use super::{Aggregate, Aggregator, kind};
use crate::ranks;

pub const AGGREGATES: &[Aggregate] = &[Aggregate {
    name: "quantile",
    about: "The value that a share of the values is below, such as 0.9 for 90%; between two values, it is in proportion.",
    example: &[1.0, 2.0, 6.0, 4.0],
    gives: "1.75",
    kinds: &[kind::<Quantile>()],
}];

#[derive(Default, Clone)]
struct Quantile(Vec<f64>);

impl Aggregator for Quantile {
    type In = f64;
    type Out = f64;
    const HOLDS: bool = true;
    fn add(&mut self, v: f64) {
        self.0.push(v);
    }
    fn add_all(&mut self, values: &[i64]) {
        self.0.extend(values.iter().map(|v| f64::from_bits(*v as u64)));
    }
    fn expect(&mut self, more: usize) {
        self.0.reserve(more);
    }
    fn merge(&mut self, mut later: Self) {
        self.0.append(&mut later.0);
    }
    fn finish(self) -> f64 {
        self.finish_at(0.25)
    }
    fn finish_at(mut self, share: f64) -> f64 {
        if self.0.iter().any(|v| v.is_nan()) {
            return f64::NAN;
        }
        let at = (self.0.len() - 1) as f64 * share;
        let (low, high) = ranks::pairs(&mut self.0, &[at as usize])[0];
        between(low, high, at.fract())
    }
}

/// The value that is `part` of the way from `low` to `high`.
pub fn between(low: f64, high: f64, part: f64) -> f64 {
    // Without this, infinite values would give no answer.
    if low == high || part == 0.0 { low } else { low + (high - low) * part }
}
