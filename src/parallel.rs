//! Splitting work on rows between cores.
use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

/// Below this many rows per core, starting a thread costs more than it saves.
const MIN_ROWS: usize = 32 * 1024;

/// Room for calls of functions inside each other, and for deeply nested scripts. The system only
/// gives the part that is used. Without optimizations, each call takes far more.
#[cfg(not(target_arch = "wasm32"))]
pub const STACK: usize = if cfg!(debug_assertions) { 512 << 20 } else { 64 << 20 };

pub fn cores() -> usize {
    static CORES: OnceLock<usize> = OnceLock::new();
    *CORES.get_or_init(|| {
        std::env::var("QUARTILE_THREADS")
            .ok()
            .and_then(|v| v.parse().ok())
            .filter(|n| *n > 0)
            .unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get()))
    })
}

pub fn parts(rows: usize) -> usize {
    (rows / MIN_ROWS).clamp(1, cores())
}

/// Whether `wide` runs the second kind of code.
#[inline(always)]
pub fn is_wide() -> bool {
    #[cfg(target_arch = "x86_64")]
    return std::arch::is_x86_feature_detected!("avx2")
        && std::arch::is_x86_feature_detected!("fma");
    #[cfg(not(target_arch = "x86_64"))]
    false
}

/// Runs code that is built twice: for any processor, and for those that calculate with four values
/// at once (AVX2), which are almost all. Other kinds of processors need no second one.
#[inline(always)]
pub fn wide<T>(f: impl FnOnce() -> T) -> T {
    #[cfg(target_arch = "x86_64")]
    {
        #[target_feature(enable = "avx2,fma")]
        fn with_avx2<T>(f: impl FnOnce() -> T) -> T {
            f()
        }
        if is_wide() {
            // SAFETY: the processor has it.
            return unsafe { with_avx2(f) };
        }
    }
    f()
}

/// Runs `f` on `parts` even ranges of `0..rows` and returns the results in order.
pub fn map<T: Send>(rows: usize, parts: usize, f: impl Fn(Range<usize>) -> T + Sync) -> Vec<T> {
    if parts <= 1 {
        return vec![f(0..rows)];
    }
    each((0..parts).map(|i| rows * i / parts..rows * (i + 1) / parts).collect(), f)
}

/// Like `map`, for work that takes longer for some rows than for others, such as a calculation that
/// only some rows need. There are more ranges than cores, and cores that are done take the next one.
/// The ranges do not depend on the number of cores, so the results are the same on every computer.
pub fn pieces<T: Send>(rows: usize, f: impl Fn(Range<usize>) -> T + Sync) -> Vec<T> {
    let count = (rows / MIN_ROWS).clamp(1, 64);
    if count == 1 {
        return vec![f(0..rows)];
    }
    tasks(count, |i| f(rows * i / count..rows * (i + 1) / count))
}

/// Runs `f` on every item, each on its own thread, and returns the results in order.
pub fn each<I: Send, T: Send>(items: Vec<I>, f: impl Fn(I) -> T + Sync) -> Vec<T> {
    // A browser has no threads.
    if items.len() == 1 || cfg!(target_arch = "wasm32") {
        return items.into_iter().map(f).collect();
    }
    let mut items = items.into_iter();
    let Some(first) = items.next() else { return Vec::new() };
    #[cfg(not(target_arch = "wasm32"))]
    let of = (crate::cell::current(), crate::ahead::current());
    let f = &f;
    std::thread::scope(|scope| {
        let work = |i: I| {
            let thread = std::thread::Builder::new();
            #[cfg(not(target_arch = "wasm32"))]
            let thread = thread.stack_size(STACK);
            let work = move || {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    crate::cell::enter(of.0);
                    crate::ahead::enter(of.1);
                }
                f(i)
            };
            thread.spawn_scoped(scope, work).expect("a thread")
        };
        let threads: Vec<_> = items.map(work).collect();
        // This thread does not only wait.
        let first = f(first);
        std::iter::once(first).chain(threads.into_iter().map(|t| t.join().unwrap())).collect()
    })
}

/// Runs `f` on every number below `count`. Cores that are done take the next one, so uneven items are fine.
pub fn queue(count: usize, parts: usize, f: impl Fn(usize) + Sync) {
    let next = AtomicUsize::new(0);
    let work = |_| {
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            if i >= count {
                return;
            }
            f(i);
        }
    };
    each((0..parts.clamp(1, count.max(1))).collect(), work);
}

/// The results of `f` for every number below `count`, in order. Cores that are done take the next.
pub fn tasks<T: Send>(count: usize, f: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let done: Vec<Mutex<Option<T>>> = (0..count).map(|_| Mutex::new(None)).collect();
    queue(count, cores(), |i| {
        let result = f(i);
        *done[i].lock().unwrap() = Some(result);
    });
    done.into_iter().map(|d| d.into_inner().unwrap().expect("a result")).collect()
}

/// `f(row)` for every row.
pub fn fill<T: Copy + Send>(rows: usize, f: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let mut out = Buffer::new(rows);
    let cells = out.cells();
    pieces(rows, |range| {
        // SAFETY: the ranges do not overlap, and cover all rows.
        range.for_each(|row| unsafe { cells.set(row, f(row)) })
    });
    unsafe { out.done() }
}

/// Room for values that several threads write.
pub struct Buffer<T> {
    room: Vec<T>,
    len: usize,
}

impl<T: Copy> Buffer<T> {
    pub fn new(len: usize) -> Self {
        Buffer { room: Vec::with_capacity(len), len }
    }

    pub fn cells(&mut self) -> Cells<T> {
        Cells(self.room.as_mut_ptr())
    }

    /// # Safety
    /// Every place must have been set.
    pub unsafe fn done(mut self) -> Vec<T> {
        unsafe { self.room.set_len(self.len) };
        self.room
    }
}

/// The places of a buffer or slice, for writing from several threads.
pub struct Cells<T>(*mut T);

unsafe impl<T: Send> Sync for Cells<T> {}

impl<T: Copy> Cells<T> {
    pub fn of(slice: &mut [T]) -> Self {
        Cells(slice.as_mut_ptr())
    }

    /// # Safety
    /// `i` must be inside, and no other thread may use the same place.
    #[inline(always)]
    pub unsafe fn set(&self, i: usize, value: T) {
        unsafe { self.0.add(i).write(value) }
    }

    /// # Safety
    /// As for `set`; the place must have been set.
    #[inline(always)]
    pub unsafe fn get(&self, i: usize) -> T {
        unsafe { self.0.add(i).read() }
    }

    /// # Safety
    /// As for `set`, for the whole range.
    #[allow(clippy::mut_from_ref)]
    pub unsafe fn slice(&self, range: Range<usize>) -> &mut [T] {
        unsafe { std::slice::from_raw_parts_mut(self.0.add(range.start), range.len()) }
    }
}
