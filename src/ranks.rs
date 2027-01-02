//! Values at some places of the sorted order, without sorting.
use crate::parallel;

/// From so many values on, a sample shows first where to look.
const MANY: usize = 1 << 16;
const SAMPLE: usize = 1 << 13;
/// The place in the sample is off by at most about 45 in two thirds of all cases.
const MARGIN: usize = 200;

/// The values at the places `place` and `place + 1` for each of `places`, which go up. The last
/// value stands for one after it. None of the values is NaN, and they get another order.
pub fn pairs(values: &mut [f64], places: &[usize]) -> Vec<(f64, f64)> {
    if values.len() < MANY {
        return slowly(values, places);
    }
    let all = &*values;
    let mut sample: Vec<f64> = (0..SAMPLE)
        .map(|i| all[i * all.len() / SAMPLE + i * 7 % 16 % (all.len() / SAMPLE)])
        .collect();
    sample.sort_unstable_by(f64::total_cmp);
    let around = |place: &usize| {
        let at = (*place as u128 * SAMPLE as u128 / all.len() as u128) as usize;
        let low = at.checked_sub(MARGIN).map_or(f64::NEG_INFINITY, |i| sample[i]);
        (low, sample.get(at + MARGIN).copied().unwrap_or(f64::INFINITY))
    };
    let ranges: Vec<(f64, f64)> = places.iter().map(around).collect();
    // How many values are below each range, and those inside.
    let parts = parallel::pieces(all.len(), |rows| {
        let look = |(low, high): &(f64, f64)| {
            let below = all[rows.clone()].iter().filter(|v| **v < *low).count();
            let inside = all[rows.clone()].iter().filter(|v| **v >= *low && **v <= *high);
            (below, inside.copied().collect::<Vec<f64>>())
        };
        ranges.iter().map(look).collect::<Vec<_>>()
    });
    let mut found = Vec::new();
    for (i, place) in places.iter().enumerate() {
        let below: usize = parts.iter().map(|p| p[i].0).sum();
        let mut inside = parts.iter().map(|p| &p[i].1[..]).collect::<Vec<_>>().concat();
        let next = (place + 1).min(all.len() - 1);
        if *place < below || next >= below + inside.len() {
            return slowly(values, places);
        }
        found.extend(slowly(&mut inside, &[place - below]));
    }
    found
}

fn slowly(values: &mut [f64], places: &[usize]) -> Vec<(f64, f64)> {
    let mut sorted = 0;
    let mut one = |place: &usize| {
        // What is before the last place is smaller and not needed again.
        let (_, low, above) =
            values[sorted..].select_nth_unstable_by(place - sorted, f64::total_cmp);
        sorted = *place;
        (*low, above.iter().copied().min_by(f64::total_cmp).unwrap_or(*low))
    };
    places.iter().map(&mut one).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sample_changes_nothing() {
        let mut n = 3u64;
        let mut random = || {
            n = n.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(1);
            n >> 20
        };
        for round in 0..40 {
            let len = MANY + (random() % 100_000) as usize;
            let kind = round % 8;
            let values: Vec<f64> = (0..len)
                .map(|i| match kind {
                    0 => i as f64,
                    1 => -(i as f64),
                    2 => (random() % 3) as f64,
                    3 => 7.0,
                    // All of the sample is the same, and some others are not.
                    4 => {
                        if i % 8 == 7 {
                            random() as f64
                        } else {
                            1.0
                        }
                    }
                    5 => {
                        [0.0, -0.0, 1.0, f64::INFINITY, f64::NEG_INFINITY][(random() % 5) as usize]
                    }
                    6 => (random() % 1_000_000) as f64 / 7.0,
                    _ => 1.0 / (random() % 100_000) as f64,
                })
                .collect();
            let mut places: Vec<usize> = (0..3).map(|_| random() as usize % len).collect();
            places.extend([0, len - 1]);
            places.sort_unstable();
            let mut sorted = values.clone();
            sorted.sort_unstable_by(f64::total_cmp);
            let bits = |v: &(f64, f64)| (v.0.to_bits(), v.1.to_bits());
            let found = pairs(&mut values.clone(), &places);
            let want: Vec<_> =
                places.iter().map(|p| (sorted[*p], sorted[(p + 1).min(len - 1)])).collect();
            assert_eq!(
                found.iter().map(bits).collect::<Vec<_>>(),
                want.iter().map(bits).collect::<Vec<_>>(),
                "{kind}"
            );
        }
    }
}
