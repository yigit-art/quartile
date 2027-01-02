//! Tables in files. The ending of a name says which format it is.
use crate::ast::Part;
use crate::csv;
#[cfg(not(target_arch = "wasm32"))]
use crate::database;
use crate::diag::closest;
use crate::encoding;
#[cfg(not(target_arch = "wasm32"))]
use crate::excel;
use crate::host;
use crate::json;
use crate::large;
use crate::loose;
use crate::many;
#[cfg(not(target_arch = "wasm32"))]
use crate::postgres;
#[cfg(not(target_arch = "wasm32"))]
use crate::pq;
use crate::table::Table;
use crate::typed::{self, Wanted};
#[cfg(not(target_arch = "wasm32"))]
use crate::web;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Format {
    /// Also with tabs.
    Csv,
    Parquet,
    /// A list of objects.
    Json,
    /// An object on each line.
    JsonLines,
    Excel,
    /// SQLite, and only for reading.
    Database,
}

impl Format {
    pub fn of(path: &Path) -> Format {
        let ending = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
        match ending.as_str() {
            "parquet" | "pq" => Format::Parquet,
            "json" => Format::Json,
            "jsonl" | "ndjson" => Format::JsonLines,
            "xlsx" | "xlsm" | "xlsb" | "xls" | "ods" => Format::Excel,
            "sqlite" | "sqlite3" | "db" | "db3" => Format::Database,
            _ => Format::Csv,
        }
    }
}

fn starts(file: &str, with: [&str; 2]) -> bool {
    file.split_once("://").is_some_and(|(s, _)| with.iter().any(|w| s.eq_ignore_ascii_case(w)))
}

/// Something that is not in a folder: a file on the web, or a database on a server.
pub fn is_address(file: &str) -> bool {
    starts(file, ["https", "http"]) || is_server(file)
}

/// The address of a PostgreSQL database.
fn is_server(file: &str) -> bool {
    starts(file, ["postgres", "postgresql"])
}

/// Where a file is that a script in `folder` names.
pub fn place(folder: &Path, file: &str) -> PathBuf {
    if is_address(file) { file.into() } else { folder.join(file) }
}

/// The names of the tables in a database, for suggestions.
#[cfg(not(target_arch = "wasm32"))]
pub fn tables(path: &Path) -> Vec<String> {
    match path.to_str().filter(|p| is_server(p)) {
        Some(address) => postgres::names(address),
        None if Format::of(path) == Format::Database => database::names(path),
        None => Vec::new(),
    }
}

/// The page cannot open databases.
#[cfg(target_arch = "wasm32")]
pub fn tables(_: &Path) -> Vec<String> {
    Vec::new()
}

/// Whether a file can hold several tables.
#[cfg(not(target_arch = "wasm32"))]
pub fn has_parts(file: &Path) -> bool {
    is_server(&file.to_string_lossy())
        || matches!(Format::of(file), Format::Excel | Format::Database)
}

/// The part of a file with this name.
pub fn part(file: &Path, name: Option<&str>) -> Part {
    match name {
        None => Part::Only,
        Some(name) if Format::of(file) == Format::Excel => Part::Sheet(name.into()),
        Some(name) => Part::Table(name.into()),
    }
}

/// The name without .gz determines both the format and the CSV separator.
pub fn gzip_name(path: &Path) -> Result<Option<&Path>, String> {
    if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("gz")) {
        return Ok(None);
    }
    let name = Path::new(path.file_stem().unwrap_or_default());
    let ending = name.extension().unwrap_or_default();
    if ["csv", "tsv", "json", "jsonl", "ndjson"].iter().any(|e| ending.eq_ignore_ascii_case(e)) {
        Ok(Some(name))
    } else {
        Err("gzip files need a .csv, .tsv, .json, .jsonl or .ndjson ending before .gz".into())
    }
}

#[cfg(target_arch = "wasm32")]
pub const GZIP_NOT_HERE: &str = "gzip files need the installed version of Quartile, not this page";

#[cfg(target_arch = "wasm32")]
fn read_gzip(_: &Path) -> Result<Vec<u8>, String> {
    Err(GZIP_NOT_HERE.into())
}

#[cfg(not(target_arch = "wasm32"))]
fn read_gzip(path: &Path) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let source = std::fs::File::open(path).map_err(|e| cannot_read(path, e))?;
    // Check every member, including its checksum, before parsing any rows.
    let mut bytes = Vec::new();
    flate2::read::MultiGzDecoder::new(source)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("cannot read gzip file {}: {e}", path.display()))?;
    Ok(bytes)
}

