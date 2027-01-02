//! What the language needs from the system it runs on: the terminal and the
//! file system, or a web page.

pub use inner::*;

#[cfg(not(target_arch = "wasm32"))]
mod inner {
    use crate::cell;
    use crate::parallel;
    use std::borrow::Cow;
    use std::io::{IsTerminal, Result, Write};
    use std::path::Path;
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    /// Texts in a file can hold commands for the terminal, which could hide or fake what is shown.
    /// Where a terminal reads along, they become visible signs.
    fn harmless(s: &str, terminal: bool) -> Cow<'_, str> {
        let command = |c: char| c.is_control() && c != '\n' && c != '\t';
        match terminal && s.contains(command) {
            true => s.replace(command, "\u{fffd}").into(),
            false => s.into(),
        }
    }

    pub fn print(s: &str) {
        if cell::is_on() {
            return cell::print(s);
        }
        static TERMINAL: OnceLock<bool> = OnceLock::new();
        let terminal = *TERMINAL.get_or_init(|| std::io::stdout().is_terminal());
        match std::io::stdout().write_all(harmless(s, terminal).as_bytes()) {
            // The reader, such as `head`, has seen enough. The script may
            // still have files to save.
            Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => {}
            Err(e) => stop(&format!("cannot print: {e}")),
            Ok(()) => {}
        }
    }

    /// Prints something that is not a result, such as an error.
    pub fn note(s: &str) {
        if cell::is_on() {
            return cell::print(s);
        }
        eprint!("{}", harmless(s, std::io::stderr().is_terminal()));
    }

    /// Ends the program because of an error in the data or the script.
    pub fn stop(message: &str) -> ! {
        crate::ahead::postpone_error();
        if cell::is_on() {
            cell::fail(message);
        }
        let _no_more = crate::files::remove_unfinished();
        // Several threads can find errors at the same time, and the first one is enough.
        static ONLY_ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _first = ONLY_ONE.lock();
        let _ = std::io::stdout().flush();
        eprintln!(
            "{}{}",
            crate::errors::head(message),
            harmless(message, std::io::stderr().is_terminal())
        );
        crate::expect::tell();
        crate::kept::finish();
        std::process::exit(1)
    }

    /// The same in the middle of anything, such as while asking for memory.
    pub fn stop_at_once(message: &str) -> ! {
        let _no_more = crate::files::remove_unfinished();
        eprintln!("{}{message}", crate::errors::head(message));
        std::process::exit(1)
    }

    pub fn read_file(path: &Path) -> Result<Vec<u8>> {
        // Copying a file into memory keeps one core busy, and the disk usually is not the limit.
        const PART: usize = 8 << 20;
        let file = std::fs::File::open(path)?;
        let about = file.metadata()?;
        if !about.is_file() || about.len() < 2 * PART as u64 {
            return std::fs::read(path);
        }
        let file = crate::anywhere::Anywhere::new(file)?;
        let mut all = vec![0; about.len() as usize];
        let parts: Vec<_> = all.chunks_mut(PART).enumerate().map(Mutex::new).collect();
        let read = parallel::tasks(parts.len(), |i| {
            let (at, part) = &mut *parts[i].lock().unwrap();
            file.read_all((*at * PART) as u64, part)
        });
        // It can get shorter at the same time.
        match read.into_iter().collect::<Result<()>>() {
            Ok(()) => Ok(all),
            Err(_) => std::fs::read(path),
        }
    }

    /// The names of the files in the folder of `path`.
    pub fn files_beside(path: &Path) -> Vec<String> {
        let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
        entries.map(|e| e.file_name().to_string_lossy().into_owned()).collect()
    }

    pub fn write_file(path: &Path, content: &[u8]) -> Result<()> {
        std::fs::write(path, content)
    }

    /// A file to write bit by bit.
    pub struct Output(std::fs::File);

    pub fn create(path: &Path) -> Result<Output> {
        std::fs::File::create(path).map(Output)
    }

    impl Output {
        pub fn finish(self) -> Result<()> {
            Ok(())
        }
    }

    impl std::io::Write for Output {
        fn write(&mut self, content: &[u8]) -> Result<usize> {
            self.0.write(content)
        }
        fn flush(&mut self) -> Result<()> {
            self.0.flush()
        }
    }

    pub struct Clock(Instant);

    impl Clock {
        pub fn start() -> Clock {
            Clock(Instant::now())
        }
        pub fn took(&self) -> Duration {
            self.0.elapsed()
        }
        /// The time since the start, to put after a line of `--trace`.
        pub fn text(&self) -> String {
            format!("  ({:.1} ms)", self.0.elapsed().as_secs_f64() * 1000.0)
        }
    }

    #[cfg(test)]
    #[test]
    fn commands_for_the_terminal_become_signs() {
        let all = "a\u{1b}[2Jb\tc\n\r\u{9b}é";
        assert_eq!(harmless(all, true), "a\u{fffd}[2Jb\tc\n\u{fffd}\u{fffd}é");
        assert_eq!(harmless(all, false), all);
    }
}

