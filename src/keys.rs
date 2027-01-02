//! Finding equal keys: the core of `group` and `join`.
use crate::column::{Code, Narrow, PIECE, Values, each_size, top};
use crate::parallel::{self, Buffer, Cells};
use crate::table::Column;
use crate::text::FastHasher;
use crate::types::MISSING;
use std::borrow::Cow;
use std::hash::Hasher;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

pub const NONE: u32 = u32::MAX;

/// The key of every row as a single number.
pub struct Keys<'a> {
    numbers: Cow<'a, [u64]>,
    rows: usize,
    columns: Vec<&'a Column>,
}

/// Turns the keys of tables into numbers that can be compared between the
/// tables. Also returns whether equal numbers always mean equal keys; if not,
/// the numbers are hashes.
pub fn number<'a>(tables: &[(Vec<&'a Column>, usize)]) -> (Vec<Keys<'a>>, bool) {
    let wide = tables[0].0.len();
    if wide == 1 {
        let keys = |(columns, _): &(Vec<&'a Column>, usize)| {
            // Those of a narrow column are made when they are needed.
            let numbers: &[u64] = match columns[0].values() {
                // SAFETY: both are plain 8-byte numbers.
                Values::Wide(column) => unsafe {
                    std::slice::from_raw_parts(column.as_ptr() as *const u64, column.len())
                },
                Values::Narrow(_) => &[],
            };
            Keys { numbers: numbers.into(), rows: columns[0].len(), columns: columns.clone() }
        };
        return (tables.iter().map(keys).collect(), true);
    }
    // If the ranges of the columns are narrow enough, they fit side by side.
    let mut places = Vec::new();
    let mut used = 0;
    for c in 0..wide {
        let range =
            tables.iter().filter_map(|(columns, _)| range(columns[c].values())).reduce(both);
        let (low, high) = range.unwrap_or((0, 0));
        places.push((low, used));
        used += 64 - high.wrapping_sub(low).leading_zeros();
    }
    let exact = used <= 64;
    let keys = tables
        .iter()
        .map(|(columns, rows)| {
            let numbers = if exact {
                let mut numbers = Buffer::new(*rows);
                let cells = numbers.cells();
                parallel::pieces(*rows, |range| {
                    for start in range.clone().step_by(PIECE) {
                        let piece = start..range.end.min(start + PIECE);
                        // SAFETY: the pieces do not overlap, and these are plain numbers.
                        let out = unsafe { cells.slice(piece.clone()) };
                        out.fill(0u64);
                        for (column, (low, shift)) in columns.iter().zip(&places) {
                            column.values().each(piece.clone(), |_, values| {
                                for (n, v) in out.iter_mut().zip(values) {
                                    *n |= (v.wrapping_sub(*low) as u64).unbounded_shl(*shift);
                                }
                            });
                        }
                    }
                });
                // SAFETY: the pieces cover all rows.
                unsafe { numbers.done() }
            } else {
                let columns: Vec<_> = columns.iter().map(|c| c.values().all()).collect();
                parallel::fill(*rows, |row| {
                    let mut h = FastHasher::default();
                    columns.iter().for_each(|column| h.write_i64(column[row]));
                    h.finish()
                })
            };
            Keys { numbers: numbers.into(), rows: *rows, columns: columns.clone() }
        })
        .collect();
    (keys, exact)
}

fn both(a: (i64, i64), b: (i64, i64)) -> (i64, i64) {
    (a.0.min(b.0), a.1.max(b.1))
}

/// The lowest and the highest value.
pub fn range(column: Values) -> Option<(i64, i64)> {
    parallel::pieces(column.len(), |part| {
        let mut found = (i64::MAX, i64::MIN);
        column.each(part, |_, values| {
            found = values.iter().fold(found, |r, v| both(r, (*v, *v)));
        });
        (found.0 <= found.1).then_some(found)
    })
    .into_iter()
    .flatten()
    .reduce(both)
}

