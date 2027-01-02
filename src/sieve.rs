//! Filters that compare columns with values, such as `price > 100 and city == "Lima"`, for many
//! rows with one instruction. Most columns keep their values as codes of one or two bytes, and here
//! the codes are compared, so 16 or 32 rows are done at once. Kernels then only get the rows that
//! stay.
use crate::ast::Op;
use crate::column::{Code, Codes, How, Narrow, Values, each_size};
use crate::ir::{Kernel, Stage};
use crate::parallel;
use crate::skip::{self, Rule, compare, lift};
use crate::table::Table;
use crate::types::Base;
use std::ops::Range;

enum Test<'a> {
    All(Vec<Test<'a>>),
    Any(Vec<Test<'a>>),
    /// The code is so much above the first number, or less than that.
    Codes(&'a Codes, u64, u64),
    Wide {
        values: &'a [i64],
        from: Base,
        base: Base,
        op: Op,
        value: i64,
    },
    /// Not missing.
    There(&'a [i64], Base),
}

pub struct Sieve<'a> {
    /// For each of the first filters of the kernel.
    tests: Vec<Test<'a>>,
    /// Whether the last of them lets through only what the filter does.
    exact: bool,
    /// Whether the kernel does nothing but these filters.
    pub is_all: bool,
}

impl<'a> Sieve<'a> {
    /// `None` if the first filter is of another kind.
    pub fn new(k: &Kernel, table: &'a Table, capture: &dyn Fn(usize) -> i64) -> Option<Self> {
        let (mut tests, mut exact) = (Vec::new(), true);
        for stage in &k.stages {
            let Stage::Where(e) = stage else { break };
            let Some(test) =
                skip::rule(e, capture).and_then(|(rule, all)| Some((test(&rule, table)?, all)))
            else {
                break;
            };
            tests.push(test.0);
            exact = test.1;
            if !exact {
                break;
            }
        }
        let is_all = exact && tests.len() == k.stages.len();
        (!tests.is_empty()).then_some(Sieve { tests, exact, is_all })
    }

    /// Sets what stays of some rows to 1 in `mask` and everything else to 0. Writes how many passed
    /// each filter, as far as that is sure, and returns how many stay and for how many filters it
    /// is sure.
    pub fn run(&self, rows: Range<usize>, mask: &mut [u8], passed: &mut [i64]) -> (usize, usize) {
        let mut n = rows.len();
        mask.fill(1);
        for (test, passed) in self.tests.iter().zip(passed) {
            test.run(rows.clone(), mask, true);
            n = parallel::wide(
                #[inline(always)]
                || {
                    // So few do not get too many for a byte.
                    let few = |few: &[u8]| few.iter().sum::<u8>() as usize;
                    mask.chunks(128).map(few).sum()
                },
            );
            *passed = n as i64;
        }
        (n, self.tests.len() - !self.exact as usize)
    }
}

fn test<'a>(rule: &Rule, table: &'a Table) -> Option<Test<'a>> {
    let all = |rules: &[Rule]| rules.iter().map(|r| test(r, table)).collect::<Option<Vec<_>>>();
    Some(match rule {
        Rule::All(rules) => Test::All(all(rules)?),
        Rule::Any(rules) => Test::Any(all(rules)?),
        Rule::There { column, base } => match table.columns[*column].values() {
            Values::Wide(values) => Test::There(values, *base),
            Values::Narrow(n) => Test::Codes(&n.codes, 0, top(n)),
        },
        Rule::Compare { column, from, base, op, value } => {
            let (from, base, op, value) = (*from, *base, *op, *value);
            if base == Base::Str && op != Op::Eq {
                return None;
            }
            // The numbers of texts are only good for this one.
            let of = if base == Base::Str { Base::Int } else { base };
            match table.columns[*column].values() {
                Values::Wide(values) => Test::Wide { values, from, base, op, value },
                Values::Narrow(n) => {
                    let first = |more: bool| {
                        first(n.how, top(n), |v| {
                            compare(of, lift(v, from, base), value)
                                .is_some_and(|o| o.is_lt() || more && o.is_eq())
                        })
                    };
                    let (low, high) = match op {
                        _ if compare(of, value, value).is_none() => (0, 0),
                        Op::Eq => (first(false), first(true)),
                        Op::Lt => (0, first(false)),
                        Op::Le => (0, first(true)),
                        Op::Gt => (first(true), top(n)),
                        Op::Ge => (first(false), top(n)),
                        _ => return None,
                    };
                    Test::Codes(&n.codes, low, high - low)
                }
            }
        }
    })
}

