//! Grouping into few groups, which is the most common kind. Each core takes a thousand rows at a
//! time and does everything with them while they are in its cache: it finds their groups, counts
//! them, and gives their values to the aggregates.
use crate::aggregates::Running;
use crate::column::{Code, Codes, PIECE, each_size, top};
use crate::ir::AggCall;
use crate::keys::NONE;
use crate::parallel;
use crate::table::Column;
use std::ops::Range;

/// Every piece of the rows has its own numbers for the groups, and putting them together must be
/// little work.
const MOST: usize = 1 << 12;

/// What one piece of the rows gave.
pub struct Part {
    /// The first row of each group.
    pub first: Vec<u32>,
    pub counts: Vec<i64>,
    /// As in `aggs`; `None` counts rows.
    pub states: Vec<Option<Box<dyn Running>>>,
}

/// Groups rows by columns whose values have few codes, or gives `None` if they have too many. The
/// parts are in the order of their rows.
pub fn group(
    keys: &[Column],
    aggs: &[AggCall],
    columns: &[Column],
    rows: usize,
) -> Option<Vec<Part>> {
    if keys.is_empty() || rows == 0 {
        return None;
    }
    // Each combination of codes has a place.
    let mut size = 1usize;
    let mut codes = Vec::with_capacity(keys.len());
    for key in keys {
        let narrow = key.narrow().filter(|n| !matches!(n.codes, Codes::Four(_)))?;
        // The last one is for missing values.
        let own = each_size!(&narrow.codes, codes => top(codes)) + 2;
        codes.push((&narrow.codes, own, size));
        size = size.checked_mul(own).filter(|s| *s <= MOST.min(rows / 4))?;
    }
    if aggs.iter().any(|a| a.input.is_some() && !(a.start)(a.share).for_few()) {
        return None;
    }
    let work = |range: Range<usize>| {
        let mut part = Part {
            first: Vec::new(),
            counts: Vec::new(),
            states: aggs.iter().map(|a| a.input.map(|_| (a.start)(a.share))).collect(),
        };
        let mut seen = vec![NONE; size];
        let mut room = [0u32; PIECE];
        for start in range.clone().step_by(PIECE) {
            let rows = start..range.end.min(start + PIECE);
            let ids = &mut room[..rows.len()];
            ids.fill(0);
            for (codes, own, times) in &codes {
                each_size!(codes, codes => add_places(&codes[rows.clone()], *own, *times, ids));
            }
            for (i, id) in ids.iter_mut().enumerate() {
                let number = &mut seen[*id as usize];
                if *number == NONE {
                    *number = part.first.len() as u32;
                    part.first.push((start + i) as u32);
                    part.counts.push(0);
                }
                *id = *number;
            }
            ids.iter().for_each(|g| part.counts[*g as usize] += 1);
            for (state, agg) in part.states.iter_mut().zip(aggs) {
                if let (Some(state), Some(c)) = (state, agg.input) {
                    state.add_few(columns[c].values(), start, ids, part.first.len());
                }
            }
        }
        part
    };
    Some(parallel::pieces(rows, work))
}

fn add_places<C: Code>(codes: &[C], own: usize, times: usize, out: &mut [u32]) {
    for (out, code) in out.iter_mut().zip(codes) {
        *out += (code.wide() as u32).min(own as u32 - 1) * times as u32;
    }
}
