//! Tables in files. The ending of a name says which format it is.
use crate::csv;
use crate::diag::closest;
#[cfg(not(target_arch = "wasm32"))]
use crate::excel;
use crate::host;
use crate::json;
use crate::large;
#[cfg(not(target_arch = "wasm32"))]
use crate::pq;
use crate::table::Table;
use std::path::Path;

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
}

impl Format {
    pub fn of(path: &Path) -> Format {
        let ending = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
        match ending.as_str() {
            "parquet" | "pq" => Format::Parquet,
            "json" => Format::Json,
            "jsonl" | "ndjson" => Format::JsonLines,
            "xlsx" | "xlsm" | "xlsb" | "xls" | "ods" => Format::Excel,
            _ => Format::Csv,
        }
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

/// Reads a table. Excel files can have several sheets; without a name it is the first one.
pub fn read(path: &Path, sheet: Option<&str>) -> Result<Table, String> {
    let gzip = gzip_name(path)?;
    let name = gzip.unwrap_or(path);
    let format = Format::of(name);
    if sheet.is_some() && format != Format::Excel {
        return Err("only Excel files have sheets".into());
    }
    if gzip.is_none() && large::is_large(path) {
        return large::open(path);
    }
    let bytes = || match gzip {
        Some(_) => read_gzip(path),
        None => host::read_file(path).map_err(|e| cannot_read(path, e)),
    };
    match format {
        Format::Csv => csv::from_bytes(bytes()?, csv::separator(name)),
        Format::Json | Format::JsonLines => json::read(bytes()?),
        #[cfg(not(target_arch = "wasm32"))]
        Format::Parquet => {
            std::fs::File::open(path).map_err(|e| cannot_read(path, e))?;
            pq::read(path)
        }
        #[cfg(not(target_arch = "wasm32"))]
        Format::Excel => excel::read(bytes()?, sheet),
        #[cfg(target_arch = "wasm32")]
        Format::Parquet | Format::Excel => Err(NOT_HERE.into()),
    }
}

#[cfg(target_arch = "wasm32")]
const NOT_HERE: &str =
    "Parquet and Excel files need the installed version of Quartile, not this page";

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
        #[cfg(target_arch = "wasm32")]
        Format::Parquet | Format::Excel => Err(NOT_HERE.into()),
    }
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
            encoder.write_all(&csv::rows(table, name))?;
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
