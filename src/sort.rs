//! Sorting on all cores.
use crate::column::{Code, Values, each_size};
use crate::engine::pick;
use crate::keys::scatter;
use crate::parallel::{self, Buffer};
use crate::table::Table;
use crate::text;
use crate::types::*;
use std::cmp::Ordering;

/// The rows of a table in the wanted order, or only the first `limit` of them.
pub fn order(table: &Table, by: &[(usize, bool)], limit: usize) -> Vec<u32> {
    let pick_some = |rows: Vec<u32>| {
        let few = Table {
            schema: table.schema.clone(),
            columns: pick(&table.columns, &rows),
            rows: rows.len(),
            large: None,
        };
        order_all(&few, by, limit).into_iter().map(|i| rows[i as usize]).collect()
    };
    let is_text = table.schema[by[0].0].ty.base == Base::Str;
    if limit > 0
        && limit < table.rows / 64
        && !is_text
        && let Some(n) = table.columns[by[0].0].narrow()
    {
        // The codes have the order of the values.
        let rows = each_size!(&n.codes, codes => first_by_code(codes, limit, by[0].1));
        if rows.len() < table.rows / 4 {
            return pick_some(rows);
        }
    }
    if by.len() > 1 && limit > 0 && limit < table.rows / 64 {
        // Only rows that are among the first by the first column can be
        // among the first by all.
        let (c, down) = by[0];
        let first = key(table.columns[c].values(), table.schema[c].ty.base, down).0;
        let last = first[*sort(&first, limit, |_, _| Ordering::Equal).last().unwrap() as usize];
        let parts = parallel::parts(table.rows);
        let rows = parallel::map(table.rows, parts, |range| {
            range.filter(|row| first[*row] <= last).map(|row| row as u32).collect::<Vec<u32>>()
        })
        .concat();
        if rows.len() < table.rows / 4 {
            return pick_some(rows);
        }
    }
    order_all(table, by, limit)
}

/// All rows that can be among the first `limit`, whatever decides between equal codes.
fn first_by_code<C: Code + Ord>(codes: &[C], limit: usize, down: bool) -> Vec<u32> {
    /// So many codes are compared at once, and most of the time none of them is of use.
    const AT_ONCE: usize = 64;
    // A missing value has the highest code, and comes last both ways.
    let key = move |code: C| if down { code.turned() } else { code };
    let parts = parallel::parts(codes.len());
    let mut best = parallel::map(codes.len(), parts, |range| {
        let mut best: Vec<C> = Vec::with_capacity(limit * 2 + AT_ONCE);
        let mut last = C::MISSING;
        for codes in codes[range].chunks(AT_ONCE) {
            if !any(codes, |c| key(c) < last) {
                continue;
            }
            best.extend(codes.iter().map(|c| key(*c)).filter(|k| *k < last));
            if best.len() >= limit * 2 {
                last = *best.select_nth_unstable(limit - 1).1;
                best.truncate(limit);
            }
        }
        best
    })
    .concat();
    let last = match best.len() {
        n if n < limit => C::MISSING,
        _ => *best.select_nth_unstable(limit - 1).1,
    };
    parallel::map(codes.len(), parts, |range| {
        let mut rows = Vec::new();
        for (i, some) in codes[range.clone()].chunks(AT_ONCE).enumerate() {
            if any(some, |c| key(c) <= last) {
                let first = range.start + i * AT_ONCE;
                let fits = some.iter().zip(first..).filter(|(c, _)| key(**c) <= last);
                rows.extend(fits.map(|(_, row)| row as u32));
            }
        }
        rows
    })
    .concat()
}

#[inline(always)]
fn any<C: Copy>(codes: &[C], is: impl Fn(C) -> bool) -> bool {
    parallel::wide(
        #[inline(always)]
        || codes.iter().fold(false, |any, c| any | is(*c)),
    )
}

fn order_all(table: &Table, by: &[(usize, bool)], limit: usize) -> Vec<u32> {
    let mut keys: Vec<(Vec<u64>, u32)> = by
        .iter()
        .map(|(c, down)| key(table.columns[*c].values(), table.schema[*c].ty.base, *down))
        .collect();
    // As many columns as fit are compared as one number.
    let mut fit = 1;
    let mut used = keys[0].1;
    while let Some((_, bits)) = keys.get(fit)
        && used + bits <= 64
    {
        used += bits;
        fit += 1;
    }
    let rest = keys.split_off(fit);
    let first = if fit == 1 {
        keys.pop().unwrap().0
    } else {
        parallel::fill(table.rows, |row| {
            keys.iter().fold(0u64, |n, (key, bits)| n.unbounded_shl(*bits) | key[row])
        })
    };
    drop(keys);
    sort(&first, limit, |a, b| {
        let mut pairs = rest.iter().map(|(key, _)| key[a as usize].cmp(&key[b as usize]));
        pairs.find(|o| o.is_ne()).unwrap_or(Ordering::Equal)
    })
}

