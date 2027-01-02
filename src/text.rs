//! Every distinct text is stored once and handled as a number, so comparing
//! and grouping text costs the same as comparing and grouping whole numbers.
use crate::keys::scatter;
use crate::parallel::{self, Buffer};
use std::cell::{RefCell, UnsafeCell};
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Mutex, OnceLock};

/// A small, fast, non-cryptographic hasher.
#[derive(Default)]
pub struct FastHasher(u64);

const K: u64 = 0x9e37_79b9_7f4a_7c15;

impl Hasher for FastHasher {
    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut word = [0; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            self.write_u64(u64::from_le_bytes(word));
        }
        self.write_u64(bytes.len() as u64);
    }
    fn write_u8(&mut self, v: u8) {
        self.write_u64(v as u64);
    }
    fn write_u64(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(23) ^ v).wrapping_mul(K);
    }
    fn write_i64(&mut self, v: i64) {
        self.write_u64(v as u64);
    }
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 32)
    }
}

pub type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<FastHasher>>;

/// Texts by number. Block `b` holds `FIRST_BLOCK << b` of them, so a text never
/// moves and is read without a lock.
/// The second half is for loose numbers.
static BLOCKS: [OnceLock<Box<[Slot]>>; 96] = [const { OnceLock::new() }; 96];
const FIRST_BLOCK: usize = 1024;

struct Slot(UnsafeCell<MaybeUninit<&'static str>>);

// SAFETY: a slot is written once, by the thread that took its number, before
// any other thread can know that number.
unsafe impl Sync for Slot {}

/// Numbers from here on are loose: equal texts can have different ones. See `loose.rs`.
pub const LOOSE: i64 = 1 << 40;

#[inline]
fn slot(id: i64) -> (usize, usize) {
    let (id, half) = if id < LOOSE { (id as usize, 0) } else { ((id - LOOSE) as usize, 48) };
    let block = (id / FIRST_BLOCK + 1).ilog2() as usize;
    (half + block, id - ((1 << block) - 1) * FIRST_BLOCK)
}

fn block(at: usize) -> &'static [Slot] {
    BLOCKS[at].get_or_init(|| {
        let size = FIRST_BLOCK << (at % 48);
        (0..size).map(|_| Slot(UnsafeCell::new(MaybeUninit::uninit()))).collect()
    })
}

static COUNT: AtomicI64 = AtomicI64::new(0);

/// Finds the number of a text. It is split by hash, so that threads seldom
/// wait for each other.
struct Shard {
    /// Hashes, numbers and texts; a negative number is a free place.
    slots: Vec<(u64, i64, &'static str)>,
    used: usize,
    /// The free rest of the memory that texts are copied to.
    room: &'static mut [u8],
}

const SHARDS: usize = 256;
static TEXTS: [Mutex<Shard>; SHARDS] =
    [const { Mutex::new(Shard { slots: Vec::new(), used: 0, room: &mut [] }) }; SHARDS];

impl Shard {
    fn keep(&mut self, s: &str) -> &'static str {
        const ROOM: usize = 1 << 14;
        if s.len() > ROOM / 8 {
            return Box::leak(s.into());
        }
        if self.room.len() < s.len() {
            self.room = Box::leak(vec![0; ROOM].into_boxed_slice());
        }
        let (kept, rest) = std::mem::take(&mut self.room).split_at_mut(s.len());
        self.room = rest;
        kept.copy_from_slice(s.as_bytes());
        // SAFETY: these are the bytes of `s`.
        unsafe { std::str::from_utf8_unchecked(kept) }
    }

    fn grow(&mut self, size: usize) {
        let old = std::mem::take(&mut self.slots);
        self.slots = vec![(0, -1, ""); size];
        let mask = self.slots.len() - 1;
        for slot in old.into_iter().filter(|s| s.1 >= 0) {
            let mut i = slot.0 as usize & mask;
            while self.slots[i].1 >= 0 {
                i = (i + 1) & mask;
            }
            self.slots[i] = slot;
        }
    }