/// The code for missing values, which is above all others.
fn top(n: &Narrow) -> u64 {
    fn of<C: Code>(_: &[C]) -> u64 {
        C::MISSING.wide() as u64
    }
    each_size!(&n.codes, codes => of(codes))
}

/// The first code whose value is not below something. A higher code never has a lower value.
fn first(how: How, top: u64, is_below: impl Fn(i64) -> bool) -> u64 {
    let (mut low, mut high) = (0, top);
    while low < high {
        let middle = (low + high) / 2;
        if is_below(how.value_or_end(middle as i64)) { low = middle + 1 } else { high = middle }
    }
    low
}

impl Test<'_> {
    /// Combines the answer for each row with `mask`, by `and` or by `or`.
    fn run(&self, rows: Range<usize>, mask: &mut [u8], and: bool) {
        #[inline(always)]
        fn put<T: Copy>(values: &[T], mask: &mut [u8], and: bool, f: impl Fn(T) -> bool) {
            parallel::wide(
                #[inline(always)]
                || match and {
                    true => mask.iter_mut().zip(values).for_each(|(m, v)| *m &= f(*v) as u8),
                    false => mask.iter_mut().zip(values).for_each(|(m, v)| *m |= f(*v) as u8),
                },
            )
        }
        match self {
            Test::All(tests) | Test::Any(tests) => {
                let own = matches!(self, Test::All(_));
                if own == and {
                    return tests.iter().for_each(|t| t.run(rows.clone(), mask, and));
                }
                let mut room = [0; PIECE];
                let room = &mut room[..rows.len()];
                room.fill(own as u8);
                tests.iter().for_each(|t| t.run(rows.clone(), room, own));
                put(room, mask, and, |v| v == 1);
            }
            Test::Codes(codes, low, size) => match codes {
                Codes::One(c) => {
                    let (low, size) = (*low as u8, *size as u8);
                    put(&c[rows], mask, and, |v| v.wrapping_sub(low) < size)
                }
                Codes::Two(c) => {
                    let (low, size) = (*low as u16, *size as u16);
                    put(&c[rows], mask, and, |v| v.wrapping_sub(low) < size)
                }
                Codes::Four(c) => {
                    let (low, size) = (*low as u32, *size as u32);
                    put(&c[rows], mask, and, |v| v.wrapping_sub(low) < size)
                }
            },
            Test::There(values, Base::Float) => {
                put(&values[rows], mask, and, |v| !f64::from_bits(v as u64).is_nan())
            }
            Test::There(values, base) => {
                let missing = base.missing();
                put(&values[rows], mask, and, |v| v != missing)
            }
            Test::Wide { values, from, base, op, value } => {
                let (values, from, base, value) = (&values[rows], *from, *base, *value);
                let float = |v: i64| f64::from_bits(v as u64);
                macro_rules! each {
                    ($of:expr) => {{
                        let (of, to) = ($of, float(value));
                        match op {
                            Op::Eq => put(values, mask, and, |v| of(v) == to),
                            Op::Lt => put(values, mask, and, |v| of(v) < to),
                            Op::Le => put(values, mask, and, |v| of(v) <= to),
                            Op::Gt => put(values, mask, and, |v| of(v) > to),
                            _ => put(values, mask, and, |v| of(v) >= to),
                        }
                    }};
                }
                match base {
                    Base::Float if from == Base::Int => {
                        each!(|v: i64| if v == crate::types::MISSING { f64::NAN } else { v as f64 })
                    }
                    Base::Float => each!(float),
                    _ => {
                        let there = |v: i64| v != crate::types::MISSING;
                        let of = |v: i64| lift(v, from, base);
                        match op {
                            Op::Eq => put(values, mask, and, |v| there(v) & (of(v) == value)),
                            Op::Lt => put(values, mask, and, |v| there(v) & (of(v) < value)),
                            Op::Le => put(values, mask, and, |v| there(v) & (of(v) <= value)),
                            Op::Gt => put(values, mask, and, |v| there(v) & (of(v) > value)),
                            _ => put(values, mask, and, |v| there(v) & (of(v) >= value)),
                        }
                    }
                }
            }
        }
    }
}

