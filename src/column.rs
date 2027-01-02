//! The values of a column. Most columns hold small numbers, so most are kept in 1, 2 or 4 bytes
//! for each value instead of 8: that is less to read from memory, and more fits into it.
use crate::parallel::{self, Buffer, Cells};
use crate::sieve::{self, Chosen};
use crate::types::{Base, MISSING};
use std::ops::{Deref, Range};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};

/// So many values are made wide at once. They fit in the fastest cache.
pub const PIECE: usize = 1024;

#[derive(Clone, Debug, Default)]
pub struct Column(Arc<Kept>);

#[derive(Debug)]
enum Kept {
    Wide(Vec<i64>),
    Narrow(Narrow),
}

impl Default for Kept {
    fn default() -> Self {
        Kept::Wide(Vec::new())
    }
}

#[derive(Debug)]
pub struct Narrow {
    pub codes: Codes,
    pub how: How,
    /// The values, if something had to have all of them at once.
    wide: OnceLock<Vec<i64>>,
}

/// The highest code of each size stands for a missing value.
#[derive(Debug)]
pub enum Codes {
    One(Vec<u8>),
    Two(Vec<u16>),
    Four(Vec<u32>),
}

/// How a code becomes a value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct How {
    form: Form,
    low: i64,
    missing: i64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Form {
    /// `low + code * unit`
    Whole { unit: i64 },
    /// A float: `(low + code) / per`, where `low + code` fits in 32 bits.
    Part { per: f64 },
}

impl Form {
    fn finer(self, other: Form) -> Form {
        match (self, other) {
            (Form::Whole { unit: a }, Form::Whole { unit: b }) => Form::Whole { unit: a.min(b) },
            (Form::Part { per: a }, Form::Part { per: b }) => Form::Part { per: a.max(b) },
            _ => self,
        }
    }

    /// How many steps of a finer form one step is. Each unit divides the next one.
    fn times(self, finer: Form) -> i64 {
        match (self, finer) {
            (Form::Whole { unit: a }, Form::Whole { unit: b }) => a / b,
            (Form::Part { per: a }, Form::Part { per: b }) => (b / a) as i64,
            _ => 1,
        }
    }
}

pub trait Code: Copy + Send + Sync + PartialEq + 'static {
    const MISSING: Self;
    fn wide(self) -> i64;
    /// Without a check.
    fn from(wide: i64) -> Self;
    /// Codes for values in the opposite order. `MISSING` stays.
    fn turned(self) -> Self;
}

macro_rules! code {
    ($($t:ty),*) => {$(
        impl Code for $t {
            const MISSING: Self = <$t>::MAX;
            #[inline(always)]
            fn wide(self) -> i64 {
                self as i64
            }
            #[inline(always)]
            fn from(wide: i64) -> Self {
                wide as $t
            }
            #[inline(always)]
            fn turned(self) -> Self {
                (<$t>::MAX - 1).wrapping_sub(self)
            }
        }
    )*};
}
code!(u8, u16, u32);

/// Runs the same code for each size of code.
macro_rules! each_size {
    ($codes:expr, $name:ident => $body:expr) => {
        match $codes {
            $crate::column::Codes::One($name) => $body,
            $crate::column::Codes::Two($name) => $body,
            $crate::column::Codes::Four($name) => $body,
        }
    };
}
pub(crate) use each_size;

/// Adding this to a float that is not too large leaves the nearest whole number in its low bits.
const ROUND: f64 = (3u64 << 51) as f64;

impl How {
    /// No value is lower.
    pub fn low(self) -> i64 {
        self.low
    }

    /// For `kept`.
    pub fn numbers(self) -> [i64; 4] {
        let (kind, step) = match self.form {
            Form::Whole { unit } => (0, unit),
            Form::Part { per } => (1, per as i64),
        };
        [kind, step, self.low, self.missing]
    }

    pub fn from_numbers([kind, step, low, missing]: [i64; 4]) -> How {
        let form = match kind {
            0 => Form::Whole { unit: step },
            _ => Form::Part { per: step as f64 },
        };
        How { form, low, missing }
    }

