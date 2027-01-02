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
    /// The best of some values that are as they are stored, if there is a faster way to find it.
    fn best_of(_values: &[i64]) -> Option<Self> {
        None
    }
}
impl Beats for i64 {
    fn beats(self, other: i64) -> bool {
        self < other
    }
    fn best_of(values: &[i64]) -> Option<i64> {
        crate::parallel::wide(
            #[inline(always)]
            move || values.iter().copied().reduce(|a, b| if b < a { b } else { a }),
        )
    }
}
impl Beats for f64 {
    fn beats(self, other: f64) -> bool {
        // One value without an answer leaves the whole result without one.
        self < other || self.is_nan()
    }
    fn best_of(values: &[i64]) -> Option<f64> {
        let (chunks, rest) = values.as_chunks::<16>();
        let (first, chunks) = chunks.split_first()?;
        crate::parallel::wide(
            #[inline(always)]
            move || {
                let mut best = first.map(f64::read);
                let mut sum = [0.0; 16];
                for chunk in chunks {
                    for i in 0..16 {
                        let v = f64::read(chunk[i]);
                        best[i] = if v < best[i] { v } else { best[i] };
                        // Only NaN does not become zero.
                        sum[i] += if v.is_nan() { v } else { 0.0 };
                    }
                }
                let rest = rest.iter().map(|v| f64::read(*v));
                let all = best.into_iter().chain(rest).chain(sum.into_iter().filter(|v| v.is_nan()));
                all.reduce(|a, b| if b.beats(a) { b } else { a })
            },
        )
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
    fn add_all(&mut self, values: &[i64]) {
        match T::best_of(values) {
            Some(v) => self.add(v),
            None => values.iter().for_each(|v| self.add(T::read(*v))),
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