/// So many rows at most can be asked for at once.
pub const PIECE: usize = 4096;

/// For each combination of eight bits, the places of those that are set.
static SET: [[u8; 8]; 256] = {
    let mut all = [[0; 8]; 256];
    let mut bits = 0;
    while bits < 256 {
        let (mut bit, mut n) = (0, 0);
        while bit < 8 {
            if bits >> bit & 1 == 1 {
                all[bits][n] = bit as u8;
                n += 1;
            }
            bit += 1;
        }
        bits += 1;
    }
    all
};

/// Which of a few rows stay.
pub struct Chosen {
    pub mask: Vec<u8>,
    /// How many, and their places, if the processor needs them.
    n: usize,
    places: Box<[u16; PIECE + 8]>,
}

impl Default for Chosen {
    fn default() -> Self {
        Chosen { mask: Vec::new(), n: 0, places: Box::new([0; PIECE + 8]) }
    }
}

impl Chosen {
    /// To be called after `n` places in `mask` were set to 1, and the others to 0. There are at
    /// most `PIECE`.
    pub fn is_set(&mut self, n: usize) {
        assert!(self.mask.len() <= PIECE);
        self.n = n;
        if !can_squeeze() {
            self.find_places();
        }
    }

    fn find_places(&mut self) {
        let (mask, out) = (&self.mask, &mut self.places);
        parallel::wide(
            #[inline(always)]
            || {
                let mut n = 0;
                let mut add = |i: usize, eight: [u8; 8]| {
                    let word = u64::from_le_bytes(eight);
                    // Brings the lowest bits of the bytes together.
                    let bits = (word.wrapping_mul(0x0102_0408_1020_4080) >> 56) as usize;
                    // Always writes eight, which is faster, and the next ones overwrite what is
                    // too much.
                    if let Some(room) = out[n..].first_chunk_mut::<8>() {
                        for (o, place) in room.iter_mut().zip(&SET[bits]) {
                            *o = (i * 8) as u16 + *place as u16;
                        }
                    }
                    n += bits.count_ones() as usize;
                };
                let (words, rest) = mask.as_chunks::<8>();
                words.iter().enumerate().for_each(|(i, eight)| add(i, *eight));
                let mut last = [0; 8];
                last[..rest.len()].copy_from_slice(rest);
                add(words.len(), last);
            },
        );
    }

    /// Copies what stays of the values of these rows to the start of `out`.
    pub fn pick<T: Copy>(&self, values: &[T], out: &mut [T]) {
        let (values, out) = (&values[..self.mask.len()], &mut out[..self.n]);
        #[cfg(target_arch = "x86_64")]
        if can_squeeze() {
            // SAFETY: the processor can do it, and the lengths were checked.
            return unsafe { squeeze(values, &self.mask, out) };
        }
        let places = &self.places[..self.n];
        out.iter_mut().zip(places).for_each(|(o, place)| *o = values[*place as usize]);
    }
}

/// Whether the processor puts values together that are apart, up to 64 with one instruction. Those
/// of Intel since 2019 and of AMD since 2022 mostly do.
pub fn can_squeeze() -> bool {
    #[cfg(target_arch = "x86_64")]
    return is_x86_feature_detected!("avx512f")
        && is_x86_feature_detected!("avx512bw")
        && is_x86_feature_detected!("avx512vbmi2");
    #[cfg(not(target_arch = "x86_64"))]
    false
}

