//! How much memory there is for tables.

/// The bytes that a table may take before it goes to disk. `QUARTILE_MEMORY`, such as `4GB`, sets
/// it; otherwise it is a good half of what is free now. Sorting needs the rest.
pub fn room() -> usize {
    let wanted = std::env::var("QUARTILE_MEMORY").ok().and_then(|v| size(&v));
    wanted.unwrap_or_else(|| free().unwrap_or(8 << 30) / 10 * 6).min(usize::MAX as u64) as usize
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
    let number = |file: &str| std::fs::read_to_string(file).ok()?.trim().parse::<u64>().ok();
    let all = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = all.lines().find_map(|l| l.strip_prefix("MemAvailable:"))?;
    let of_system = line.trim().strip_suffix("kB")?.trim().parse::<u64>().ok()? << 10;
    // A container can have a limit of its own.
    let limits = [
        ("/sys/fs/cgroup/memory.max", "/sys/fs/cgroup/memory.current"),
        (
            "/sys/fs/cgroup/memory/memory.limit_in_bytes",
            "/sys/fs/cgroup/memory/memory.usage_in_bytes",
        ),
    ];
    let of_container = limits
        .iter()
        .find_map(|(limit, used)| Some(number(limit)?.saturating_sub(number(used).unwrap_or(0))));
    Some(of_container.map_or(of_system, |c| c.min(of_system)))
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
