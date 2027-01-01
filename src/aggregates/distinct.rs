use super::{Aggregate, Date, Kind, Raw, Running, Text, Time};
use crate::keys::group_ids;
use crate::types::INT;
use std::marker::PhantomData;
use std::sync::Arc;

pub const AGGREGATES: &[Aggregate] = &[Aggregate {
    name: "distinct",
    about: "How many different values there are.",
    example: &[1.0, 2.0, 1.0],
    gives: "2",
    kinds: &[kind::<i64>(), kind::<f64>(), kind::<Text>(), kind::<Date>(), kind::<Time>()],
}];

const fn kind<T: Raw>() -> Kind {
    Kind { input: T::TY, output: INT, start: || Box::new(Distinct::<T> { groups: Vec::new(), values: Vec::new(), kept: 0, n: 0, of: PhantomData }) }
}

/// The different pairs of a group and a value. Counting pairs of all groups
/// at once can use all cores, whatever the sizes of the groups.
struct Distinct<T> {
    groups: Vec<i64>,
    values: Vec<i64>,
    /// How many pairs were left when repeated ones were last removed.
    kept: usize,
    n: usize,
    of: PhantomData<T>,
}

impl<T> Distinct<T> {
    fn remove_repeated(&mut self) {
        let pairs = [&mut self.groups, &mut self.values].map(|c| Arc::new(std::mem::take(c)));
        let (_, first) = group_ids(&pairs, pairs[0].len());
        let [groups, values] = pairs.map(|c| first.iter().map(|row| c[*row as usize]).collect());
        (self.groups, self.values, self.kept) = (groups, values, first.len());
    }
}

impl<T: Raw> Running for Distinct<T> {
    fn add(&mut self, values: &[i64], groups: &[u32], n: usize) {
        self.n = n;
        self.groups.extend(groups.iter().map(|g| *g as i64));
        self.values.extend(values.iter().map(|v| T::read(*v).write()));
        if self.kept > 0 && self.values.len() > self.kept * 2 {
            self.remove_repeated();
        }
        self.kept = self.kept.max(1);
    }

    fn finish(mut self: Box<Self>) -> Vec<i64> {
        self.remove_repeated();
        let mut counts = vec![0; self.n];
        self.groups.iter().for_each(|g| counts[*g as usize] += 1);
        counts
    }
}
