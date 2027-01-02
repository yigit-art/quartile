use super::{Aggregate, Aggregator, kind, sum};

pub const AGGREGATES: &[Aggregate] = &[Aggregate {
    name: "sum",
    about: "Adds the values up.",
    example: &[1.0, 2.0, 6.0],
    gives: "9.0",
    kinds: &[kind::<Ints>(), kind::<Floats>()],
}];

#[derive(Default, Clone)]
struct Ints(i128);

impl Aggregator for Ints {
    type In = i64;
    type Out = i64;
    fn add(&mut self, v: i64) {
        self.0 += v as i128;
    }
    fn add_all(&mut self, values: &[i64]) {
        // The halves of the numbers cannot get too large for the sums of a few of them.
        let (low, high) = crate::parallel::wide(
            #[inline(always)]
            || {
                values.iter().fold((0u64, 0i64), |(low, high), v| {
                    (low + (*v as u32) as u64, high + (((*v as u64) >> 32) as i32) as i64)
                })
            },
        );
        self.0 += low as i128 + ((high as i128) << 32);
    }
    fn merge(&mut self, later: Self) {
        self.0 += later.0;
    }
    fn finish(self) -> i64 {
        // The lowest number stands for a missing value.
        i64::try_from(self.0).ok().filter(|v| *v != i64::MIN).unwrap_or_else(|| {
            crate::host::stop("a `sum` does not fit in a 64-bit int; sum floats instead")
        })
    }
}

#[derive(Default, Clone)]
struct Floats(f64);

impl Aggregator for Floats {
    type In = f64;
    type Out = f64;
    fn add(&mut self, v: f64) {
        self.0 += v;
    }
    fn add_all(&mut self, values: &[i64]) {
        self.0 += sum(values);
    }
    fn merge(&mut self, later: Self) {
        self.0 += later.0;
    }
    fn finish(self) -> f64 {
        self.0
    }
}