/// What a script says about a table that it loads.
#[derive(Default)]
pub struct Wish<'a> {
    /// All names in the script. Of a large file, columns that it does not name may count as having
    /// missing values without a look at them.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub words: Option<&'a HashSet<String>>,
    /// Whether the columns of a file can be read when they are used. Its schema is right, but its
    /// values are not there yet.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub later: bool,
    /// Whether the text of a file can stay in memory as a whole, if that saves time.
    pub loose: bool,
    /// The types that it gives to columns. Those that are to be text are not read as numbers.
    pub types: &'a [Wanted],
}

/// Reads a table.
pub fn read(path: &Path, part: &Part) -> Result<Table, String> {
    read_for(path, part, &Wish::default()).map(loose::settle_all)
}

/// Reads a table for a script. The numbers of its texts can be loose.
pub fn read_for(path: &Path, part: &Part, wish: &Wish) -> Result<Table, String> {
    read_plain(path, part, wish).map(|table| typed::read_forms(table, wish.types))
}

fn read_plain(path: &Path, part: &Part, wish: &Wish) -> Result<Table, String> {
    const NOT_TEXT: &str = "only CSV, TSV and JSON files have an encoding";
    if matches!(part, Part::Encoding(_)) && is_server(&path.to_string_lossy()) {
        return Err(NOT_TEXT.into());
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(address) = path.to_str().filter(|p| is_server(p)) {
        return postgres::read(address, part);
    }
    #[cfg(target_arch = "wasm32")]
    if is_server(&path.to_string_lossy()) {
        return Err(NOT_HERE.into());
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(address) = path.to_str().filter(|p| is_address(p)) {
        return read_for(&web::copy(address)?, part, wish);
    }
    if many::is_pattern(path) {
        return many::read(path, part, wish);
    }
    // The page that runs Quartile gets these before the script starts.
    #[cfg(target_arch = "wasm32")]
    if is_address(&path.to_string_lossy()) && host::read_file(path).is_err() {
        return Err("this page cannot read it. Many servers only let their own pages do that; \
                    download the file and add it here, or use the installed version of Quartile"
            .into());
    }
    let gzip = gzip_name(path)?;
    let name = gzip.unwrap_or(path);
    let format = Format::of(name);
    match part {
        Part::Sheet(_) if format != Format::Excel => {
            return Err("only Excel files have sheets".into());
        }
        Part::Table(_) | Part::Query(_) if format != Format::Database => {
            return Err("this is not a database, so it has no tables with names. An SQLite \
                        database ends in .sqlite, .sqlite3, .db or .db3"
                .into());
        }
        Part::Encoding(_) if !matches!(format, Format::Csv | Format::Json | Format::JsonLines) => {
            return Err(NOT_TEXT.into());
        }
        _ => {}
    }
    if gzip.is_none() && large::is_large(path) {
        return large::open(path, part, wish);
    }
    let bytes = || match gzip {
        Some(_) => read_gzip(path),
        None => host::read_file(path).map_err(|e| cannot_read(path, e)),
    };
    match format {
        Format::Csv => {
            csv::from_bytes(bytes()?, csv::separator(name), part, wish.types, wish.loose)
        }
        Format::Json | Format::JsonLines => json::read(encoding::text(bytes()?, part)?),
        #[cfg(not(target_arch = "wasm32"))]
        Format::Parquet => {
            std::fs::File::open(path).map_err(|e| cannot_read(path, e))?;
            match if wish.later { pq::later(path, wish.words)? } else { None } {
                Some(table) => Ok(table),
                None => pq::read(path),
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        Format::Excel => {
            let bytes = bytes()?;
            survive(|| excel::read(bytes, part))
        }
        #[cfg(not(target_arch = "wasm32"))]
        Format::Database => {
            std::fs::File::open(path).map_err(|e| cannot_read(path, e))?;
            database::read(path, part)
        }
        #[cfg(target_arch = "wasm32")]
        Format::Parquet | Format::Excel | Format::Database => Err(NOT_HERE.into()),
    }
}

#[cfg(target_arch = "wasm32")]
const NOT_HERE: &str = "Parquet files, Excel files and databases need the installed version of Quartile, not this page";

pub fn write(table: &Table, path: &Path) -> Result<(), String> {
    #[cfg(target_arch = "wasm32")]
    if gzip_name(path)?.is_some() {
        return Err(GZIP_NOT_HERE.into());
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(name) = gzip_name(path)? {
        return write_gzip(table, path, name).map_err(|e| e.to_string());
    }
    let format = Format::of(path);
    match format {
        Format::Csv => csv::write(table, path).map_err(|e| e.to_string()),
        Format::Json | Format::JsonLines => {
            let bytes = json::write(table, format == Format::Json);
            host::write_file(path, &bytes).map_err(|e| e.to_string())
        }
        #[cfg(not(target_arch = "wasm32"))]
        Format::Parquet => pq::write(table, path),
        #[cfg(not(target_arch = "wasm32"))]
        Format::Excel => {
            can_write_excel(path)?;
            let mut writer = excel::Writer::new(&table.schema)?;
            writer.add(table)?;
            writer.finish(path)
        }
        // The check refuses this.
        #[cfg(not(target_arch = "wasm32"))]
        Format::Database => unreachable!(),
        #[cfg(target_arch = "wasm32")]
        Format::Parquet | Format::Excel | Format::Database => Err(NOT_HERE.into()),
    }
}

/// The files that are being written in batches.
static UNFINISHED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Starts a file. From then on, an error removes it, also one that another thread finds just now.
pub fn start<T, E>(path: &Path, start: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
    let mut all = UNFINISHED.lock().unwrap();
    let started = start()?;
    all.push(path.to_path_buf());
    Ok(started)
}

pub fn is_finished(path: &Path) {
    UNFINISHED.lock().unwrap().retain(|p| p != path);
}

#[cfg(not(target_arch = "wasm32"))]
pub fn remove_if_unfinished(path: &Path) {
    let mut all = UNFINISHED.lock().unwrap();
    if let Some(i) = all.iter().position(|p| p == path) {
        all.remove(i);
        let _ = std::fs::remove_file(path);
    }
}

/// Removes what an error leaves behind. No other file can be started as long as the result is kept.
#[cfg(not(target_arch = "wasm32"))]
pub fn remove_unfinished() -> impl Sized {
    let mut all = UNFINISHED.lock().unwrap();
    for path in all.drain(..) {
        let _ = std::fs::remove_file(path);
    }
    all
}

/// Starts a file that gets its real name when it is complete.
#[cfg(not(target_arch = "wasm32"))]
pub fn start_unfinished(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::File::create_new(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => std::io::Error::other(format!(
            "{} is there already; another run is writing it, or one was stopped and it can be deleted",
            path.display()
        )),
        _ => e,
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn write_gzip(table: &Table, path: &Path, name: &Path) -> std::io::Result<()> {
    use std::io::{BufWriter, Write};
    let unfinished = pq::unfinished(path);
    let file = start_unfinished(&unfinished)?;
    let encode = || {
        let mut encoder = flate2::write::GzEncoder::new(BufWriter::new(file), Default::default());
        let format = Format::of(name);
        if format == Format::Csv {
            encoder.write_all(&csv::header(&table.schema, name))?;
            csv::write_rows(table, name, &mut encoder)?;
        } else {
            encoder.write_all(&json::write(table, format == Format::Json))?;
        }
        encoder.finish()?.flush()
    };
    let result = encode().and_then(|_| std::fs::rename(&unfinished, path));
    if result.is_err() {
        let _ = std::fs::remove_file(unfinished);
    }
    result
}

/// The older formats can only be read.
#[cfg(not(target_arch = "wasm32"))]
pub fn can_write_excel(path: &Path) -> Result<(), String> {
    match path.extension() {
        Some(e) if e.eq_ignore_ascii_case("xlsx") => Ok(()),
        _ => Err("Excel files are saved as `.xlsx`".into()),
    }
}

fn cannot_read(path: &Path, e: std::io::Error) -> String {
    if e.kind() != std::io::ErrorKind::NotFound {
        return format!("cannot read {}: {e}", path.display());
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let others = host::files_beside(path);
    match closest(&name, others.iter().map(String::as_str)) {
        Some(near) => format!("there is no file at {}, but there is {near}", path.display()),
        None => format!("there is no file at {}", path.display()),
    }
}

/// Runs code that reads a file with someone else's library. Some of them panic when the file is
/// damaged, which must not end the program.
#[cfg(not(target_arch = "wasm32"))]
pub fn survive<T>(f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    use std::cell::Cell;
    use std::panic;
    thread_local! {
        static READS: Cell<bool> = const { Cell::new(false) };
    }
    static QUIET: std::sync::Once = std::sync::Once::new();
    QUIET.call_once(|| {
        let usual = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            if !READS.get() {
                usual(info);
            }
        }));
    });
    let before = READS.replace(true);
    let out = panic::catch_unwind(panic::AssertUnwindSafe(f));
    READS.set(before);
    out.unwrap_or_else(|_| Err("the file is damaged".into()))
}