    /// The code of a value. Only right if the value has one.
    #[inline(always)]
    fn code(self, value: i64) -> i64 {
        match self.form {
            Form::Whole { unit: 1 } => value.wrapping_sub(self.low),
            Form::Whole { unit } => {
                let part = value.wrapping_sub(self.low) as f64 / unit as f64;
                (part + ROUND).to_bits() as u32 as i64
            }
            Form::Part { per } => {
                let whole = (f64::from_bits(value as u64) * per + ROUND).to_bits() as i32;
                (whole as i64).wrapping_sub(self.low)
            }
        }
    }

    #[inline(always)]
    fn value(self, code: i64) -> i64 {
        match self.form {
            Form::Whole { unit: 1 } => self.low.wrapping_add(code),
            Form::Whole { unit } => self.low.wrapping_add(code.wrapping_mul(unit)),
            Form::Part { per } => {
                (((self.low as i32).wrapping_add(code as i32)) as f64 / per).to_bits() as i64
            }
        }
    }

    /// The value of a code, or for one that is too high to have one, the highest there is.
    pub fn value_or_end(self, code: i64) -> i64 {
        match self.form {
            Form::Whole { unit } => self.low.saturating_add(code.saturating_mul(unit)),
            Form::Part { per } => ((self.low + code) as f64 / per).to_bits() as i64,
        }
    }

    fn widen<C: Code>(self, codes: &[C], out: &mut [i64]) {
        // The loops are written for each form, because then they use the wide registers.
        match self.form {
            Form::Whole { unit: 1 } => {
                widen(codes, out, self.missing, move |code| self.low.wrapping_add(code))
            }
            Form::Whole { unit } => widen(codes, out, self.missing, move |code| {
                self.low.wrapping_add(code.wrapping_mul(unit))
            }),
            Form::Part { per } => {
                let low = self.low as i32;
                let whole = move |code: i64| low.wrapping_add(code as i32) as f64;
                if parallel::is_wide() {
                    // Dividing takes long. This gives the same result for every 32-bit number and
                    // each `per` that is used, which was tried with all of them.
                    let once = 1.0 / per;
                    widen(codes, out, self.missing, move |code| {
                        let near = whole(code) * once;
                        let v = (-near).mul_add(per, whole(code)).mul_add(once, near);
                        v.to_bits() as i64
                    })
                } else {
                    widen(codes, out, self.missing, move |code| {
                        (whole(code) / per).to_bits() as i64
                    })
                }
            }
        }
    }

    /// Writes the codes of values that all have one.
    pub fn narrow<C: Code>(self, values: &[i64], out: &mut [C]) {
        macro_rules! run {
            ($form:expr) => {{
                let how = How { form: $form, ..self };
                parallel::wide(
                    #[inline(always)]
                    move || {
                        for (o, v) in out.iter_mut().zip(values) {
                            let code = C::from(how.code(*v));
                            *o = if *v == how.missing { C::MISSING } else { code };
                        }
                    },
                )
            }};
        }
        match self.form {
            Form::Whole { unit: 1 } => run!(Form::Whole { unit: 1 }),
            Form::Whole { unit } => run!(Form::Whole { unit }),
            Form::Part { per } => run!(Form::Part { per }),
        }
    }

    /// Whether every value comes back as it was.
    fn fits<C: Code>(self, values: &[i64]) -> bool {
        let top = C::MISSING.wide();
        macro_rules! run {
            ($form:expr) => {{
                let how = How { form: $form, ..self };
                // In pieces, to stop soon where it does not work.
                values.chunks(PIECE).all(|values| {
                    values.iter().fold(true, |fine, v| {
                        let code = how.code(*v);
                        let same = (code as u64) < top as u64 && how.value(code) == *v;
                        fine & (same | (*v == how.missing))
                    })
                })
            }};
        }
        match self.form {
            Form::Whole { unit: 1 } => run!(Form::Whole { unit: 1 }),
            Form::Whole { unit } => run!(Form::Whole { unit }),
            Form::Part { per } => run!(Form::Part { per }),
        }
    }
}

