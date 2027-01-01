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
#[cfg(not(target_arch = "wasm32"))]
use crate::web;
use std::path::{Path, PathBuf};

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

pub fn is_address(file: &str) -> bool {
    let start = file.split_once("://").map(|s| s.0.to_lowercase());
    start.is_some_and(|s| s == "https" || s == "http")
}

/// Where a file is that a script in `folder` names.
pub fn place(folder: &Path, file: &str) -> PathBuf {
    if is_address(file) { file.into() } else { folder.join(file) }
}

/// Reads a table. Excel files can have several sheets; without a name it is the first one.
pub fn read(path: &Path, sheet: Option<&str>) -> Result<Table, String> {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(address) = path.to_str().filter(|p| is_address(p)) {
        return read(&web::copy(address)?, sheet);
    }
    // The page that runs Quartile gets these before the script starts.
    #[cfg(target_arch = "wasm32")]
    if is_address(&path.to_string_lossy()) && host::read_file(path).is_err() {
        return Err("this page cannot read it. Many servers only let their own pages do that; \
                    download the file and add it here, or use the installed version of Quartile"
            .into());
    }
    let format = Format::of(path);
    if sheet.is_some() && format != Format::Excel {
        return Err("only Excel files have sheets".into());
    }
    if large::is_large(path) {
        return large::open(path);
    }
    let bytes = || host::read_file(path).map_err(|e| cannot_read(path, e));
    match format {
        Format::Csv => csv::from_bytes(bytes()?, csv::separator(path)),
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