#[inline(always)]
fn hash(number: u64) -> u64 {
    let h = number.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    (h ^ (h >> 32)).wrapping_mul(0xd6e8_feb8_6659_fd93)
}

/// Numbers distinct keys in order of first appearance.
struct Groups<'a> {
    keys: &'a Keys<'a>,
    exact: bool,
    slots: Vec<u32>,
    /// The first row of each group, and its key.
    first: Vec<u32>,
    numbers: Vec<u64>,
}

impl<'a> Groups<'a> {
    fn new(keys: &'a Keys<'a>, exact: bool) -> Self {
        Groups { keys, exact, slots: vec![NONE; 256], first: Vec::new(), numbers: Vec::new() }
    }

    #[inline(always)]
    fn id(&mut self, row: u32, number: u64) -> u32 {
        let mask = self.slots.len() - 1;
        let mut i = hash(number) as usize & mask;
        loop {
            let g = self.slots[i];
            if g == NONE {
                break;
            }
            if self.numbers[g as usize] == number
                && (self.exact || self.keys.same(self.first[g as usize], self.keys, row))
            {
                return g;
            }
            i = (i + 1) & mask;
        }
        let g = self.first.len() as u32;
        self.slots[i] = g;
        self.first.push(row);
        self.numbers.push(number);
        if self.first.len() * 2 > self.slots.len() {
            self.grow();
        }
        g
    }

    #[cold]
    fn grow(&mut self) {
        let mask = self.slots.len() * 4 - 1;
        let mut slots = vec![NONE; mask + 1];
        for (g, number) in self.numbers.iter().enumerate() {
            let mut i = hash(*number) as usize & mask;
            while slots[i] != NONE {
                i = (i + 1) & mask;
            }
            slots[i] = g as u32;
        }
        self.slots = slots;
    }
}

impl Keys<'_> {
    /// The column whose values are the numbers, if it is narrow.
    fn narrow(&self) -> Option<&Narrow> {
        if self.numbers.is_empty() { self.columns[0].narrow() } else { None }
    }

    fn same(&self, row: u32, other: &Keys, other_row: u32) -> bool {
        let mut pairs = self.columns.iter().zip(&other.columns);
        pairs.all(|(a, b)| a.get(row as usize) == b.get(other_row as usize))
    }
}

/// The group of every row, and the first row of every group.
pub fn group_ids(keys: &[Column], rows: usize) -> (Vec<u32>, Vec<u32>) {
    // Keys from a small range are looked up directly. Every core has a list with all places.
    let small = (rows * 2 / parallel::parts(rows)).clamp(1 << 16, 1 << 22);
    if let [only] = keys
        && let Some(n) = only.narrow()
    {
        let keys = Keys { numbers: (&[][..]).into(), rows, columns: vec![only] };
        return each_size!(&n.codes, codes => {
            let size = top(codes) + 2;
            if size <= small {
                // The last place is for missing values.
                let place = |row: usize| (codes[row].wide() as usize).min(size - 1);
                group_places(rows, place, size)
            } else {
                group_numbers(&keys, |row| codes[row].wide() as u64, true)
            }
        });
    }
    let (list, exact) = number(&[(keys.iter().collect(), rows)]);
    let keys = &list[0];
    let numbers = &keys.numbers[..];
    if exact && let Some((low, span)) = narrow(numbers, small as u64) {
        let place = |row: usize| numbers[row].wrapping_sub(low) as usize;
        return group_places(rows, place, span as usize + 1);
    }
    group_numbers(keys, |row| numbers[row], exact)
}

fn group_numbers(
    keys: &Keys,
    number: impl Fn(usize) -> u64 + Sync,
    exact: bool,
) -> (Vec<u32>, Vec<u32>) {
    if parallel::parts(keys.rows) > 1 && mostly_different(keys.rows, &number) {
        return by_hash(keys, number, exact);
    }
    in_parts(
        keys.rows,
        || Groups::new(keys, exact),
        |groups, row| groups.id(row, number(row as usize)),
        |groups| groups.first,
    )
}

