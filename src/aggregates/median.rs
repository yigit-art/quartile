use super::{Aggregate, Aggregator, kind};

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
    fn merge(&mut self, mut later: Self) {
        self.0.append(&mut later.0);
    }
    fn finish(mut self) -> f64 {
        if self.0.iter().any(|v| v.is_nan()) {
            return f64::NAN;
        }
        let half = self.0.len() / 2;
        let even = self.0.len().is_multiple_of(2);
        let (below, middle, _) = self.0.select_nth_unstable_by(half, f64::total_cmp);
        if even {
            let left = below.iter().copied().max_by(f64::total_cmp).unwrap();
            left + (*middle - left) / 2.0
        } else {
            *middle
        }
    }
}