/// The web page gives the files and shows the output, see `web/worker.js`.
#[cfg(target_arch = "wasm32")]
mod inner {
    use std::io::{Error, ErrorKind, Result};
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    /// Everything printed since the start of the run.
    static OUTPUT: Mutex<String> = Mutex::new(String::new());
    static FILES: Mutex<Vec<(String, Vec<u8>)>> = Mutex::new(Vec::new());
    static SAVED: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());

    pub fn print(s: &str) {
        OUTPUT.lock().unwrap().push_str(s);
    }

    pub fn note(s: &str) {
        print(s);
    }

    /// The page shows the output and starts over with a fresh instance.
    pub fn stop(message: &str) -> ! {
        print(&format!("{}{message}\n", crate::errors::head(message)));
        core::arch::wasm32::unreachable()
    }

    pub fn read_file(path: &Path) -> Result<Vec<u8>> {
        let files = FILES.lock().unwrap();
        let found = files.iter().find(|f| Path::new(&f.0) == path);
        found.map(|f| f.1.clone()).ok_or(Error::from(ErrorKind::NotFound))
    }

    pub fn files_beside(_: &Path) -> Vec<String> {
        let last = |name: &str| name.rsplit('/').next().unwrap_or(name).to_string();
        FILES.lock().unwrap().iter().map(|f| last(&f.0)).collect()
    }

    pub fn write_file(path: &Path, content: &[u8]) -> Result<()> {
        let name = path.to_string_lossy();
        SAVED.lock().unwrap().push([name.as_bytes(), b"\n", content].concat());
        print(&format!("saved {name}\n"));
        Ok(())
    }

    pub struct Output(PathBuf, Vec<u8>);

    pub fn create(path: &Path) -> Result<Output> {
        Ok(Output(path.to_path_buf(), Vec::new()))
    }

    impl Output {
        pub fn finish(self) -> Result<()> {
            write_file(&self.0, &self.1)
        }
    }

    impl std::io::Write for Output {
        fn write(&mut self, content: &[u8]) -> Result<usize> {
            self.1.extend_from_slice(content);
            Ok(content.len())
        }
        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
    }

    pub struct Clock;

    impl Clock {
        pub fn start() -> Clock {
            Clock
        }
        pub fn took(&self) -> std::time::Duration {
            std::time::Duration::ZERO
        }
        pub fn text(&self) -> String {
            String::new()
        }
    }

    // The functions the page calls. Text is passed as a pointer and a length.

    #[unsafe(no_mangle)]
    extern "C" fn reserve(len: usize) -> *mut u8 {
        Box::leak(vec![0; len].into_boxed_slice()).as_mut_ptr()
    }

    /// # Safety
    /// `at` must come from `reserve(len)` and not be used again.
    unsafe fn take(at: *mut u8, len: usize) -> Vec<u8> {
        unsafe { Vec::from_raw_parts(at, len, len) }
    }

    /// # Safety
    /// See `take`.
    #[unsafe(no_mangle)]
    unsafe extern "C" fn add_file(name: *mut u8, name_len: usize, at: *mut u8, len: usize) {
        let (name, content) = unsafe { (take(name, name_len), take(at, len)) };
        FILES.lock().unwrap().push((String::from_utf8_lossy(&name).into(), content));
    }

    /// Reports on a file given with `add_file` and returns 0 if it could be read.
    /// # Safety
    /// See `take`.
    #[unsafe(no_mangle)]
    unsafe extern "C" fn inspect(at: *mut u8, len: usize) -> i32 {
        let name = String::from_utf8_lossy(&unsafe { take(at, len) }).into_owned();
        report_crashes();
        !crate::inspect(Path::new(&name), None) as i32
    }

    fn report_crashes() {
        std::panic::set_hook(Box::new(|p| {
            print(&format!("internal error, please report it: {p}\n"))
        }));
    }

    /// Runs a script, or its tests, and returns 0 if all went well.
    /// # Safety
    /// See `take`.
    #[unsafe(no_mangle)]
    unsafe extern "C" fn run(at: *mut u8, len: usize, tests: i32, trace: i32) -> i32 {
        let src = String::from_utf8_lossy(&unsafe { take(at, len) }).into_owned();
        report_crashes();
        let mode = if tests != 0 { crate::Mode::Test } else { crate::Mode::Run };
        let options = crate::Options {
            mode,
            trace: trace != 0,
            rules: false,
            interpret: true,
            tables: vec![],
            result: None,
            schema: None,
        };
        !crate::run("main.qtl", &src, Path::new(""), options) as i32
    }

    #[unsafe(no_mangle)]
    extern "C" fn output() -> *const u8 {
        OUTPUT.lock().unwrap().as_ptr()
    }
    #[unsafe(no_mangle)]
    extern "C" fn output_len() -> usize {
        OUTPUT.lock().unwrap().len()
    }
    #[unsafe(no_mangle)]
    extern "C" fn saved_count() -> usize {
        SAVED.lock().unwrap().len()
    }
    #[unsafe(no_mangle)]
    extern "C" fn saved(i: usize) -> *const u8 {
        SAVED.lock().unwrap()[i].as_ptr()
    }
    #[unsafe(no_mangle)]
    extern "C" fn saved_len(i: usize) -> usize {
        SAVED.lock().unwrap()[i].len()
    }
}