/// Groups rows by a place below `size`. Every core finds the first row with each place in its part
/// of the rows, and these are put together without a core that waits for the others.
fn group_places(
    rows: usize,
    place: impl Fn(usize) -> usize + Sync,
    size: usize,
) -> (Vec<u32>, Vec<u32>) {
    let parts = parallel::parts(rows);
    let seen = parallel::map(rows, parts, |range| {
        let (mut seen, mut first) = (vec![NONE; size], Vec::new());
        for row in range {
            let first_row = &mut seen[place(row)];
            if *first_row == NONE {
                *first_row = row as u32;
                first.push(row as u32);
            }
        }
        (seen, first)
    });
    let (seen, mut firsts): (Vec<_>, Vec<_>) = seen.into_iter().unzip();
    let work = firsts.iter_mut().enumerate().collect();
    parallel::each(work, |(i, first): (usize, &mut Vec<u32>)| {
        first.retain(|row| seen[..i].iter().all(|seen| seen[place(*row as usize)] == NONE));
    });
    drop(seen);
    let mut group = Buffer::new(size);
    let cells = group.cells();
    let mut before = 0;
    let numbered = firsts.iter().map(|first| {
        before += first.len();
        (before - first.len(), first)
    });
    parallel::each(numbered.collect(), |(before, first): (usize, &Vec<u32>)| {
        for (g, row) in first.iter().enumerate() {
            // SAFETY: each place is in one list, and only once.
            unsafe { cells.set(place(*row as usize), (before + g) as u32) };
        }
    });
    let ids = parallel::fill(rows, |row| {
        // SAFETY: every row has a place that got its number above.
        unsafe { cells.get(place(row)) }
    });
    (ids, firsts.concat())
}

/// How many rows each of `n` groups has.
pub fn counts(ids: &[u32], n: usize) -> Vec<i64> {
    let count = |range: Range<usize>| {
        // The same group often comes several times in a row, and then a count waits for the one
        // before it, unless they are in different places.
        const AT_ONCE: usize = 4;
        let mut all = vec![[0u32; AT_ONCE]; n];
        let (chunks, rest) = ids[range].as_chunks::<AT_ONCE>();
        for chunk in chunks {
            (0..AT_ONCE).for_each(|i| all[chunk[i] as usize][i] += 1);
        }
        rest.iter().for_each(|g| all[*g as usize][0] += 1);
        all
    };
    if n == 1 {
        return vec![ids.len() as i64];
    }
    let parts = parallel::parts(ids.len());
    if n > 20_000 {
        // The same group seldom comes again at once, and the counts are added up by all cores.
        // Each core has a list of all groups, which should not take more than the numbers do.
        let parts = parts.min(ids.len() * 2 / n).max(1);
        let all = parallel::map(ids.len(), parts, |range| {
            let mut all = vec![0u32; n];
            ids[range].iter().for_each(|g| all[*g as usize] += 1);
            all
        });
        return parallel::fill(n, |g| all.iter().map(|part| part[g] as i64).sum());
    }
    let mut all = vec![0; n];
    for part in parallel::map(ids.len(), parts, count) {
        all.iter_mut().zip(part).for_each(|(a, b)| *a += b.iter().map(|n| *n as i64).sum::<i64>());
    }
    all
}

/// The range of the numbers if it is smaller than `size`.
fn narrow(numbers: &[u64], size: u64) -> Option<(u64, u64)> {
    // SAFETY: both are plain 8-byte numbers.
    let signed =
        unsafe { std::slice::from_raw_parts(numbers.as_ptr() as *const i64, numbers.len()) };
    let (low, high) = range(signed.into())?;
    let span = high.wrapping_sub(low) as u64;
    (span < size).then_some((low as u64, span))
}

/// Guesses from some rows whether there are many groups.
fn mostly_different(rows: usize, number: impl Fn(usize) -> u64) -> bool {
    const SAMPLE: usize = 1 << 14;
    let mut some: Vec<u64> = (0..SAMPLE).map(|i| number(rows / SAMPLE * i)).collect();
    some.sort_unstable();
    some.dedup();
    some.len() > SAMPLE / 2
}