    /// `keep` gives the text in memory that stays.
    fn intern<'a>(
        &mut self,
        s: &'a str,
        hash: u64,
        keep: impl Fn(&mut Shard, &'a str) -> &'static str,
    ) -> i64 {
        if self.used * 2 >= self.slots.len() {
            self.grow((self.slots.len() * 4).max(64));
        }
        let mask = self.slots.len() - 1;
        let mut i = hash as usize & mask;
        loop {
            match self.slots[i] {
                (_, ..0, _) => break,
                (h, id, known) if h == hash && known == s => return id,
                _ => i = (i + 1) & mask,
            }
        }
        let kept = keep(self, s);
        let id = COUNT.fetch_add(1, Ordering::Relaxed);
        let (at, place) = slot(id);
        // SAFETY: no other thread has this number yet.
        unsafe { (*block(at)[place].0.get()).write(kept) };
        self.slots[i] = (hash, id, kept);
        self.used += 1;
        id
    }
}

fn hash(s: &str) -> u64 {
    let mut hasher = FastHasher::default();
    hasher.write(s.as_bytes());
    let h = hasher.finish().wrapping_mul(K);
    h ^ (h >> 32)
}

pub fn intern(s: &str) -> i64 {
    intern_hashed(s, hash(s))
}

fn shard(hash: u64) -> usize {
    (hash >> 56) as usize % SHARDS
}

fn intern_hashed(s: &str, hash: u64) -> i64 {
    TEXTS[shard(hash)].lock().unwrap().intern(s, hash, Shard::keep)
}

/// The numbers of many texts, most of them different. Going shard by shard
/// keeps what is needed in the cache.
pub fn intern_all(texts: &[&str], threads: usize) -> Vec<i64> {
    intern_each(texts, threads, Shard::keep)
}

