use super::{Aggregate, Aggregator, Date, Raw, Text, Time, kind};

pub const AGGREGATES: &[Aggregate] = &[Aggregate {
    name: "last",
    about: "The last value in row order.",
    example: &[2.0, 1.0, 6.0],
    gives: "6.0",
    kinds: &[kind::<Last<i64>>(), kind::<Last<f64>>(), kind::<Last<Text>>(), kind::<Last<Date>>(), kind::<Last<Time>>()],
}];

#[derive(Clone)]
struct Last<T>(Option<T>);

impl<T> Default for Last<T> {
    fn default() -> Self {
        Last(None)
    }
}

impl<T: Raw + Send> Aggregator for Last<T> {
    type In = T;
    type Out = T;
    fn add(&mut self, v: T) {
        self.0 = Some(v);
    }
    fn merge(&mut self, later: Self) {
        if later.0.is_some() {
            self.0 = later.0;
        }
    }
    fn finish(self) -> T {
        self.0.unwrap()
    }
}