/// Every core numbers the groups in its part of the rows. Then the numbers
/// are made the same everywhere.
fn in_parts<G: Send>(
    rows: usize,
    start: impl Fn() -> G + Sync,
    id: impl Fn(&mut G, u32) -> u32 + Sync,
    finish: impl Fn(G) -> Vec<u32> + Sync,
) -> (Vec<u32>, Vec<u32>) {
    let mut ids = Buffer::new(rows);
    let cells = ids.cells();
    let firsts = parallel::map(rows, parallel::parts(rows), |range| {
        let mut groups = start();
        // SAFETY: every part writes its own rows.
        range.clone().for_each(|row| unsafe { cells.set(row, id(&mut groups, row as u32)) });
        (range, finish(groups))
    });
    // SAFETY: the parts cover all rows.
    let mut ids = unsafe { ids.done() };
    if firsts.len() == 1 {
        return (ids, firsts.into_iter().next().unwrap().1);
    }
    let mut all = start();
    let renamed: Vec<_> = firsts
        .into_iter()
        .map(|(range, first)| {
            (range, first.into_iter().map(|row| id(&mut all, row)).collect::<Vec<u32>>())
        })
        .collect();
    let cells = Cells::of(&mut ids);
    parallel::each(renamed, |(range, new)| {
        // SAFETY: every part has its own rows.
        unsafe { cells.slice(range) }.iter_mut().for_each(|g| *g = new[*g as usize]);
    });
    (ids, finish(all))
}

/// For many groups: rows are first sorted into bins by the hash of their key,
/// so that each bin has its own groups and a table that fits in the cache.
fn by_hash(keys: &Keys, number: impl Fn(usize) -> u64 + Sync, exact: bool) -> (Vec<u32>, Vec<u32>) {
    const BITS: u32 = 7;
    let rows = keys.rows;
    let parts = parallel::parts(rows);
    let bin = |number: u64| (hash(number) >> (64 - BITS)) as usize;
    let (sorted, starts) = scatter(rows, 1 << BITS, parts, |row| {
        let number = number(row);
        (bin(number), (number, row as u32))
    });
    let mut ids = Buffer::new(rows);
    let cells = ids.cells();
    // Groups are numbered in order of first appearance, so the rows that come
    // first in their group are marked and counted.
    let mut marks = vec![0u32; rows];
    let mark = Cells::of(&mut marks);
    let mut local = Buffer::new(rows);
    let local = local.cells();
    let firsts: Vec<std::sync::OnceLock<Vec<u32>>> =
        (0..1 << BITS).map(|_| Default::default()).collect();
    parallel::queue(1 << BITS, parts, |b| {
        let mut groups = Groups::new(keys, exact);
        let range = starts[b]..starts[b + 1];
        for (at, (number, row)) in range.clone().zip(&sorted[range]) {
            // SAFETY: bins do not share places or rows.
            unsafe { local.set(at, groups.id(*row, *number)) };
        }
        groups.first.iter().for_each(|row| unsafe { mark.set(*row as usize, 1) });
        firsts[b].set(groups.first).unwrap();
    });
    let mut first = Vec::new();
    for (row, m) in marks.iter_mut().enumerate() {
        if *m == 1 {
            *m = first.len() as u32;
            first.push(row as u32);
        }
    }
    parallel::queue(1 << BITS, parts, |b| {
        let new: Vec<u32> =
            firsts[b].get().unwrap().iter().map(|row| marks[*row as usize]).collect();
        let range = starts[b]..starts[b + 1];
        for (at, (_, row)) in range.clone().zip(&sorted[range]) {
            // SAFETY: as above.
            unsafe { cells.set(*row as usize, new[local.get(at) as usize]) };
        }
    });
    // SAFETY: every row is in one bin.
    (unsafe { ids.done() }, first)
}