#[inline(always)]
fn widen<C: Code>(codes: &[C], out: &mut [i64], missing: i64, value: impl Fn(i64) -> i64 + Copy) {
    parallel::wide(
        #[inline(always)]
        move || {
            for (o, c) in out.iter_mut().zip(codes) {
                let v = value(c.wide());
                *o = if *c == C::MISSING { missing } else { v };
            }
        },
    )
}

/// The lowest and the highest of the values that are there.
fn ends(values: &[i64], missing: i64, of: impl Fn(i64) -> i64 + Sync) -> Option<(i64, i64)> {
    let none = (i64::MAX, i64::MIN);
    let both = |a: (i64, i64), b: (i64, i64)| (a.0.min(b.0), a.1.max(b.1));
    let found = parallel::pieces(values.len(), |range| {
        values[range].iter().fold(none, |ends, v| {
            let there = *v != missing;
            let v = of(*v);
            both(ends, if there { (v, v) } else { none })
        })
    });
    let (low, high) = found.into_iter().fold(none, both);
    (low <= high).then_some((low, high))
}

fn find(values: &[i64], base: Base) -> Option<(How, u64)> {
    let missing = base.missing();
    if base == Base::Float {
        // Some of the values already say how many digits there are, or that it does not work.
        let step = (values.len() / PIECE).max(1);
        let some: Vec<i64> = values.iter().step_by(step).copied().collect();
        let per = [1.0, 10.0, 100.0, 1000.0, 10_000.0].into_iter().find(|per| {
            let low = i32::MIN as i64;
            How { form: Form::Part { per: *per }, low, missing }.fits::<u32>(&some)
        })?;
        let form = Form::Part { per };
        let whole = How { form, low: 0, missing };
        // This is only right if all values fit, which is checked afterwards.
        let (low, high) = ends(values, missing, |v| whole.code(v))?;
        return Some((How { low, ..whole }, (high - low) as u64));
    }
    let (low, high) = ends(values, missing, |v| v)?;
    let span = high.wrapping_sub(low) as u64;
    let mut unit = 1;
    if base == Base::Time {
        let whole = |unit: i64| {
            let places = parallel::pieces(values.len(), |range| {
                let mut values = values[range].iter();
                values.all(|v| *v == missing || v.wrapping_sub(low) % unit == 0)
            });
            places.into_iter().all(|fine| fine)
        };
        unit = [60_000_000, 1_000_000, 1000].into_iter().find(|u| whole(*u)).unwrap_or(1);
    }
    Some((How { form: Form::Whole { unit }, low, missing }, span / unit as u64))
}

impl Column {
    /// Whether these are the same values in memory.
    pub fn is(&self, other: &Column) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Keeps the values in as few bytes as they need.
    pub fn packed(values: Vec<i64>, base: Base) -> Column {
        fn pack<C: Code>(values: &[i64], how: How) -> Option<Vec<C>> {
            let fits = parallel::pieces(values.len(), |range| how.fits::<C>(&values[range]));
            if fits.contains(&false) {
                return None;
            }
            let mut codes = Buffer::new(values.len());
            let cells = codes.cells();
            parallel::pieces(values.len(), |range| {
                // SAFETY: the pieces do not overlap, and codes are plain numbers.
                how.narrow(&values[range.clone()], unsafe { cells.slice(range) });
            });
            // SAFETY: the pieces cover everything.
            Some(unsafe { codes.done() })
        }
        if values.iter().all(|v| *v == base.missing()) {
            let how = How { missing: base.missing(), ..Column::BOOL };
            return Column::coded(Codes::One(vec![u8::MAX; values.len()]), how);
        }
        let codes = find(&values, base).and_then(|(how, span)| {
            let codes = match span {
                0..0xff => Codes::One(pack(&values, how)?),
                0xff..0xffff => Codes::Two(pack(&values, how)?),
                0xffff..0xffff_ffff => Codes::Four(pack(&values, how)?),
                _ => return None,
            };
            Some((codes, how))
        });
        match codes {
            Some((codes, how)) => Column::coded(codes, how),
            None => values.into(),
        }
    }

