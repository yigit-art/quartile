use super::{Aggregate, Date, Kind, Raw, Running, Text, Time};
use crate::column::Values;
use crate::keys::different;
use crate::types::{Base, INT};
use std::borrow::Cow;
use std::marker::PhantomData;

pub const AGGREGATES: &[Aggregate] = &[Aggregate {
    name: "distinct",
    about: "How many different values there are.",
    example: &[1.0, 2.0, 1.0],
    gives: "2",
    kinds: &[kind::<i64>(), kind::<f64>(), kind::<Text>(), kind::<Date>(), kind::<Time>()],
}];

const fn kind<T: Raw>() -> Kind {
    Kind { input: T::TY, output: INT, start: |_| Box::new(Distinct::<T> { pairs: Vec::new(), sorted_out: 0, n: 0, of: PhantomData }) }
}

/// The different pairs of a group and a value. Looking at pairs of all groups
/// at once can use all cores, whatever the sizes of the groups.
struct Distinct<T> {
    /// Those of each batch, one after the other.
    pairs: Vec<(u32, i64)>,
    /// How many of them, from the start, are surely different.
    sorted_out: usize,
    n: usize,
    of: PhantomData<T>,
}

impl<T> Distinct<T> {
    fn remove_repeated(&mut self) {
        if self.sorted_out < self.pairs.len() {
            let (groups, values): (Vec<u32>, Vec<i64>) = std::mem::take(&mut self.pairs).into_iter().unzip();
            self.pairs = different(&groups, &values, self.n);
            self.sorted_out = self.pairs.len();
        }
    }
}

impl<T: Raw> Running for Distinct<T> {
    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any> {
        self
    }

    fn add(&mut self, values: Values, groups: &[u32], n: usize) {
        self.n = n;
        // Some values can be written in two ways, such as 0.0 and -0.0.
        let values = values.all();
        let values: Cow<[i64]> = match T::TY.base {
            Base::Float => crate::parallel::fill(values.len(), |i| T::read(values[i]).write()).into(),
            _ => values,
        };
        let new = different(groups, &values, n);
        if self.pairs.is_empty() {
            self.sorted_out = new.len();
            self.pairs = new;
            return;
        }
        self.pairs.extend(new);
        if self.pairs.len() > self.sorted_out * 2 {
            self.remove_repeated();
        }
    }

    fn finish(mut self: Box<Self>) -> Vec<i64> {
        self.remove_repeated();
        let mut counts = vec![0; self.n];
        self.pairs.iter().for_each(|(g, _)| counts[*g as usize] += 1);
        counts
    }
}