/// Moves items into bins, keeping their order, and returns where each bin starts.
pub fn scatter<T: Copy + Send + Sync>(
    rows: usize,
    bins: usize,
    parts: usize,
    item: impl Fn(usize) -> (usize, T) + Sync,
) -> (Vec<T>, Vec<usize>) {
    let counts = parallel::map(rows, parts, |range| {
        let mut counts = vec![0; bins];
        range.for_each(|row| counts[item(row).0] += 1);
        counts
    });
    let mut at = 0;
    let mut starts = Vec::with_capacity(bins + 1);
    let mut places = vec![Vec::with_capacity(bins); parts];
    for b in 0..bins {
        starts.push(at);
        for (place, count) in places.iter_mut().zip(&counts) {
            place.push(at);
            at += count[b];
        }
    }
    starts.push(at);
    let mut out = Buffer::new(rows);
    let cells = out.cells();
    let work = (0..parts).zip(places).collect();
    parallel::each(work, |(i, mut place): (usize, Vec<usize>)| {
        for row in rows * i / parts..rows * (i + 1) / parts {
            let (b, value) = item(row);
            // SAFETY: the counts give every row a place of its own.
            unsafe { cells.set(place[b], value) };
            place[b] += 1;
        }
    });
    // SAFETY: there are as many places as rows.
    (unsafe { out.done() }, starts)
}

/// Finds rows by a key that is a place in a list.
pub struct Direct {
    rows: Vec<u32>,
    low: u64,
}

impl Direct {
    /// For a few keys from a small range that occur only once.
    pub fn new(keys: &Keys, exact: bool) -> Option<Direct> {
        const FEW: usize = 1 << 18;
        if !exact || keys.rows > FEW || keys.rows == 0 {
            return None;
        }
        let made: Option<Vec<u64>> = keys.narrow().map(
            |n| each_size!(&n.codes, codes => codes.iter().map(|c| n.one(*c) as u64).collect()),
        );
        let numbers = made.as_deref().unwrap_or(&keys.numbers);
        let (low, span) = narrow(numbers, keys.rows as u64 * 4 + 1024)?;
        let mut rows = vec![NONE; span as usize + 1];
        for (number, row) in numbers.iter().zip(0..) {
            let place = &mut rows[number.wrapping_sub(low) as usize];
            if *place != NONE {
                return None;
            }
            *place = row;
        }
        Some(Direct { rows, low })
    }

    /// The rows with the keys of some rows of another table, which begin with `start`, or `NONE`.
    /// Returns how many have none.
    pub fn find(&self, keys: &Keys, start: usize, out: &mut [u32]) -> usize {
        let mut none = 0;
        let mut one = |out: &mut u32, number: u64| {
            let place = number.wrapping_sub(self.low) as usize;
            *out = self.rows.get(place).copied().unwrap_or(NONE);
            none += (*out == NONE) as usize;
        };
        match keys.narrow() {
            Some(n) => each_size!(&n.codes, codes => {
                out.iter_mut().zip(&codes[start..]).for_each(|(o, c)| one(o, n.one(*c) as u64));
            }),
            None => out.iter_mut().zip(&keys.numbers[start..]).for_each(|(o, n)| one(o, *n)),
        }
        none
    }
}

/// For every row of `left` the first row of `right` with the same key, or
/// `NONE`. If a key occurs more than once in `right`, also for every row of
/// `right` the next one with the same key.
pub fn matches(left: &Keys, right: &Keys, exact: bool) -> (Vec<u32>, Option<Vec<u32>>) {
    match left.narrow() {
        Some(n) => each_size!(&n.codes, codes => {
            matches_of(left, |row| n.one(codes[row]) as u64, right, exact)
        }),
        None => matches_of(left, |row| left.numbers[row], right, exact),
    }
}