/// # Safety
/// `can_squeeze` has to be true, `mask` has to be as long as `values` and only have 0 and 1, and
/// `out` needs room for as many as there are of the 1.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx512f,avx512bw,avx512vbmi2,popcnt")]
unsafe fn squeeze<T: Copy>(values: &[T], mask: &[u8], out: &mut [T]) {
    use std::arch::x86_64::*;
    let size = size_of::<T>();
    let at_once = 64 / size;
    let all = if at_once == 64 { u64::MAX } else { (1 << at_once) - 1 };
    let mut n = 0;
    for (i, mask) in mask.chunks(64).enumerate() {
        let some = if mask.len() == 64 { u64::MAX } else { (1 << mask.len()) - 1 };
        // SAFETY: only what is inside is read.
        let bytes = unsafe { _mm512_maskz_loadu_epi8(some, mask.as_ptr().cast()) };
        let bits = _mm512_test_epi8_mask(bytes, bytes);
        for part in 0..size {
            let bits = bits >> (part * at_once) & all;
            let some = some >> (part * at_once) & all;
            if bits == 0 {
                continue;
            }
            let count = bits.count_ones();
            let first = u64::MAX >> (64 - count);
            // SAFETY: as above, and what is written was counted, so it fits.
            unsafe {
                let from = values.as_ptr().add(i * 64 + part * at_once);
                let to = out.as_mut_ptr().add(n);
                match size {
                    1 => {
                        let v = _mm512_maskz_loadu_epi8(some, from.cast());
                        _mm512_mask_storeu_epi8(
                            to.cast(),
                            first,
                            _mm512_maskz_compress_epi8(bits, v),
                        );
                    }
                    2 => {
                        let v = _mm512_maskz_loadu_epi16(some as u32, from.cast());
                        let v = _mm512_maskz_compress_epi16(bits as u32, v);
                        _mm512_mask_storeu_epi16(to.cast(), first as u32, v);
                    }
                    4 => {
                        let v = _mm512_maskz_loadu_epi32(some as u16, from.cast());
                        let v = _mm512_maskz_compress_epi32(bits as u16, v);
                        _mm512_mask_storeu_epi32(to.cast(), first as u16, v);
                    }
                    _ => {
                        let v = _mm512_maskz_loadu_epi64(some as u8, from.cast());
                        let v = _mm512_maskz_compress_epi64(bits as u8, v);
                        _mm512_mask_storeu_epi64(to.cast(), first as u8, v);
                    }
                }
            }
            n += count as usize;
        }
    }
    debug_assert_eq!(n, out.len());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chosen_rows_are_picked() {
        fn check<T: Copy + PartialEq + std::fmt::Debug>(mask: &[u8], value: impl Fn(usize) -> T) {
            let values: Vec<T> = (0..mask.len()).map(value).collect();
            let want: Vec<T> =
                (0..mask.len()).filter(|i| mask[*i] == 1).map(|i| values[i]).collect();
            if want.is_empty() {
                return;
            }
            let mut chosen = Chosen { mask: mask.to_vec(), ..Default::default() };
            chosen.is_set(want.len());
            let mut out = vec![want[0]; want.len()];
            chosen.pick(&values, &mut out);
            assert_eq!(out, want);
            chosen.find_places();
            let places = &chosen.places[..want.len()];
            assert_eq!(places.iter().map(|p| values[*p as usize]).collect::<Vec<T>>(), want);
        }
        for (len, every) in
            [(0, 1), (1, 1), (7, 2), (4096, 1), (4095, 3), (100, 50), (65, 64), (200, 7)]
        {
            let mask: Vec<u8> = (0..len).map(|i| (i % every == 0) as u8).collect();
            check(&mask, |i| i as u8);
            check(&mask, |i| i as u16);
            check(&mask, |i| i as u32);
            check(&mask, |i| i as i64);
        }
    }
}
