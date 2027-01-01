use super::{Aggregate, Aggregator, Date, Raw, Text, Time, kind};

pub const AGGREGATES: &[Aggregate] = &[Aggregate {
    name: "first",
    about: "The first value in row order.",
    example: &[2.0, 1.0, 6.0],
    gives: "2.0",
    kinds: &[kind::<First<i64>>(), kind::<First<f64>>(), kind::<First<Text>>(), kind::<First<Date>>(), kind::<First<Time>>()],
}];

#[derive(Clone)]
struct First<T>(Option<T>);

impl<T> Default for First<T> {
    fn default() -> Self {
        First(None)
    }
}

impl<T: Raw + Send> Aggregator for First<T> {
    type In = T;
    type Out = T;
    fn add(&mut self, v: T) {
        self.0.get_or_insert(v);
    }
    fn merge(&mut self, later: Self) {
        if self.0.is_none() {
            self.0 = later.0;
        }
    }
    fn finish(self) -> T {
        self.0.unwrap()
    }
}