fn matches_of(
    left: &Keys,
    of_left: impl Fn(usize) -> u64 + Sync,
    right: &Keys,
    exact: bool,
) -> (Vec<u32>, Option<Vec<u32>>) {
    /// So many keys have a table that fits in the cache of a core.
    const IN_CACHE: usize = 1 << 14;
    let rows = right.rows;
    let made = right.narrow().map(
        |n| each_size!(&n.codes, codes => parallel::fill(rows, |row| n.one(codes[row]) as u64)),
    );
    let numbers = made.as_deref().unwrap_or(&right.numbers);
    let parts = parallel::parts(rows);
    let mut next = vec![NONE; rows];
    let link = Cells::of(&mut next);
    let direct = if exact { narrow(numbers, rows as u64 * 4 + 1024) } else { None };
    let (first, repeats) = if let Some((low, span)) = direct {
        // Keys are places, counted from the lowest.
        let mut heads = vec![NONE; span as usize + 1];
        let cells = Cells::of(&mut heads);
        // Every core fills a range of places from all rows. Going backwards
        // leaves the rows of a key in order.
        let repeats = parallel::map(span as usize + 1, parts, |range| {
            // SAFETY: the ranges do not overlap, and a row has one place.
            let mine = unsafe { cells.slice(range.clone()) };
            let mut repeats = false;
            for row in (0..rows).rev() {
                let place = numbers[row].wrapping_sub(low) as usize;
                if let Some(head) = mine.get_mut(place.wrapping_sub(range.start)) {
                    if *head != NONE {
                        unsafe { link.set(row, *head) };
                        repeats = true;
                    }
                    *head = row as u32;
                }
            }
            repeats
        });
        let first = parallel::fill(left.rows, |row| {
            let place = of_left(row).wrapping_sub(low) as usize;
            heads.get(place).copied().unwrap_or(NONE)
        });
        (first, repeats.contains(&true))
    } else if rows <= IN_CACHE * 8 {
        let all: Vec<(u64, u32)> = numbers.iter().copied().zip(0..).collect();
        // SAFETY: nothing else uses `next`.
        let (heads, repeats) = unsafe { Heads::new(&all, right, exact, &link) };
        let first = parallel::fill(left.rows, |row| {
            heads.first(&all, right, exact, left, (of_left(row), row as u32))
        });
        (first, repeats)
    } else {
        // Both sides are first sorted into bins by the hash of their key.
        let bins = (rows / IN_CACHE).next_power_of_two().min(512);
        let bin = |row: usize, number: u64| {
            ((hash(number) >> 32) as usize & (bins - 1), (number, row as u32))
        };
        let of_rows = parallel::parts(left.rows);
        let (l, l_starts) = scatter(left.rows, bins, of_rows, |row| bin(row, of_left(row)));
        let (r, r_starts) = scatter(rows, bins, parts, |row| bin(row, numbers[row]));
        let mut first = Buffer::new(left.rows);
        let cells = first.cells();
        let repeats = AtomicBool::new(false);
        parallel::queue(bins, parts, |bin| {
            let mine = &r[r_starts[bin]..r_starts[bin + 1]];
            // SAFETY: a row is in one bin.
            let (heads, some) = unsafe { Heads::new(mine, right, exact, &link) };
            if some {
                repeats.store(true, Relaxed);
            }
            for pair in &l[l_starts[bin]..l_starts[bin + 1]] {
                let at = heads.first(mine, right, exact, left, *pair);
                // SAFETY: as above.
                unsafe { cells.set(pair.1 as usize, at) };
            }
        });
        // SAFETY: every row is in a bin.
        (unsafe { first.done() }, repeats.into_inner())
    };
    (first, repeats.then_some(next))
}

