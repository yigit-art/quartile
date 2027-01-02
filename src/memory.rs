//! How much memory there is for tables, and a clear end if there is not enough.
use crate::host;
use crate::import;
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

/// Smaller pieces of memory are not looked at.
const MUCH: usize = 64 << 20;
/// What the rest of the program may need.
const LEFT: u64 = 256 << 20;

/// The bytes of all pieces of at least `MUCH`.
static TAKEN: AtomicUsize = AtomicUsize::new(0);

/// The steps that an error can name.
const STEPS: [&str; 16] = [
    "",
    "sort",
    "distinct",
    "group",
    "compute",
    "window",
    "pivot",
    "unpivot",
    "complete",
    "join",
    "expect",
    "describe",
    "correlate",
    "covariance",
    "regress",
    "compare",
];
/// The place in `STEPS` of the one that runs, and its line.
static STEP: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];

/// Notes which step runs now.
pub fn set_step(name: &str, line: usize) {
    STEP[0].store(STEPS.iter().position(|s| *s == name).unwrap_or(0), Relaxed);
    STEP[1].store(line, Relaxed);
}

/// For `quartile profile`: the bytes that are in use, and the most since a step began. Only kept if
/// `COUNTS`, as it slows small pieces down.
static COUNTS: AtomicBool = AtomicBool::new(false);
static USED: AtomicUsize = AtomicUsize::new(0);
static MOST: AtomicUsize = AtomicUsize::new(0);
static MOST_OF_ALL: AtomicUsize = AtomicUsize::new(0);
/// What was in use when the step began.
static BEFORE: AtomicUsize = AtomicUsize::new(0);

/// Counts memory from now on.
pub fn count() {
    COUNTS.store(true, Relaxed);
}

/// The most that was used since the last call, on top of what was in use then.
pub fn most_since() -> usize {
    let used = USED.load(Relaxed);
    let most = MOST.swap(used, Relaxed);
    most.saturating_sub(BEFORE.swap(used, Relaxed))
}

/// The most that was ever used.
pub fn most() -> usize {
    MOST_OF_ALL.load(Relaxed)
}

/// Linux gives out more memory than there is, and ends the program without a word when it is used.
/// This asks first whether a large piece fits.
pub struct Careful;

impl Careful {
    fn take(size: usize) {
        if COUNTS.load(Relaxed) {
            let used = USED.fetch_add(size, Relaxed).wrapping_add(size);
            // Pieces from before the count began can be given back, which would look like a lot.
            if used < usize::MAX / 2 {
                MOST.fetch_max(used, Relaxed);
                MOST_OF_ALL.fetch_max(used, Relaxed);
            }
        }
        if size < MUCH {
            return;
        }
        let taken = TAKEN.fetch_add(size, Relaxed) + size;
        if cfg!(not(target_os = "linux")) || crate::cell::is_on() {
            return;
        }
        let (Some(free), Some(used)) = (free(), resident()) else { return };
        // What was given out before may not be in use yet, so it still looks free.
        let room = (free + used).saturating_sub((taken - size) as u64).min(free);
        if (size as u64).saturating_add(LEFT) > room {
            stop(size as u64, room);
        }
    }

    fn give(size: usize) {
        if COUNTS.load(Relaxed) {
            USED.fetch_sub(size, Relaxed);
        }
        if size >= MUCH {
            TAKEN.fetch_sub(size, Relaxed);
        }
    }
}

// SAFETY: the system does the work. What comes before it does not unwind.
unsafe impl GlobalAlloc for Careful {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        Careful::take(layout.size());
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        Careful::take(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        Careful::give(layout.size());
        unsafe { System.dealloc(at, layout) }
    }
    unsafe fn realloc(&self, at: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        Careful::give(layout.size());
        Careful::take(size);
        unsafe { System.realloc(at, layout, size) }
    }
}

/// Like `host::stop`, but without anything that could wait for a lock that this thread has.
fn stop(more: u64, free: u64) -> ! {
    let name = STEPS[STEP[0].load(Relaxed)];
    let what = match name {
        "" => "this script".into(),
        name => format!("`{name}` on {}", import::at(STEP[1].load(Relaxed))),
    };
    host::stop_at_once(&format!(
        "there is not enough memory: {what} needs {} more, and only {} are free; use `where` and \
         `select` first to give it fewer rows and columns",
        text(more),
        text(free)
    ))
}

/// The bytes that the program uses now.
fn resident() -> Option<u64> {
    let all = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = all.lines().find_map(|l| l.strip_prefix("VmRSS:"))?;
    Some(line.trim().strip_suffix("kB")?.trim().parse::<u64>().ok()? << 10)
}

/// The bytes that a table may take before it goes to disk. `QUARTILE_MEMORY`, such as `4GB`, sets
/// it; otherwise it is a good half of what is free now. Sorting needs the rest.
pub fn room() -> usize {
    let wanted = std::env::var("QUARTILE_MEMORY").ok().and_then(|v| size(&v));
    wanted.unwrap_or_else(|| free().unwrap_or(8 << 30) / 10 * 6).min(usize::MAX as u64) as usize
}

