//! Aggregates such as `mean`. Each file in this directory adds one; `build.rs`
//! finds them, and their `example` is run as a test.
use crate::column::{PIECE, Values};
use crate::parallel;
use crate::text;
use crate::types::*;
use ::std::any::Any;
use ::std::ops::Range;

/// Summarizes the values of one group. Large inputs are split between cores,
/// each with its own state, and `merge` combines the states in row order.
pub trait Aggregator: Default + Clone + Send + 'static {
    type In: Raw;
    type Out: Raw;
    /// Whether a state holds all values of its group, so that `merge` is much work.
    const HOLDS: bool = false;
    fn add(&mut self, value: Self::In);
    /// The same as `add` with each of the values, as they are stored.
    fn add_all(&mut self, values: &[i64]) {
        values.iter().for_each(|v| self.add(Self::In::read(*v)));
    }
    /// So many more values may come.
    fn expect(&mut self, _more: usize) {}
    fn merge(&mut self, later: Self);
    /// Called after at least one `add`.
    fn finish(self) -> Self::Out;
    /// For `quantile`, which also needs to know the share of the values that are below its result.
    fn finish_at(self, _share: f64) -> Self::Out {
        self.finish()
    }
}

/// The sum of floats. Many are added in several sums at once, which takes much less time, and then
/// fewer small errors add up, too.
fn sum(values: &[i64]) -> f64 {
    const AT_ONCE: usize = 16;
    let float = |v: &i64| f64::from_bits(*v as u64);
    if values.len() < 16 * AT_ONCE {
        return values.iter().map(float).sum();
    }
    parallel::wide(
        #[inline(always)]
        || {
            let (chunks, rest) = values.as_chunks::<AT_ONCE>();
            let mut sums = [0.0; AT_ONCE];
            for chunk in chunks {
                sums.iter_mut().zip(chunk).for_each(|(sum, v)| *sum += float(v));
            }
            sums.iter().sum::<f64>() + rest.iter().map(float).sum::<f64>()
        },
    )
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

impl Aggregate {
    /// How it is called.
    pub fn form(&self) -> String {
        match self.name {
            "count" => "count()".into(),
            WITH_SHARE => "quantile(column, 0.9)".into(),
            name => format!("{name}(column)"),
        }
    }
}

/// An aggregate at work, with a state for each group.
pub trait Running: Send {
    /// Takes some rows of the input column, the group of each, and the number
    /// of groups so far.
    fn add(&mut self, values: Values, groups: &[u32], n: usize);
    /// Takes values that do not exist yet: `read` makes those of some of the
    /// rows, piece by piece. Only for a single group; gives `false` if it
    /// did nothing because this aggregate needs all values at once.
    fn add_made(&mut self, _rows: usize, _read: &Read) -> bool {
        false
    }
    /// Whether `add_few` and `merge` are worth it.
    fn for_few(&self) -> bool {
        false
    }
    /// Takes the values of a few rows, beginning with `start`, on this thread.
    fn add_few(&mut self, _values: Values, _start: usize, _groups: &[u32], _n: usize) {
        unreachable!()
    }
    /// Takes over what the same aggregate has for other rows, which come later. `to` says which of
    /// the `n` groups each of its groups is.
    fn merge(&mut self, _later: Box<dyn Running>, _to: &[u32], _n: usize) {
        unreachable!()
    }
    fn into_any(self: Box<Self>) -> Box<dyn Any>;
    /// The result for each group. Every group must have got a value.
    fn finish(self: Box<Self>) -> Vec<i64>;
}

/// Makes the values of a range of rows, and passes them on in pieces.
pub type Read<'a> = dyn Fn(Range<usize>, &mut dyn FnMut(&[i64])) + Sync + 'a;

/// The argument is the second one of `quantile`, and means nothing to the others.
pub type Starter = fn(f64) -> Box<dyn Running>;

/// The aggregate that is called with a second argument.
pub const WITH_SHARE: &str = "quantile";

pub struct Kind {
    pub input: Ty,
    pub output: Ty,
    pub start: Starter,
}

/// Registers an aggregator for its input type.
pub const fn kind<A: Aggregator>() -> Kind {
    Kind {
        input: A::In::TY,
        output: A::Out::TY,
        start: |share| Box::new(States::<A>(Vec::new(), share)),
    }
}

/// A Rust type that can be read from and written to a column.
pub trait Raw: Copy + Send + 'static {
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

struct States<A>(Vec<A>, f64);

impl<A: Aggregator> Running for States<A> {
    fn add(&mut self, values: Values, groups: &[u32], n: usize) {
        self.0.resize(n, A::default());
        let work = |states: &mut [A], range: Range<usize>| {
            if let [only] = states {
                // Working on a local copy keeps the state in registers.
                let mut state = ::std::mem::take(only);
                values.each(range, |_, values| {
                    state.add_all(values);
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
        let some = |range: Range<usize>| {
            let mut states = vec![A::default(); n];
            if let [only] = &mut states[..] {
                only.expect(range.len());
            }
            work(&mut states, range);
            states
        };
        let states = match A::HOLDS {
            true => parallel::map(values.len(), parts, some),
            false => parallel::pieces(values.len(), some),
        };
        if let ([only], true) = (&mut self.0[..], A::HOLDS) {
            only.expect(values.len());
        }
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
                for values in values.chunks(PIECE) {
                    let mut own = ::std::mem::take(&mut state);
                    own.add_all(values);
                    state = own;
                }
            });
            state
        });
        states.into_iter().for_each(|state| self.0[0].merge(state));
        true
    }

    fn add_few(&mut self, values: Values, start: usize, groups: &[u32], n: usize) {
        self.0.resize(n, A::default());
        let states = &mut self.0[..];
        let rows = start..start + groups.len();
        if let [only] = states {
            return values.each(rows, |_, values| only.add_all(values));
        }
        values.each(rows, |at, values| {
            for (v, g) in values.iter().zip(&groups[at - start..]) {
                states[*g as usize].add(A::In::read(*v));
            }
        });
    }

    fn merge(&mut self, later: Box<dyn Running>, to: &[u32], n: usize) {
        self.0.resize(n, A::default());
        let later = later.into_any().downcast::<Self>().expect("the same aggregate");
        later.0.into_iter().zip(to).for_each(|(state, g)| self.0[*g as usize].merge(state));
    }

    fn for_few(&self) -> bool {
        // States that hold all values are better given few large parts.
        !A::HOLDS
    }

    fn into_any(self: Box<Self>) -> Box<dyn Any> {
        self
    }

    fn finish(self: Box<Self>) -> Vec<i64> {
        let share = self.1;
        self.0.into_iter().map(|s| s.finish_at(share).write()).collect()
    }
}

include!(concat!(env!("OUT_DIR"), "/aggregates.rs"));
pub use quantile::between;

pub fn all() -> impl Iterator<Item = &'static Aggregate> {
    ALL.iter().flat_map(|a| a.iter())
}
