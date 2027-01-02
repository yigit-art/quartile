//! `--watch`: runs a command again whenever the script or its data changes.
//!
//! Every run is a process of its own, so that an error, which ends it, does not end the watching.
//! What did not change since the last run, `kept` hands from one to the next.
use quartile::kept::Session;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::time::{Duration, Instant, SystemTime};

const PAUSE: Duration = Duration::from_millis(40);

type Stamp = Option<(SystemTime, u64)>;

/// What changes when a file is saved. `None` if the file is not there.
fn stamp(file: &Path) -> Stamp {
    let about = std::fs::metadata(file).ok()?;
    Some((about.modified().ok()?, about.len()))
}

struct Watched {
    /// Names such as `sales-*.csv`, and the files that fit now.
    patterns: Vec<(PathBuf, Vec<PathBuf>)>,
    files: Vec<(PathBuf, Stamp)>,
    /// Whether the script saves files. Stopping it in the middle would leave half of one.
    saves: bool,
}

impl Watched {
    /// Looks at the files that the script uses now. `always` are the script itself and the files
    /// from the command line.
    fn new(always: &[PathBuf], folder: &Path) -> Watched {
        let src = std::fs::read_to_string(&always[0]).unwrap_or_default();
        let uses = quartile::files_in(&src);
        // A script that saves one of its own files would start itself again and again.
        let place = |f: &String| {
            let file = folder.join(f);
            file.canonicalize().or(std::path::absolute(&file)).unwrap_or(file)
        };
        let saves: Vec<PathBuf> = uses.saves.iter().map(place).collect();
        let mut imports: Vec<PathBuf> = uses.imports.iter().map(place).collect();
        let mut i = 0;
        while let Some(file) = imports.get(i) {
            let src = std::fs::read_to_string(file).unwrap_or_default();
            let beside = file.parent().unwrap_or(Path::new("")).to_path_buf();
            for more in quartile::files_in(&src).imports {
                let more = beside.join(more);
                let more = more.canonicalize().unwrap_or(more);
                if !imports.contains(&more) {
                    imports.push(more);
                }
            }
            i += 1;
        }
        let patterns: Vec<(PathBuf, Vec<PathBuf>)> = uses
            .loads
            .iter()
            .map(|f| folder.join(f))
            .map(|f| (f.clone(), quartile::files_that_fit(&f)))
            .collect();
        let full = |f: &PathBuf| f.canonicalize().or(std::path::absolute(f)).unwrap_or(f.clone());
        let data =
            patterns.iter().flat_map(|(_, files)| files).map(full).filter(|f| !saves.contains(f));
        let files = always
            .iter()
            .cloned()
            .chain(imports)
            .chain(data)
            .map(|f| (f.clone(), stamp(&f)))
            .collect();
        Watched { patterns, files, saves: !uses.saves.is_empty() }
    }

    fn changed(&self) -> bool {
        self.files.iter().any(|(file, old)| stamp(file) != *old)
            || self.patterns.iter().any(|(p, old)| quartile::files_that_fit(p) != *old)
    }

    /// Waits until nobody is writing any more.
    fn settle(&self) {
        let now = || self.files.iter().map(|(f, _)| stamp(f)).collect::<Vec<_>>();
        let mut last = now();
        loop {
            std::thread::sleep(PAUSE);
            let next = now();
            // Some editors remove a file and then write the new one.
            if next == last && next[0].is_some() {
                return;
            }
            last = next;
        }
    }
}

/// Whether it ended by itself, and not because something changed.
fn wait(child: &mut Child, watched: &Watched) -> std::io::Result<bool> {
    loop {
        if child.try_wait()?.is_some() {
            return Ok(true);
        }
        if !watched.saves && watched.changed() {
            child.kill()?;
            child.wait()?;
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// `arguments` are those of the command without `--watch`, and `also` are other files that it uses.
pub fn run(arguments: &[String], script: &str, folder: &Path, also: &[String]) -> ExitCode {
    let mut always = vec![PathBuf::from(script)];
    always.extend(also.iter().filter(|f| !quartile::is_address(f)).map(PathBuf::from));
    if stamp(&always[0]).is_none() {
        eprintln!("error: cannot read {script}");
        return ExitCode::from(2);
    }
    let program = std::env::current_exe().unwrap_or_default();
    // Without it, every run starts from nothing.
    let session = Session::start().ok();
    loop {
        if std::io::stdout().is_terminal() {
            print!("\x1b[2J\x1b[H");
            let _ = std::io::stdout().flush();
        }
        let watched = Watched::new(&always, folder);
        let start = Instant::now();
        let mut command = Command::new(&program);
        if let Some(session) = &session {
            session.tidy();
            command.env("QUARTILE_KEEP", &session.folder);
        }
        let ended = command
            .args(arguments)
            .stdin(Stdio::null())
            .spawn()
            .and_then(|mut child| wait(&mut child, &watched));
        match ended {
            Err(e) => {
                eprintln!("error: cannot run {script}: {e}");
                return ExitCode::FAILURE;
            }
            Ok(true) => {
                let data = match watched.files.len() - 1 {
                    0 => String::new(),
                    1 => " and 1 file".into(),
                    n => format!(" and {n} files"),
                };
                eprintln!(
                    "\n[{} ms; waiting for changes in {script}{data}, Ctrl+C stops]",
                    start.elapsed().as_millis()
                );
                while !watched.changed() {
                    std::thread::sleep(PAUSE);
                }
            }
            Ok(false) => {}
        }
        watched.settle();
    }
}