/// How much is free, if that is not enough for a step that needs so many bytes more.
pub fn is_short(more: usize) -> Option<u64> {
    // What is known of a Mac says nothing about this moment.
    free().filter(|free| !cfg!(target_os = "macos") && *free < LEFT + more as u64)
}

/// A number of bytes for people.
pub fn text(bytes: u64) -> String {
    match bytes {
        0..1_000_000_000 => format!("{} MB", bytes / 1_000_000),
        _ => format!("{:.1} GB", bytes as f64 / 1e9),
    }
}

/// Reads `500MB`, `4 GB` or just a number of bytes.
fn size(text: &str) -> Option<u64> {
    let text = text.trim().to_uppercase();
    let digits = text.trim_end_matches(|c: char| !c.is_ascii_digit());
    let unit = match text[digits.len()..].trim().trim_end_matches('B') {
        "" => 1,
        "K" => 1 << 10,
        "M" => 1 << 20,
        "G" => 1 << 30,
        "T" => 1 << 40,
        _ => return None,
    };
    digits.parse::<u64>().ok()?.checked_mul(unit)
}

#[cfg(target_os = "linux")]
fn free() -> Option<u64> {
    let all = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = all.lines().find_map(|l| l.strip_prefix("MemAvailable:"))?;
    let of_system = line.trim().strip_suffix("kB")?.trim().parse::<u64>().ok()? << 10;
    Some(of_groups().map_or(of_system, |free| free.min(of_system)))
}

/// What is left for the program if a container or a service has a limit of its own.
#[cfg(target_os = "linux")]
fn of_groups() -> Option<u64> {
    use std::path::Path;
    let groups = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    // Version 2 has one line that starts with `0::`, and version 1 one for each thing it limits.
    let found = groups.lines().filter_map(|l| {
        let (_, rest) = l.split_once(':')?;
        let (kind, path) = rest.split_once(':')?;
        match kind {
            "" => Some(("/sys/fs/cgroup", ["memory.max", "memory.current"], path)),
            _ if kind.split(',').any(|k| k == "memory") => Some((
                "/sys/fs/cgroup/memory",
                ["memory.limit_in_bytes", "memory.usage_in_bytes"],
                path,
            )),
            _ => None,
        }
    });
    let left = |folder: &Path, [limit, used]: [&str; 2]| {
        let read = |file: &str| std::fs::read_to_string(folder.join(file)).ok();
        let number = |file: &str| read(file)?.trim().parse::<u64>().ok();
        let (limit, used) = (number(limit)?, number(used)?);
        // Parts of files stay in memory only as long as nobody needs the room.
        let stat = read("memory.stat").unwrap_or_default();
        let files = ["active_file ", "inactive_file "].iter().filter_map(|name| {
            // In version 1, only the totals count the groups inside this one.
            let of = |start: &str| {
                let line = stat.lines().find_map(|l| l.strip_prefix(start)?.strip_prefix(name))?;
                line.trim().parse::<u64>().ok()
            };
            of("total_").or_else(|| of(""))
        });
        Some(limit.saturating_sub(used.saturating_sub(files.sum())))
    };
    // The groups around it have limits, too. Inside a container, only the root may be there.
    found
        .flat_map(|(root, files, path)| {
            let groups = Path::new(path.trim_start_matches('/')).ancestors();
            groups.map(move |group| (Path::new(root).join(group), files))
        })
        .filter_map(|(folder, files)| left(&folder, files))
        .min()
}

/// The system does not say simply how much is free, so this is half of what the computer has.
#[cfg(target_os = "macos")]
fn free() -> Option<u64> {
    use std::ffi::{c_char, c_int, c_void};
    unsafe extern "C" {
        fn sysctlbyname(
            name: *const c_char,
            old: *mut c_void,
            old_size: *mut usize,
            new: *mut c_void,
            new_size: usize,
        ) -> c_int;
    }
    let (mut all, mut size) = (0u64, size_of::<u64>());
    // SAFETY: the name ends with a zero, and `size` is the size of `all`.
    let failed = unsafe {
        let all = (&raw mut all).cast();
        sysctlbyname(c"hw.memsize".as_ptr(), all, &mut size, std::ptr::null_mut(), 0)
    };
    (failed == 0).then_some(all / 2)
}

#[cfg(windows)]
fn free() -> Option<u64> {
    /// `MEMORYSTATUSEX`
    #[repr(C)]
    #[derive(Default)]
    struct Status {
        length: u32,
        load: u32,
        total: u64,
        free: u64,
        others: [u64; 5],
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalMemoryStatusEx(status: *mut Status) -> i32;
    }
    let mut status = Status { length: size_of::<Status>() as u32, ..Status::default() };
    // SAFETY: the struct has the layout and the length that the function asks for.
    let fine = unsafe { GlobalMemoryStatusEx(&mut status) };
    (fine != 0).then_some(status.free)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn free() -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_have_units() {
        let sizes = [("4GB", 4 << 30), ("500 mb", 500 << 20), ("1000", 1000), ("2g", 2 << 30)];
        for (text, bytes) in sizes {
            assert_eq!(size(text), Some(bytes), "{text}");
        }
        assert_eq!([size("much"), size(""), size("4XB"), size("-1")], [None; 4]);
        assert!(free().is_none_or(|n| n > 1 << 20));
    }
}
