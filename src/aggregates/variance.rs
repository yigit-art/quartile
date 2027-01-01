use super::{Aggregate, Aggregator, kind};

pub const AGGREGATES: &[Aggregate] = &[Aggregate {
    name: "variance",
    about: "Sample variance; missing when there is only one value.",
    example: &[1.0, 2.0, 3.0],
    gives: "1.0",
    kinds: &[kind::<Variance>()],
}];

/// Welford's method, which stays accurate when values are large.
#[derive(Default, Clone)]
struct Variance {
    n: f64,
    mean: f64,
    squares: f64,
}

impl Aggregator for Variance {
    type In = f64;
    type Out = Option<f64>;
    fn add(&mut self, v: f64) {
        self.n += 1.0;
        let delta = v - self.mean;
        self.mean += delta / self.n;
        self.squares += delta * (v - self.mean);
    }
    fn merge(&mut self, later: Self) {
        let n = self.n + later.n;
        if later.n == 0.0 {
            return;
        }
        let delta = later.mean - self.mean;
        self.squares += later.squares + delta * delta * self.n * later.n / n;
        self.mean += delta * later.n / n;
        self.n = n;
    }
    fn finish(self) -> Option<f64> {
       (self.n > 1.0).then_some(self.squares / (self.n - 1.0))
    }
}