    pub fn coded(codes: Codes, how: How) -> Column {
        Column(Arc::new(Kept::Narrow(Narrow { codes, how, wide: OnceLock::new() })))
    }

    /// A column of this type can always be kept in one byte for each value.
    pub const BOOL: How = How { form: Form::Whole { unit: 1 }, low: 0, missing: MISSING };

    pub fn len(&self) -> usize {
        match &*self.0 {
            Kept::Wide(values) => values.len(),
            Kept::Narrow(n) => n.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// How many bytes it takes.
    pub fn size(&self) -> usize {
        self.len() * self.narrow().map_or(8, |n| n.codes.width())
    }

    pub fn narrow(&self) -> Option<&Narrow> {
        match &*self.0 {
            Kept::Narrow(n) => Some(n),
            Kept::Wide(_) => None,
        }
    }

    pub fn values(&self) -> Values<'_> {
        match &*self.0 {
            Kept::Wide(values) => Values::Wide(values),
            Kept::Narrow(n) => match n.wide.get() {
                Some(values) => Values::Wide(values),
                None => Values::Narrow(n),
            },
        }
    }

    pub fn get(&self, row: usize) -> i64 {
        match &*self.0 {
            Kept::Wide(values) => values[row],
            Kept::Narrow(n) => each_size!(&n.codes, codes => n.one(codes[row])),
        }
    }

    /// The values of these rows, in this order. `NONE` gives a missing value.
    pub fn pick(&self, index: &[u32], missing: i64) -> Column {
        use crate::keys::NONE;
        match &*self.0 {
            Kept::Wide(values) => parallel::fill(index.len(), |i| match index[i] {
                NONE => missing,
                row => values[row as usize],
            })
            .into(),
            Kept::Narrow(n) => n.change(|codes| codes.pick(index)),
        }
    }

    /// Like `pick`, for several columns at once and without an index for all rows: `find` gives the
    /// rows for a piece of the result, which begins with its first argument. It can also say that
    /// this does not work out, and then there is no result.
    pub fn pick_all(
        columns: &[(&Column, i64)],
        rows: usize,
        find: impl Fn(usize, &mut [u32]) -> bool + Sync,
    ) -> Option<Vec<Column>> {
        enum To<'a> {
            Wide(Cells<i64>, &'a [i64], i64),
            One(Cells<u8>, &'a [u8]),
            Two(Cells<u16>, &'a [u16]),
            Four(Cells<u32>, &'a [u32]),
        }
        enum Room {
            Wide(Buffer<i64>),
            One(Buffer<u8>),
            Two(Buffer<u16>),
            Four(Buffer<u32>),
        }
        /// # Safety
        /// No other thread may write there.
        unsafe fn put<T: Copy>(to: &Cells<T>, from: &[T], none: T, start: usize, index: &[u32]) {
            let out = unsafe { to.slice(start..start + index.len()) };
            for (o, row) in out.iter_mut().zip(index) {
                *o = from.get(*row as usize).copied().unwrap_or(none);
            }
        }
        let room = |(column, _): &(&Column, i64)| match column.narrow().map(|n| &n.codes) {
            None => Room::Wide(Buffer::new(rows)),
            Some(Codes::One(_)) => Room::One(Buffer::new(rows)),
            Some(Codes::Two(_)) => Room::Two(Buffer::new(rows)),
            Some(Codes::Four(_)) => Room::Four(Buffer::new(rows)),
        };
        let mut rooms: Vec<Room> = columns.iter().map(room).collect();
        let places = rooms.iter_mut().zip(columns).map(|(room, (column, missing))| {
            match (room, column.narrow().map(|n| &n.codes)) {
                (Room::One(b), Some(Codes::One(c))) => To::One(b.cells(), c),
                (Room::Two(b), Some(Codes::Two(c))) => To::Two(b.cells(), c),
                (Room::Four(b), Some(Codes::Four(c))) => To::Four(b.cells(), c),
                (Room::Wide(b), _) => To::Wide(b.cells(), column, *missing),
                _ => unreachable!(),
            }
        });
        let places: Vec<To> = places.collect();
        let works = AtomicBool::new(true);
        parallel::pieces(rows, |range| {
            let mut index = [0; PIECE];
            for start in range.clone().step_by(PIECE) {
                let index = &mut index[..PIECE.min(range.end - start)];
                if !works.load(Relaxed) {
                    return;
                }
                if !find(start, index) {
                    return works.store(false, Relaxed);
                }
                for place in &places {
                    // SAFETY: the pieces do not overlap.
                    unsafe {
                        match place {
                            To::Wide(to, from, missing) => put(to, from, *missing, start, index),
                            To::One(to, from) => put(to, from, u8::MAX, start, index),
                            To::Two(to, from) => put(to, from, u16::MAX, start, index),
                            To::Four(to, from) => put(to, from, u32::MAX, start, index),
                        }
                    }
                }
            }
        });
        drop(places);
        if !works.into_inner() {
            return None;
        }
        // SAFETY: the pieces cover all rows.
        let done = rooms.into_iter().zip(columns).map(|(room, (column, _))| unsafe {
            let how = column.narrow().map(|n| n.how);
            match room {
                Room::Wide(b) => b.done().into(),
                Room::One(b) => Column::coded(Codes::One(b.done()), how.unwrap()),
                Room::Two(b) => Column::coded(Codes::Two(b.done()), how.unwrap()),
                Room::Four(b) => Column::coded(Codes::Four(b.done()), how.unwrap()),
            }
        });
        Some(done.collect())
    }

    pub fn into_vec(self) -> Vec<i64> {
        match Arc::try_unwrap(self.0) {
            Ok(Kept::Wide(values)) => values,
            Ok(Kept::Narrow(n)) => n.all(),
            Err(shared) => Column(shared).to_vec(),
        }
    }

    /// Columns under each other.
    pub fn join(mut parts: Vec<Column>, base: Base) -> Column {
        if parts.len() == 1 {
            return parts.remove(0);
        }
        if let Some(joined) = join_codes(&parts) {
            return joined;
        }
        let mut all = Vec::with_capacity(parts.iter().map(Column::len).sum());
        for part in parts {
            part.values().each(0..part.len(), |_, values| all.extend_from_slice(values));
        }
        Column::packed(all, base)
    }

    pub fn first(&self, rows: usize) -> Column {
        let rows = rows.min(self.len());
        match &*self.0 {
            Kept::Wide(values) => values[..rows].to_vec().into(),
            Kept::Narrow(n) => n.change(|codes| match codes {
                Codes::One(c) => Codes::One(c[..rows].to_vec()),
                Codes::Two(c) => Codes::Two(c[..rows].to_vec()),
                Codes::Four(c) => Codes::Four(c[..rows].to_vec()),
            }),
        }
    }
}

/// Joins narrow columns without making them wide, if their values are made in the same way.
fn join_codes(parts: &[Column]) -> Option<Column> {
    let parts: Vec<&Narrow> =
        parts.iter().filter(|p| !p.is_empty()).map(Column::narrow).collect::<Option<_>>()?;
    // Parts without any value do not matter for the form.
    let nothing: Vec<bool> = parts.iter().map(|p| p.only_missing()).collect();
    let with_values = || parts.iter().zip(&nothing).filter(|(_, nothing)| !**nothing).map(|p| *p.0);
    // The finest form fits all: cents can be counted in tenths of cents, and minutes in seconds.
    let forms = with_values().map(|p| p.how.form);
    let form = forms.reduce(Form::finer).unwrap_or(parts.first()?.how.form);
    let times: Vec<i64> = parts.iter().map(|p| p.how.form.times(form)).collect();
    // The values that code 0 stands for, counted in this form or in whole numbers.
    let low_of = |p: &Narrow| match p.how.form {
        Form::Whole { .. } => p.how.low,
        Form::Part { .. } => p.how.low * p.how.form.times(form),
    };
    let low = with_values().map(&low_of).min().unwrap_or(0);
    let unit = if let Form::Whole { unit } = form { unit } else { 1 };
    let high = |p: &Narrow| p.how.low.wrapping_sub(low) as u64;
    if let Form::Whole { .. } = form
        && with_values().any(|p| high(p) % unit as u64 != 0)
    {
        return None;
    }
    // How much higher the codes of each part become.
    let more: Vec<u64> = parts
        .iter()
        .zip(&nothing)
        .map(|(p, nothing)| match form {
            _ if *nothing => 0,
            Form::Whole { .. } => high(p) / unit as u64,
            Form::Part { .. } => low_of(p).wrapping_sub(low) as u64,
        })
        .collect();
    let tops = (0..parts.len()).map(|i| {
        let top = each_size!(&parts[i].codes, codes => top(codes)) as u64;
        more[i].saturating_add(top.saturating_mul(times[i] as u64))
    });
    let top = tops.max()?;
    let whole = low.checked_add_unsigned(top).unwrap_or(i64::MAX);
    if matches!(form, Form::Part { .. })
        && (i32::try_from(low).is_err() || i32::try_from(whole).is_err())
    {
        return None;
    }
    let starts: Vec<usize> = parts
        .iter()
        .scan(0, |at, p| {
            *at += p.len();
            Some(*at - p.len())
        })
        .collect();
    fn put<C: Code>(parts: &[&Narrow], how: &[(i64, u64)], starts: &[usize]) -> Vec<C> {
        let rows = parts.iter().map(|p| p.len()).sum();
        let mut out = Buffer::new(rows);
        let cells = out.cells();
        let cores = parallel::parts(rows);
        parallel::queue(parts.len(), cores, |i| {
            let (times, more) = (how[i].0, how[i].1 as i64);
            // SAFETY: every part has its own place.
            let out = unsafe { cells.slice(starts[i]..starts[i] + parts[i].len()) };
            each_size!(&parts[i].codes, codes => {
                fn change<A: Code, B: Code>(from: &[A], to: &mut [B], times: i64, more: i64) {
                    for (to, from) in to.iter_mut().zip(from) {
                        let code = B::from(from.wide().wrapping_mul(times).wrapping_add(more));
                        *to = if *from == A::MISSING { B::MISSING } else { code };
                    }
                }
                change(codes, out, times, more)
            });
        });
        // SAFETY: the parts cover everything.
        unsafe { out.done() }
    }
    let hows: Vec<(i64, u64)> = times.into_iter().zip(more).collect();
    let codes = match top {
        0..0xff => Codes::One(put(&parts, &hows, &starts)),
        0xff..0xffff => Codes::Two(put(&parts, &hows, &starts)),
        0xffff..0xffff_ffff => Codes::Four(put(&parts, &hows, &starts)),
        _ => return None,
    };
    let missing = parts.first()?.how.missing;
    Some(Column::coded(codes, How { form, low, missing }))
}

/// The highest code that is not for missing values.
pub fn top<C: Code>(codes: &[C]) -> usize {
    let tops = parallel::pieces(codes.len(), |range| {
        let code = |c: &C| if *c == C::MISSING { 0 } else { c.wide() };
        codes[range].iter().map(code).fold(0, i64::max)
    });
    tops.into_iter().fold(0, i64::max) as usize
}

impl Codes {
    /// The bytes of each.
    pub fn width(&self) -> usize {
        match self {
            Codes::One(_) => 1,
            Codes::Two(_) => 2,
            Codes::Four(_) => 4,
        }
    }

    fn pick(&self, index: &[u32]) -> Codes {
        fn of<C: Code>(codes: &[C], index: &[u32]) -> Vec<C> {
            parallel::fill(index.len(), |i| match index[i] {
                crate::keys::NONE => C::MISSING,
                row => codes[row as usize],
            })
        }
        match self {
            Codes::One(c) => Codes::One(of(c, index)),
            Codes::Two(c) => Codes::Two(of(c, index)),
            Codes::Four(c) => Codes::Four(of(c, index)),
        }
    }
}

impl Narrow {
    pub fn len(&self) -> usize {
        each_size!(&self.codes, codes => codes.len())
    }

    #[inline(always)]
    pub fn one<C: Code>(&self, code: C) -> i64 {
        if code == C::MISSING { self.how.missing } else { self.how.value(code.wide()) }
    }

    fn only_missing(&self) -> bool {
        fn all<C: Code>(codes: &[C]) -> bool {
            codes.iter().all(|c| *c == C::MISSING)
        }
        each_size!(&self.codes, codes => all(codes))
    }

    fn change(&self, f: impl FnOnce(&Codes) -> Codes) -> Column {
        Column::coded(f(&self.codes), self.how)
    }

    pub fn widen(&self, rows: Range<usize>, out: &mut [i64]) {
        each_size!(&self.codes, codes => self.how.widen(&codes[rows], out))
    }

    /// The codes as they are.
    pub fn raw(&self, rows: Range<usize>, out: &mut [i64]) {
        each_size!(&self.codes, codes => {
            out.iter_mut().zip(&codes[rows]).for_each(|(o, c)| *o = c.wide());
        })
    }

    /// The values of some rows, which are counted from `start`, or the codes as they are.
    pub fn some(&self, start: usize, rows: &Chosen, raw: bool, out: &mut [i64]) {
        each_size!(&self.codes, codes => {
            let mut room = [codes[0]; sieve::PIECE];
            let room = &mut room[..out.len()];
            rows.pick(&codes[start..], room);
            match raw {
                true => out.iter_mut().zip(room).for_each(|(o, c)| *o = c.wide()),
                false => self.how.widen(room, out),
            }
        })
    }

    fn all(&self) -> Vec<i64> {
        let mut out = Buffer::new(self.len());
        let cells = out.cells();
        parallel::pieces(self.len(), |range| {
            // SAFETY: the pieces do not overlap.
            self.widen(range.clone(), unsafe { cells.slice(range) });
        });
        // SAFETY: the pieces cover everything.
        unsafe { out.done() }
    }
}

impl From<Vec<i64>> for Column {
    fn from(values: Vec<i64>) -> Self {
        Column(Arc::new(Kept::Wide(values)))
    }
}

impl FromIterator<i64> for Column {
    fn from_iter<I: IntoIterator<Item = i64>>(values: I) -> Self {
        values.into_iter().collect::<Vec<i64>>().into()
    }
}

/// All values at once. For narrow columns they are made the first time and then stay, so work on
/// whole columns should use `values`.
impl Deref for Column {
    type Target = [i64];

    fn deref(&self) -> &[i64] {
        match &*self.0 {
            Kept::Wide(values) => values,
            Kept::Narrow(n) => n.wide.get_or_init(|| n.all()),
        }
    }
}

/// Values that are read piece by piece.
#[derive(Clone, Copy)]
pub enum Values<'a> {
    Wide(&'a [i64]),
    Narrow(&'a Narrow),
}

impl<'a> From<&'a [i64]> for Values<'a> {
    fn from(values: &'a [i64]) -> Self {
        Values::Wide(values)
    }
}

impl<'a> Values<'a> {
    pub fn len(&self) -> usize {
        match self {
            Values::Wide(values) => values.len(),
            Values::Narrow(n) => n.len(),
        }
    }

    /// Passes the values of some rows on, with the first row of each piece.
    #[inline(always)]
    pub fn each(&self, rows: Range<usize>, mut f: impl FnMut(usize, &[i64])) {
        match self {
            Values::Wide(values) => {
                let starts = rows.clone().step_by(PIECE);
                starts.zip(values[rows].chunks(PIECE)).for_each(|(start, values)| f(start, values));
            }
            Values::Narrow(n) => {
                let mut room = [0; PIECE];
                for start in rows.clone().step_by(PIECE) {
                    let end = rows.end.min(start + PIECE);
                    n.widen(start..end, &mut room[..end - start]);
                    f(start, &room[..end - start]);
                }
            }
        }
    }

    pub fn all(&self) -> std::borrow::Cow<'a, [i64]> {
        match self {
            Values::Wide(values) => (*values).into(),
            Values::Narrow(n) => n.all().into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_come_back() {
        let float = |v: f64| v.to_bits() as i64;
        let all: Vec<(Base, Vec<i64>, bool)> = vec![
            (Base::Int, vec![5, 260, MISSING, 7], true),
            (Base::Int, vec![-5, 249], true),
            (Base::Int, vec![-5, 250], true),
            (Base::Int, vec![i64::MIN + 1, i64::MAX], false),
            (Base::Int, vec![0, 0xffff_fffe], true),
            (Base::Int, vec![0, 0xffff_ffff], false),
            (Base::Int, vec![MISSING, MISSING], true),
            (Base::Bool, vec![1, 0, MISSING], true),
            (Base::Time, vec![-60_000_000, 120_000_000, MISSING], true),
            (Base::Time, vec![1, 1 << 40], false),
            (Base::Float, vec![float(0.1), float(-12.35), Base::Float.missing()], true),
            (Base::Float, vec![float(1e9), float(-1e9)], true),
            (Base::Float, vec![float(0.1 + 0.2)], false),
            (Base::Float, vec![float(-0.0)], false),
            (Base::Float, vec![float(f64::INFINITY), float(1e300)], false),
            (Base::Float, vec![float(21474836.47), float(-21474836.48)], false),
        ];
        for (base, values, small) in all {
            let column = Column::packed(values.clone(), base);
            assert_eq!(column.narrow().is_some(), small, "{base:?} {values:?}");
            assert_eq!(column[..], values[..]);
            assert!((0..values.len()).all(|i| column.get(i) == values[i]));
        }
    }

    #[test]
    fn parts_are_joined() {
        let float = |v: &f64| (v + 0.0).to_bits() as i64;
        let floats = |v: &[f64]| (Base::Float, v.iter().map(float).collect::<Vec<i64>>());
        let times = |v: &[i64]| (Base::Time, v.to_vec());
        let ints = |v: &[i64]| (Base::Int, v.to_vec());
        let nan = f64::NAN;
        for (parts, small) in [
            (vec![ints(&[1, 2]), ints(&[MISSING]), ints(&[-500, 7]), ints(&[])], true),
            (vec![ints(&[0]), ints(&[0xffff_ffff])], false),
            (vec![ints(&[i64::MAX]), ints(&[MISSING, i64::MIN + 1])], false),
            (vec![floats(&[nan, nan]), floats(&[1.0, 2e6]), floats(&[0.25, -3.1, nan])], true),
            (vec![floats(&[2e9]), floats(&[0.25])], false),
            (vec![floats(&[0.1]), floats(&[1.0 / 3.0])], false),
            (vec![times(&[1_700_000_000_000_000, 1_700_000_060_000_000]), times(&[MISSING])], true),
            (vec![times(&[60_000_000, 180_000_000]), times(&[0, 1_000_000])], true),
            (vec![times(&[1_000_001, 61_000_001]), times(&[0, 1_000_000])], true),
        ] {
            let base = parts[0].0;
            let all: Vec<i64> = parts.iter().flat_map(|p| p.1.clone()).collect();
            let column = Column::join(
                parts.into_iter().map(|(base, v)| Column::packed(v, base)).collect(),
                base,
            );
            assert_eq!(column[..], all[..]);
            assert_eq!(column.narrow().is_some(), small, "{all:?}");
        }
    }
}
