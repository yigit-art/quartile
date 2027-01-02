//! Reading and writing Excel files.
use crate::ast::Part;
use crate::cells::{self, Cell};
use crate::date;
use crate::diag::closest;
use crate::table::{Table, value_text};
use crate::types::*;
use calamine::{Data, Reader as _};
use rust_xlsxwriter::{Format, Workbook, Worksheet};
use std::io::Cursor;
use std::path::Path;

/// Whole numbers beyond this are not exact in Excel.
const EXACT: i64 = 1 << 53;
/// Without the header.
const MOST_ROWS: usize = 1_048_575;

pub fn read(bytes: Vec<u8>, part: &Part) -> Result<Table, String> {
    let broken = |e: &dyn std::fmt::Display| format!("this is not an Excel file: {e}");
    let mut book =
        calamine::open_workbook_auto_from_rs(Cursor::new(bytes)).map_err(|e| broken(&e))?;
    let names = book.sheet_names();
    let name = match part {
        Part::Only | Part::Encoding(_) => names.first().cloned().ok_or("the file has no sheets")?,
        Part::Sheet(s) if names.iter().any(|n| n == s) => s.clone(),
        Part::Sheet(s) | Part::Table(s) | Part::Query(s) => {
            let near = match closest(s, names.iter().map(String::as_str)) {
                Some(near) => format!("; did you mean \"{near}\"?"),
                None => format!("; the sheets are {}", names.join(", ")),
            };
            return Err(format!("there is no sheet \"{s}\"{near}"));
        }
    };
    let range = book.worksheet_range(&name).map_err(|e| broken(&e))?;
    let mut rows = range.rows();
    let Some(header) = rows.next() else {
        return Err(format!("the sheet \"{name}\" is empty"));
    };
    let mut columns: Vec<(String, Vec<Cell>)> = Vec::new();
    for (i, cell) in header.iter().enumerate() {
        let title = match cell_of(cell) {
            Cell::Missing => format!("column{}", i + 1),
            _ => cell.to_string().trim().to_string(),
        };
        if columns.iter().any(|c| c.0 == title) {
            return Err(format!("the sheet \"{name}\" has two columns named `{title}`"));
        }
        columns.push((title, Vec::new()));
    }
    let mut count = 0;
    for row in rows {
        // Empty lines are often left between or after the rows.
        if row.iter().all(|c| matches!(cell_of(c), Cell::Missing)) {
            continue;
        }
        columns.iter_mut().zip(row).for_each(|(column, c)| column.1.push(cell_of(c)));
        count += 1;
    }
    // A column without a title and without values is only formatting.
    let empty = |c: &(String, Vec<Cell>)| c.1.iter().all(|c| matches!(c, Cell::Missing));
    let mut titled = header.iter().map(|c| !matches!(cell_of(c), Cell::Missing));
    columns.retain(|c| titled.next().unwrap() || !empty(c));
    Ok(cells::table(columns, count))
}

fn cell_of(cell: &Data) -> Cell {
    match cell {
        // Excel does not tell whole numbers from others.
        Data::Float(v) if v.fract() == 0.0 && v.abs() <= EXACT as f64 => Cell::Int(*v as i64),
        Data::Float(v) if v.is_finite() => Cell::Float(*v),
        Data::Int(v) if *v != MISSING => Cell::Int(*v),
        Data::Bool(v) => Cell::Bool(*v),
        Data::String(s) if crate::csv::is_missing(s.trim()) => Cell::Missing,
        Data::String(s) | Data::DateTimeIso(s) | Data::DurationIso(s) => Cell::text(s),
        Data::DateTime(t) if t.is_datetime() && t.as_f64() >= 1.0 => {
            let (year, month, day, hour, minute, second, milli) = t.to_ymd_hms_milli();
            let date = date::from_parts(year as i64, month as i64, day as i64);
            let seconds = (hour as i64 * 60 + minute as i64) * 60 + second as i64;
            match seconds * 1000 + milli as i64 {
                0 => Cell::Date(date),
                millis => Cell::Time(date * date::DAY + millis * 1000),
            }
        }
        // A time without a day, or a length of time: only its clock is left.
        Data::DateTime(t) => {
            let seconds = (t.as_f64() * 86_400.0).round() as i64;
            let (minutes, seconds) = (seconds.div_euclid(60), seconds.rem_euclid(60));
            Cell::text(&format!("{:02}:{:02}:{seconds:02}", minutes / 60, minutes % 60))
        }
        _ => Cell::Missing,
    }
}

