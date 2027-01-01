use super::{Aggregate, Aggregator, Date, Raw, Text, Time, kind};

pub const AGGREGATES: &[Aggregate] = &[Aggregate {
    name: "min",
    about: "The smallest value; for text, by alphabetical order.",
    example: &[2.0, 1.0, 6.0],
    gives: "1.0",
    kinds: &[kind::<Best<i64>>(), kind::<Best<f64>>(), kind::<Best<Text>>(), kind::<Best<Date>>(), kind::<Best<Time>>()],
}];

trait Beats: Raw + Send {
    fn beats(self, other: Self) -> bool;
}
impl Beats for i64 {
    fn beats(self, other: i64) -> bool {
        self < other
    }
}
impl Beats for f64 {
    fn beats(self, other: f64) -> bool {
        // One value without an answer leaves the whole result without one.
        self < other || self.is_nan()
    }
}
impl Beats for Date {
    fn beats(self, other: Date) -> bool {
        self < other
    }
}
impl Beats for Time {
    fn beats(self, other: Time) -> bool {
        self < other
    }
}
impl Beats for Text {
    fn beats(self, other: Text) -> bool {
        self != other && self.get() < other.get()
    }
}

#[derive(Clone)]
struct Best<T>(Option<T>);

impl<T> Default for Best<T> {
    fn default() -> Self {
        Best(None)
    }
}

impl<T: Beats> Aggregator for Best<T> {
    type In = T;
    type Out = T;
    fn add(&mut self, v: T) {
        if self.0.is_none_or(|best| v.beats(best)) {
            self.0 = Some(v);
        }
    }
    fn merge(&mut self, later: Self) {
        if let Some(v) = later.0 {
            self.add(v);
        }
    }
    fn finish(self) -> T {
        self.0.unwrap()
    }
}