/// For every row of `left` the row of `right` with the same keys, except that the last key is the
/// latest one that is not later than in `left`, or `NONE`. Of several, it is the last row.
pub fn latest(
    (left, left_rows): (&[Column], usize),
    (right, right_rows): (&[Column], usize),
    float: bool,
) -> Vec<u32> {
    // Floats as whole numbers in the same order. One without a value comes first, like `MISSING`.
    let time = |raw: i64| match f64::from_bits(raw as u64) {
        _ if !float => raw,
        v if v.is_nan() => MISSING,
        v => {
            let bits = (v + 0.0).to_bits() as i64;
            bits ^ ((bits >> 63) as u64 >> 1) as i64
        }
    };
    let ((when, left), (times, right)) = (left.split_last().unwrap(), right.split_last().unwrap());
    // The group of each row on both sides; on the left it can be `NONE`.
    let (of_left, of_right, groups) = if left.is_empty() {
        (None, None, 1)
    } else {
        let (ids, first) = group_ids(right, right_rows);
        let only: Vec<Column> =
            right.iter().map(|c| first.iter().map(|row| c.get(*row as usize)).collect()).collect();
        let (keys, exact) =
            number(&[(left.iter().collect(), left_rows), (only.iter().collect(), first.len())]);
        (Some(matches(&keys[0], &keys[1], exact).0), Some(ids), first.len())
    };
    let group = |ids: &Option<Vec<u32>>, row: usize| ids.as_ref().map_or(0, |ids| ids[row]);
    // The rows of each group lie together, in the order of time.
    let parts = parallel::parts(right_rows);
    let parts = if groups * parts > right_rows { 1 } else { parts };
    let (mut list, starts) = scatter(right_rows, groups, parts, |row| {
        (group(&of_right, row) as usize, (time(times[row]), row as u32))
    });
    if groups == 1 && !list.is_sorted_by_key(|m| m.0) {
        // One large group is sorted on all cores.
        let by: Vec<u64> = list.iter().map(|m| (m.0 as u64) ^ (1 << 63)).collect();
        let order = crate::sort::sort(&by, usize::MAX, |_, _| std::cmp::Ordering::Equal);
        list = parallel::fill(list.len(), |i| list[order[i] as usize]);
    }
    let cells = Cells::of(&mut list);
    parallel::map(groups, parallel::parts(right_rows).min(groups.max(1)), |range| {
        for g in range {
            // SAFETY: the groups do not overlap.
            let mine = unsafe { cells.slice(starts[g]..starts[g + 1]) };
            if !mine.is_sorted_by_key(|m| m.0) {
                mine.sort_unstable();
            }
        }
    });
    parallel::fill(left_rows, |row| {
        let g = group(&of_left, row);
        if g == NONE || right_rows == 0 {
            return NONE;
        }
        let mine = &list[starts[g as usize]..starts[g as usize + 1]];
        let now = time(when[row]);
        match mine.partition_point(|m| m.0 <= now).checked_sub(1) {
            Some(at) if mine[at].0 != MISSING => mine[at].1,
            _ => NONE,
        }
    })
}

/// The first row of each key, by hash. The slots hold places in a list of
/// numbers and rows.
struct Heads(Vec<u32>);

impl Heads {
    /// Also links rows with the same key, and returns whether there are any.
    ///
    /// # Safety
    /// No other thread may link these rows.
    unsafe fn new(
        list: &[(u64, u32)],
        keys: &Keys,
        exact: bool,
        link: &Cells<u32>,
    ) -> (Self, bool) {
        let mask = (list.len() * 2).next_power_of_two() - 1;
        let mut slots = vec![NONE; mask + 1];
        let mut repeats = false;
        // Going backwards leaves the rows of a key in order.
        for (at, (number, row)) in list.iter().enumerate().rev() {
            let mut i = hash(*number) as usize & mask;
            loop {
                if slots[i] == NONE {
                    break;
                }
                let (n, head) = list[slots[i] as usize];
                if n == *number && (exact || keys.same(head, keys, *row)) {
                    unsafe { link.set(*row as usize, head) };
                    repeats = true;
                    break;
                }
                i = (i + 1) & mask;
            }
            slots[i] = at as u32;
        }
        (Heads(slots), repeats)
    }

    #[inline(always)]
    fn first(
        &self,
        list: &[(u64, u32)],
        keys: &Keys,
        exact: bool,
        other: &Keys,
        (number, row): (u64, u32),
    ) -> u32 {
        let mask = self.0.len() - 1;
        let mut i = hash(number) as usize & mask;
        loop {
            let at = self.0[i];
            if at == NONE {
                return NONE;
            }
            let (n, head) = list[at as usize];
            if n == number && (exact || keys.same(head, other, row)) {
                return head;
            }
            i = (i + 1) & mask;
        }
    }
}