/// Writes a file, batch by batch.
pub struct Writer {
    book: Workbook,
    rows: usize,
}

impl Writer {
    pub fn new(schema: &Schema) -> Result<Writer, String> {
        let mut book = Workbook::new();
        let bold = Format::new().set_bold();
        let sheet = book.add_worksheet();
        for (c, field) in schema.iter().enumerate() {
            sheet
                .write_string_with_format(0, column(c)?, &field.name, &bold)
                .map_err(|e| e.to_string())?;
            let wide = match field.ty.base {
                Base::Date => 11,
                Base::Time => 19,
                _ => continue,
            };
            sheet.set_column_width(column(c)?, wide).map_err(|e| e.to_string())?;
        }
        Ok(Writer { book, rows: 0 })
    }

    pub fn add(&mut self, table: &Table) -> Result<(), String> {
        if self.rows + table.rows > MOST_ROWS {
            return Err(format!(
                "an Excel sheet has room for {MOST_ROWS} rows; save it as `.parquet` or `.csv`"
            ));
        }
        let formats = ["yyyy-mm-dd", "yyyy-mm-dd hh:mm:ss"];
        let formats = formats.map(|f| Format::new().set_num_format(f));
        let sheet = self.book.worksheet_from_index(0).map_err(|e| e.to_string())?;
        for (c, values) in table.columns.iter().enumerate() {
            let base = table.schema[c].ty.base;
            for (r, raw) in values.iter().enumerate().filter(|(_, raw)| !base.is_missing(**raw)) {
                write_cell(sheet, (self.rows + r + 1) as u32, column(c)?, base, *raw, &formats)
                    .map_err(|e| e.to_string())?;
            }
        }
        self.rows += table.rows;
        Ok(())
    }

    pub fn finish(mut self, path: &Path) -> Result<(), String> {
        let bytes = self.book.save_to_buffer().map_err(|e| e.to_string())?;
        std::fs::write(path, bytes).map_err(|e| e.to_string())
    }
}

fn column(c: usize) -> Result<u16, String> {
    u16::try_from(c).map_err(|_| "an Excel sheet cannot have so many columns".into())
}

fn write_cell(
    sheet: &mut Worksheet,
    row: u32,
    column: u16,
    base: Base,
    raw: i64,
    [day, time]: &[Format; 2],
) -> Result<(), rust_xlsxwriter::XlsxError> {
    /// 1900-03-01, the first day that Excel counts right.
    const FIRST: i64 = -25_508;
    match base {
        Base::Int if raw.abs() <= EXACT => sheet.write_number(row, column, raw as f64)?,
        Base::Float if f64::from_bits(raw as u64).is_finite() => {
            sheet.write_number(row, column, f64::from_bits(raw as u64))?
        }
        Base::Bool => sheet.write_boolean(row, column, raw != 0)?,
        Base::Date if raw >= FIRST => {
            sheet.write_number_with_format(row, column, (raw + 25_569) as f64, day)?
        }
        // Excel keeps milliseconds.
        Base::Time if raw >= FIRST * date::DAY => {
            let days = raw as f64 / date::DAY as f64 + 25_569.0;
            sheet.write_number_with_format(row, column, days, time)?
        }
        _ => sheet.write_string(row, column, value_text(base, raw))?,
    };
    Ok(())
}
