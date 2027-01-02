use super::{Aggregate, Aggregator, kind};
use crate::ranks;

pub const AGGREGATES: &[Aggregate] = &[Aggregate {
    name: "median",
    about: "The middle value.",
    example: &[1.0, 2.0, 6.0, 4.0],
    gives: "3.0",
    kinds: &[kind::<Median>()],
}];

#[derive(Default, Clone)]
struct Median(Vec<f64>);

impl Aggregator for Median {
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
    fn finish(mut self) -> f64 {
        if self.0.iter().any(|v| v.is_nan()) {
            return f64::NAN;
        }
        let even = self.0.len().is_multiple_of(2);
        let half = (self.0.len() - 1) / 2;
        let (left, right) = ranks::pairs(&mut self.0, &[half])[0];
        if even { left + (right - left) / 2.0 } else { left }
    }
}