/// The different pairs of a group, below `n`, and a value.
pub fn different(groups: &[u32], values: &[i64], n: usize) -> Vec<(u32, i64)> {
    let rows = values.len();
    let parts = parallel::parts(rows);
    let (low, high) = range(values.into()).unwrap_or((0, 0));
    let span = (high.wrapping_sub(low) as u64).saturating_add(1);
    // If there are not many possible pairs, each has a bit of its own.
    let places = span.saturating_mul(n as u64);
    if places <= (rows as u64 * 16).max(1 << 16) {
        let bits: Vec<AtomicU64> = (0..places.div_ceil(64)).map(|_| AtomicU64::new(0)).collect();
        parallel::map(rows, parts, |range| {
            for (g, v) in groups[range.clone()].iter().zip(&values[range]) {
                let place = *g as u64 * span + v.wrapping_sub(low) as u64;
                let (word, bit) = (&bits[place as usize / 64], 1 << (place % 64));
                // Most were seen before, and looking is much cheaper than writing.
                if word.load(Relaxed) & bit == 0 {
                    word.fetch_or(bit, Relaxed);
                }
            }
        });
        let found = parallel::map(bits.len(), parallel::parts(places as usize / 8), |range| {
            let mut found = Vec::new();
            for i in range {
                let mut word = bits[i].load(Relaxed);
                while word != 0 {
                    let place = i as u64 * 64 + word.trailing_zeros() as u64;
                    found.push(((place / span) as u32, low.wrapping_add((place % span) as i64)));
                    word &= word - 1;
                }
            }
            found
        });
        return found.concat();
    }
    let hash = |g: u32, v: i64| hash(v as u64 ^ (g as u64).wrapping_mul(0xa076_1d64_78bd_642f));
    // Every core first looks for repeated pairs by itself, in a table that fits in its cache. What
    // is left goes into bins, and then equal pairs are in the same one.
    const BITS: u32 = 7;
    const RECENT: usize = 1 << 13;
    let left = parallel::map(rows, parts, |range| {
        let mut recent = vec![(NONE, 0i64); RECENT];
        let mut bins: Vec<Vec<(u32, i64)>> = vec![Vec::new(); 1 << BITS];
        for (g, v) in groups[range.clone()].iter().zip(&values[range]) {
            let h = hash(*g, *v);
            let slot = &mut recent[h as usize % RECENT];
            if *slot != (*g, *v) {
                *slot = (*g, *v);
                bins[(h >> (64 - BITS)) as usize].push((*g, *v));
            }
        }
        bins
    });
    let found: Vec<std::sync::OnceLock<Vec<(u32, i64)>>> =
        (0..1 << BITS).map(|_| Default::default()).collect();
    parallel::queue(1 << BITS, parts, |b| {
        let mut slots = vec![NONE; 1 << 10];
        let mut pairs: Vec<(u32, i64)> = Vec::new();
        for pair in left.iter().flat_map(|bins| &bins[b]) {
            let mut i = hash(pair.0, pair.1) as usize & (slots.len() - 1);
            while slots[i] != NONE && pairs[slots[i] as usize] != *pair {
                i = (i + 1) & (slots.len() - 1);
            }
            if slots[i] != NONE {
                continue;
            }
            slots[i] = pairs.len() as u32;
            pairs.push(*pair);
            if pairs.len() * 2 > slots.len() {
                slots = vec![NONE; slots.len() * 4];
                for (at, pair) in pairs.iter().enumerate() {
                    let mut i = hash(pair.0, pair.1) as usize & (slots.len() - 1);
                    while slots[i] != NONE {
                        i = (i + 1) & (slots.len() - 1);
                    }
                    slots[i] = at as u32;
                }
            }
        }
        found[b].set(pairs).unwrap();
    });
    found.into_iter().flat_map(|f| f.into_inner().unwrap()).collect()
}