/// Numbers from 0 whose order is the wanted one, and how many bits they need.
/// Missing values always come last.
pub fn key(column: Values, base: Base, down: bool) -> (Vec<u64>, u32) {
    let ranks = if base == Base::Str { ranks(&column.all()) } else { Vec::new() };
    let plain = |raw: i64| match base {
        Base::Str => ranks[raw as usize] as i64,
        // Flipping these bits orders floats like ints.
        Base::Float => raw ^ (((raw >> 63) as u64) >> 1) as i64,
        _ => raw,
    };
    let ends = parallel::pieces(column.len(), |range| {
        let mut ends = (i64::MAX, i64::MIN);
        column.each(range, |_, values| {
            let there = values.iter().filter(|raw| !base.is_missing(**raw));
            ends = there.fold(ends, |(low, high), raw| {
                let v = plain(*raw);
                (low.min(v), high.max(v))
            });
        });
        ends
    });
    let (low, high) =
        ends.into_iter().reduce(|a, b| (a.0.min(b.0), a.1.max(b.1))).unwrap_or((0, 0));
    if low > high {
        return (vec![0; column.len()], 0);
    }
    // One value is not used by any type, so there is room for `missing`.
    let missing = high.wrapping_sub(low) as u64 + 1;
    let key = |raw: i64| {
        if base.is_missing(raw) {
            missing
        } else if down {
            high.wrapping_sub(plain(raw)) as u64
        } else {
            plain(raw).wrapping_sub(low) as u64
        }
    };
    let mut keys = Buffer::new(column.len());
    let cells = keys.cells();
    parallel::pieces(column.len(), |range| {
        column.each(range, |start, values| {
            // SAFETY: the pieces do not overlap.
            (start..).zip(values).for_each(|(row, raw)| unsafe { cells.set(row, key(*raw)) });
        });
    });
    // SAFETY: the pieces cover all rows.
    let keys = unsafe { keys.done() };
    (keys, 64 - missing.leading_zeros())
}

/// The place of each text of a column in the alphabet, by its number.
fn ranks(column: &[i64]) -> Vec<u32> {
    let mut ranks = vec![0; text::count()];
    column.iter().filter(|id| **id != MISSING).for_each(|id| ranks[*id as usize] = 1);
    let ids: Vec<i64> = (0..ranks.len()).filter(|id| ranks[*id] == 1).map(|id| id as i64).collect();
    let starts = parallel::fill(ids.len(), |i| {
        let bytes = text::get(ids[i]).as_bytes();
        let mut start = [0; 8];
        let n = bytes.len().min(8);
        start[..n].copy_from_slice(&bytes[..n]);
        u64::from_be_bytes(start)
    });
    let sorted = sort(&starts, usize::MAX, |a, b| {
        text::get(ids[a as usize]).cmp(text::get(ids[b as usize]))
    });
    sorted.iter().zip(0..).for_each(|(i, rank)| ranks[ids[*i as usize] as usize] = rank);
    ranks
}

/// The order of rows by key, then by `tie`, then as they were.
pub fn sort(keys: &[u64], limit: usize, tie: impl Fn(u32, u32) -> Ordering + Sync) -> Vec<u32> {
    let rows = keys.len();
    let compare = |a: &(u64, u32), b: &(u64, u32)| {
        a.0.cmp(&b.0).then_with(|| tie(a.1, b.1)).then(a.1.cmp(&b.1))
    };
    let parts = parallel::parts(rows);
    if limit < rows / 16 {
        // The first rows of all are among the first rows of each part.
        let mut best = parallel::map(rows, parts, |range| {
            let mut best: Vec<(u64, u32)> = Vec::with_capacity(limit * 2 + 1024);
            let mut worst = u64::MAX;
            for row in range {
                if keys[row] > worst {
                    continue;
                }
                best.push((keys[row], row as u32));
                if best.len() == best.capacity() && limit > 0 {
                    best.select_nth_unstable_by(limit - 1, compare);
                    best.truncate(limit);
                    worst = best[limit - 1].0;
                } else if limit == 0 {
                    best.clear();
                }
            }
            best
        })
        .concat();
        best.sort_unstable_by(compare);
        best.truncate(limit);
        return best.into_iter().map(|b| b.1).collect();
    }
    const BINS: usize = 256;
    let pair = |row: usize| (keys[row], row as u32);
    let (mut pairs, starts) = if parts == 1 {
        ((0..rows).map(pair).collect(), vec![0, rows])
    } else {
        // Borders from a sample give bins of about the same size.
        const SAMPLE: usize = BINS * 32;
        let mut some: Vec<u64> = (0..SAMPLE).map(|i| keys[rows / SAMPLE * i]).collect();
        some.sort_unstable();
        let mut borders: Vec<u64> = some.into_iter().step_by(32).skip(1).collect();
        borders.dedup();
        scatter(rows, borders.len() + 1, parts, |row| {
            (borders.partition_point(|b| *b <= keys[row]), pair(row))
        })
    };
    let mut order = Buffer::new(rows);
    let (cells, pairs) = (order.cells(), parallel::Cells::of(&mut pairs));
    parallel::queue(starts.len() - 1, parts, |bin| {
        let range = starts[bin]..starts[bin + 1];
        // SAFETY: bins do not overlap, and cover all rows.
        let bin = unsafe { pairs.slice(range.clone()) };
        bin.sort_unstable_by(compare);
        range.zip(bin).for_each(|(at, pair)| unsafe { cells.set(at, pair.1) });
    });
    let mut order = unsafe { order.done() };
    order.truncate(limit);
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_rows_are_among_those_found() {
        // Few different codes, so many are equal, and some are missing.
        let codes: Vec<u8> = (0..70_000u32)
            .map(|i| match i.wrapping_mul(2_654_435_761) >> 20 {
                n if n % 50 == 0 => u8::MAX,
                n => (n % 200) as u8,
            })
            .collect();
        for down in [false, true] {
            let key = |row: u32| match codes[row as usize] {
                u8::MAX => (true, 0),
                code => (false, if down { -(code as i32) } else { code as i32 }),
            };
            let mut all: Vec<u32> = (0..codes.len() as u32).collect();
            all.sort_by_key(|row| key(*row));
            for limit in [1, 2, 100, 1000] {
                let last = key(all[limit - 1]);
                let fits = (0..codes.len() as u32).filter(|row| key(*row) <= last);
                assert!(first_by_code(&codes, limit, down).into_iter().eq(fits));
            }
        }
    }
}