/// The same for texts that stay where they are.
pub fn intern_kept(texts: &[&'static str]) -> Vec<i64> {
    intern_each(texts, parallel::cores(), |_, s| s)
}

/// Gives each text a loose number, one after the other.
#[cfg(not(target_arch = "wasm32"))]
pub fn add_loose(texts: &[&'static str]) -> std::ops::Range<i64> {
    static NEXT: AtomicI64 = AtomicI64::new(LOOSE);
    let first = NEXT.fetch_add(texts.len() as i64, Ordering::Relaxed);
    let (mut id, mut rest) = (first, texts);
    while !rest.is_empty() {
        let (at, place) = slot(id);
        let places = &block(at)[place..];
        let (now, later) = rest.split_at(rest.len().min(places.len()));
        for (place, s) in places.iter().zip(now) {
            // SAFETY: no other thread has these numbers yet.
            unsafe { (*place.0.get()).write(s) };
        }
        id += now.len() as i64;
        rest = later;
    }
    first..id
}

fn intern_each<'a>(
    texts: &[&'a str],
    threads: usize,
    keep: impl Fn(&mut Shard, &'a str) -> &'static str + Sync,
) -> Vec<i64> {
    let parts = parallel::parts(texts.len()).min(threads);
    let hashes = parallel::fill(texts.len(), |row| hash(texts[row]));
    let (sorted, starts) = scatter(texts.len(), SHARDS, parts, |row| {
        (shard(hashes[row]), (hashes[row], row, texts[row]))
    });
    let mut ids = Buffer::new(texts.len());
    let cells = ids.cells();
    parallel::queue(SHARDS, parts, |i| {
        let new = &sorted[starts[i]..starts[i + 1]];
        let mut shard = TEXTS[i].lock().unwrap();
        // Most are new, so growing once is enough.
        let size = ((shard.used + new.len()) * 2 + 1).next_power_of_two();
        if size > shard.slots.len() {
            shard.grow(size);
        }
        for (hash, row, s) in new {
            // SAFETY: every row is in one shard.
            unsafe { cells.set(*row, shard.intern(s, *hash, &keep)) };
        }
    });
    // SAFETY: the shards have all rows.
    unsafe { ids.done() }
}

/// Finds the numbers of the cells of a column, which often repeat, without
/// asking the other threads each time.
pub struct Reader(Vec<(u64, i64)>);

impl Default for Reader {
    fn default() -> Self {
        Reader(vec![(0, -1); 1 << 14])
    }
}

impl Reader {
    /// For columns without text.
    pub fn none() -> Self {
        Reader(Vec::new())
    }

    pub fn intern(&mut self, s: &str) -> i64 {
        self.intern_new(s).0
    }

    /// Also says whether the text is not one of the recent ones.
    pub fn intern_new(&mut self, s: &str) -> (i64, bool) {
        let hash = hash(s);
        let recent = &mut self.0[(hash >> 32) as usize % (1 << 14)];
        let is_new = recent.1 < 0 || recent.0 != hash || get(recent.1) != s;
        if is_new {
            *recent = (hash, intern_hashed(s, hash));
        }
        (recent.1, is_new)
    }

    /// Whether most of the texts are new to this reader.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn mostly_new<'a>(&mut self, texts: impl Iterator<Item = &'a str>) -> bool {
        let (mut all, mut new) = (0, 0);
        for s in texts {
            let hash = hash(s);
            let recent = &mut self.0[(hash >> 32) as usize % (1 << 14)];
            all += 1;
            if recent.0 != hash {
                new += 1;
                *recent = (hash, -1);
            }
        }
        new * 2 > all
    }
}

#[inline]
pub fn get(id: i64) -> &'static str {
    let (block, at) = slot(id);
    // SAFETY: numbers only come from `intern`, which filled the slot.
    unsafe { (*BLOCKS[block].get().unwrap()[at].0.get()).assume_init() }
}

/// All numbers of texts are below this, except loose ones.
pub fn count() -> usize {
    COUNT.load(Ordering::Relaxed) as usize
}

/// Remembers what functions gave for recent texts. Columns of text tend to
/// repeat, and looking up an answer is faster than working with the text again.
#[derive(Clone, Copy)]
struct Answer {
    function: usize,
    args: [i64; 3],
    result: i64,
}

const ANSWERS: usize = 4096;

thread_local! {
    static RECENT: RefCell<Vec<Answer>> = const { RefCell::new(Vec::new()) };
}

/// Calls `f`, unless the answer for the same function and arguments is known.
#[inline]
pub fn remember(function: usize, args: [i64; 3], f: impl FnOnce() -> i64) -> i64 {
    let mut hasher = FastHasher(function as u64);
    args.iter().for_each(|a| hasher.write_i64(*a));
    let at = (hasher.finish() >> 7) as usize % ANSWERS;
    let known = RECENT.with_borrow(|r| {
        r.get(at).filter(|a| a.function == function && a.args == args).map(|a| a.result)
    });
    known.unwrap_or_else(|| {
        let result = f();
        RECENT.with_borrow_mut(|r| {
            if r.is_empty() {
                r.resize(ANSWERS, Answer { function: 0, args: [0; 3], result: 0 });
            }
            r[at] = Answer { function, args, result };
        });
        result
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn threads_agree_on_the_numbers_of_texts() {
        let ids = crate::parallel::each((0..4).collect(), |_| -> Vec<i64> {
            (0..20_000).map(|i| intern(&format!("shared text {i}"))).collect()
        });
        assert!(ids.iter().all(|i| *i == ids[0]));
        for (i, id) in ids[0].iter().enumerate() {
            assert_eq!(get(*id), format!("shared text {i}"));
        }
        let long = "long ".repeat(9999);
        assert_eq!(get(intern(&long)), long);
        assert_eq!(get(intern("")), "");
    }
}
