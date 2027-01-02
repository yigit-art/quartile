//! Aggregates such as `mean`. Each file in this directory adds one; `build.rs`
//! finds them, and their `example` is run as a test.
use crate::column::Values;
use crate::parallel;
use crate::text;
use crate::types::*;
use ::std::ops::Range;

/// Summarizes the values of one group. Large inputs are split between cores,
/// each with its own state, and `merge` combines the states in row order.
pub trait Aggregator: Default + Clone + Send + 'static {
    type In: Raw;
    type Out: Raw;
    /// Whether a state holds all values of its group, so that `merge` is much work.
    const HOLDS: bool = false;
    fn add(&mut self, value: Self::In);
    fn merge(&mut self, later: Self);
    /// Called after at least one `add`.
    fn finish(self) -> Self::Out;
}

pub struct Aggregate {
    pub name: &'static str,
    pub about: &'static str,
    /// Input values, and what the aggregate gives for them.
    pub example: &'static [f64],
    pub gives: &'static str,
    /// One entry for each input type that is supported.
    pub kinds: &'static [Kind],
}

/// An aggregate at work, with a state for each group.
pub trait Running {
    /// Takes some rows of the input column, the group of each, and the number
    /// of groups so far.
    fn add(&mut self, values: Values, groups: &[u32], n: usize);
    /// Takes values that do not exist yet: `read` makes those of some of the
    /// rows, piece by piece. Only for a single group; gives `false` if it
    /// did nothing because this aggregate needs all values at once.
    fn add_made(&mut self, _rows: usize, _read: &Read) -> bool {
        false
    }
    /// The result for each group. Every group must have got a value.
    fn finish(self: Box<Self>) -> Vec<i64>;
}

/// Makes the values of a range of rows, and passes them on in pieces.
pub type Read<'a> = dyn Fn(Range<usize>, &mut dyn FnMut(&[i64])) + Sync + 'a;

pub type Starter = fn() -> Box<dyn Running>;

pub struct Kind {
    pub input: Ty,
    pub output: Ty,
    pub start: Starter,
}

/// Registers an aggregator for its input type.
pub const fn kind<A: Aggregator>() -> Kind {
    Kind { input: A::In::TY, output: A::Out::TY, start: || Box::new(States::<A>(Vec::new())) }
}

/// A Rust type that can be read from and written to a column.
pub trait Raw: Copy + 'static {
    const TY: Ty;
    fn read(raw: i64) -> Self;
    fn write(self) -> i64;
}

/// A text value, as its number in the text table.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Text(pub i64);

impl Text {
    pub fn get(self) -> &'static str {
        text::get(self.0)
    }
}

impl Raw for i64 {
    const TY: Ty = INT;
    fn read(raw: i64) -> i64 {
        raw
    }
    fn write(self) -> i64 {
        self
    }
}
impl Raw for f64 {
    const TY: Ty = FLOAT;
    fn read(raw: i64) -> f64 {
        f64::from_bits(raw as u64)
    }
    fn write(self) -> i64 {
        // Adding zero turns -0.0 into 0.0, so the two compare equal as bits.
        (self + 0.0).to_bits() as i64
    }
}
impl Raw for bool {
    const TY: Ty = BOOL;
    fn read(raw: i64) -> bool {
        raw != 0
    }
    fn write(self) -> i64 {
        self as i64
    }
}
impl Raw for Text {
    const TY: Ty = STR;
    fn read(raw: i64) -> Text {
        Text(raw)
    }
    fn write(self) -> i64 {
        self.0
    }
}
/// Days since 1970-01-01.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Date(pub i64);

impl Raw for Date {
    const TY: Ty = DATE;
    fn read(raw: i64) -> Date {
        Date(raw)
    }
    fn write(self) -> i64 {
        self.0
    }
}
/// A date with a time, in microseconds since 1970-01-01.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Time(pub i64);

impl Raw for Time {
    const TY: Ty = TIME;
    fn read(raw: i64) -> Time {
        Time(raw)
    }
    fn write(self) -> i64 {
        self.0
    }
}
impl Raw for Option<f64> {
    const TY: Ty = Ty::new(Base::Float, true);
    fn read(raw: i64) -> Option<f64> {
        Some(f64::read(raw)).filter(|v| !v.is_nan())
    }
    fn write(self) -> i64 {
        self.unwrap_or(f64::NAN).write()
    }
}

struct States<A>(Vec<A>);

impl<A: Aggregator> Running for States<A> {
    fn add(&mut self, values: Values, groups: &[u32], n: usize) {
        self.0.resize(n, A::default());
        let work = |states: &mut [A], range: Range<usize>| {
            if let [only] = states {
                // Working on a local copy keeps the state in registers.
                let mut state = ::std::mem::take(only);
                values.each(range, |_, values| {
                    values.iter().for_each(|v| state.add(A::In::read(*v)));
                });
                *only = state;
            } else {
                values.each(range, |start, values| {
                    for (v, g) in values.iter().zip(&groups[start..]) {
                        states[*g as usize].add(A::In::read(*v));
                    }
                });
            }
        };
        let parts = parallel::parts(values.len());
        if n > 20_000 {
            if parts == 1 {
                return work(&mut self.0, 0..values.len());
            }
            // With many groups, a state per group per core costs too much. So
            // every core takes care of some groups, in all rows.
            let mut rest = &mut self.0[..];
            let mut shares = Vec::new();
            for i in 0..parts {
                let (low, high) = (n * i / parts, n * (i + 1) / parts);
                let (share, others) = rest.split_at_mut(high - low);
                rest = others;
                shares.push((low, share));
            }
            parallel::each(shares, |(low, share)| {
                values.each(0..values.len(), |start, values| {
                    for (v, g) in values.iter().zip(&groups[start..]) {
                        if let Some(state) = share.get_mut((*g as usize).wrapping_sub(low)) {
                            state.add(A::In::read(*v));
                        }
                    }
                });
            });
            return;
        }
        let some = |range| {
            let mut states = vec![A::default(); n];
            work(&mut states, range);
            states
        };
        let states = match A::HOLDS {
            true => parallel::map(values.len(), parts, some),
            false => parallel::pieces(values.len(), some),
        };
        for part in states {
            for (a, b) in self.0.iter_mut().zip(part) {
                a.merge(b);
            }
        }
    }

    fn add_made(&mut self, rows: usize, read: &Read) -> bool {
        self.0.resize(1, A::default());
        let states = parallel::pieces(rows, |range| {
            let mut state = A::default();
            read(range, &mut |values| {
                let mut own = ::std::mem::take(&mut state);
                values.iter().for_each(|v| own.add(A::In::read(*v)));
                state = own;
            });
            state
        });
        states.into_iter().for_each(|state| self.0[0].merge(state));
        true
    }

    fn finish(self: Box<Self>) -> Vec<i64> {
        self.0.into_iter().map(|s| s.finish().write()).collect()
    }
}

include!(concat!(env!("OUT_DIR"), "/aggregates.rs"));

pub fn all() -> impl Iterator<Item = &'static Aggregate> {
    ALL.iter().flat_map(|a| a.iter())
}
