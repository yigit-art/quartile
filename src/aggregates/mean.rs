use super::{Aggregate, Aggregator, kind, sum};

pub const AGGREGATES: &[Aggregate] = &[Aggregate {
    name: "mean",
    about: "The average.",
    example: &[1.0, 2.0, 6.0],
    gives: "3.0",
    kinds: &[kind::<Mean>()],
}];

#[derive(Default, Clone)]
struct Mean {
    sum: f64,
    n: u64,
}

impl Aggregator for Mean {
    type In = f64;
    type Out = f64;
    fn add(&mut self, v: f64) {
        self.sum += v;
        self.n += 1;
    }
    fn add_all(&mut self, values: &[i64]) {
        self.sum += sum(values);
        self.n += values.len() as u64;
    }
    fn merge(&mut self, later: Self) {
        self.sum += later.sum;
        self.n += later.n;
    }
    fn finish(self) -> f64 {
        self.sum / self.n as f64
    }
}
