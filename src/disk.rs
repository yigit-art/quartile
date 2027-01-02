//! Sorting more rows than fit in memory. As many as fit are sorted and written to a file, again and
//! again. Then these runs are read side by side, and what comes first in any of them goes on.
use crate::anywhere::Anywhere;
use crate::cell;
use crate::engine::pick;
use crate::host::stop;
use crate::memory;
use crate::parallel;
use crate::sort;
use crate::table::{Column, Table};
use crate::text;
use crate::types::*;
use std::cmp::Ordering;
use std::fs::File;
use std::io::{Result, Write};
use std::path::PathBuf;
use std::sync::Arc;

/// The columns to sort by, and whether from high to low.
type By = Vec<(usize, bool)>;

/// Rows that were sorted together.
#[derive(Debug)]
struct Run {
    /// Where its values are in the file, column after column.
    at: u64,
    rows: usize,
}

/// A table that lies on disk in sorted runs.
#[derive(Debug)]
pub struct Sorted {
    file: Anywhere,
    runs: Vec<Run>,
    by: By,
    /// The place of each column in a run. Those that no step uses are not there.
    places: Vec<Option<usize>>,
    room: usize,
}

/// Gets rows and sorts them.
pub struct Sorter {
    schema: Arc<Schema>,
    by: By,
    /// How many of the first rows are wanted.
    limit: usize,
    columns: Vec<Vec<i64>>,
    rows: usize,
    room: usize,
    /// Whether rows are gone that cannot be among the first.
    pub shortened: bool,
    file: Option<File>,
    written: u64,
    runs: Vec<Run>,
    places: Vec<Option<usize>>,
}

pub enum Done {
    /// All rows, not sorted.
    InMemory(Table),
    OnDisk(Table, String),
}

impl Sorter {
    pub fn new(schema: Arc<Schema>, by: &[(usize, bool)], limit: usize) -> Sorter {
        Sorter {
            columns: vec![Vec::new(); schema.len()],
            schema,
            by: by.to_vec(),
            limit,
            rows: 0,
            room: memory::room(),
            shortened: false,
            file: None,
            written: 0,
            runs: Vec::new(),
            places: Vec::new(),
        }
    }

    pub fn add(&mut self, batch: &Table) {
        // What it takes to find the order of a row, besides its values.
        const TO_SORT: usize = 32;
        let used = batch.columns.iter().filter(|c| !c.is_empty()).count();
        let width = used * size_of::<i64>() + TO_SORT;
        let room = self.room;
        let too_many = |rows: usize| rows * width > room || rows > 1 << 31;
        if self.rows > 0 && too_many(self.rows + batch.rows) {
            self.shorten();
            if too_many(self.rows + batch.rows) {
                self.write();
            }
        }
        for (all, new) in self.columns.iter_mut().zip(&batch.columns) {
            // A vector would take twice as much when it is full, and there may not be so much.
            if all.capacity() - all.len() < new.len() {
                all.reserve_exact(new.len().max(all.len() / 4));
            }
            all.extend_from_slice(new);
        }
        self.rows += batch.rows;
        // Now and then is enough, because every time costs something.
        if self.rows / 8 > self.limit.max(1 << 17) {
            self.shorten();
        }
    }

    /// What there is as a table. Nothing stays.
    fn table(&mut self) -> Table {
        let empty = vec![Vec::new(); self.columns.len()];
        let columns = std::mem::replace(&mut self.columns, empty);
        Table {
            schema: self.schema.clone(),
            columns: columns.into_iter().map(Into::into).collect(),
            rows: std::mem::take(&mut self.rows),
            large: None,
        }
    }

    /// Keeps only the rows that can be among the first.
    fn shorten(&mut self) {
        if self.rows <= self.limit {
            return;
        }
        let table = self.table();
        let order = sort::order(&table, &self.by, self.limit);
        self.rows = order.len();
        let kept = pick(&table.columns, &order);
        self.columns = kept.into_iter().map(Column::into_vec).collect();
        self.shortened = true;
    }

    fn write(&mut self) {
        let table = self.table();
        if let Err(e) = self.write_run(table) {
            stop(&format!(
                "cannot sort on disk, in {}: {e}; the variable `{}` can name another folder",
                folder().display(),
                if cfg!(windows) { "TEMP" } else { "TMPDIR" }
            ));
        }
    }

    fn write_run(&mut self, table: Table) -> Result<()> {
        let file = match &mut self.file {
            Some(file) => file,
            none => none.insert(temporary()?),
        };
        let order = sort::order(&table, &self.by, usize::MAX);
        self.runs.push(Run { at: self.written, rows: order.len() });
        let places = table.columns.iter().scan(0, |next, c| {
            let place = (!c.is_empty()).then_some(*next);
            *next += place.is_some() as usize;
            Some(place)
        });
        self.places = places.collect();
        for column in table.columns {
            cell::check();
            if !column.is_empty() {
                let sorted = pick(&[column], &order).remove(0);
                file.write_all(bytes(&sorted))?;
                self.written += size_of_val(&sorted[..]) as u64;
            }
        }
        Ok(())
    }

    pub fn finish(mut self) -> Done {
        if self.runs.is_empty() {
            if self.shortened {
                self.shorten();
            }
            return Done::InMemory(self.table());
        }
        if self.rows > 0 {
            self.write();
        }
        let file = Anywhere::new(self.file.take().unwrap());
        let file = file.unwrap_or_else(|e| stop(&format!("cannot sort on disk: {e}")));
        let rows = self.runs.iter().map(|r| r.rows).sum();
        let note = format!(
            "sort: wrote {rows} rows to disk in {} sorted parts, {:.1} GB",
            self.runs.len(),
            self.written as f64 / 1e9
        );
        let sorted =
            Sorted { file, runs: self.runs, by: self.by, places: self.places, room: self.room };
        let large = Some(Arc::new(crate::large::Large::Sorted(sorted)));
        Done::OnDisk(Table { schema: self.schema, columns: vec![], rows, large }, note)
    }
}

/// The rows of a run that are in memory.
struct Window {
    columns: Vec<Column>,
    /// The first row that is still to go on, and the end.
    from: usize,
    to: usize,
    /// How many rows of the run were read.
    read: usize,
}

impl Sorted {
    /// Calls `f` with the rows in order until it returns false.
    pub fn each(&self, schema: &Arc<Schema>, f: &mut dyn FnMut(Table) -> bool) -> Result<()> {
        let there = self.places.iter().flatten().count();
        let width = there * size_of::<i64>() * self.runs.len();
        // The rows are in memory three times: as read, put together, and sorted.
        let piece = (self.room / 4 / width.max(1)).clamp(2, 1 << 20);
        let empty = || vec![Column::default(); there];
        let mut windows: Vec<Window> = self
            .runs
            .iter()
            .map(|_| Window { columns: empty(), from: 0, to: 0, read: 0 })
            .collect();
        loop {
            cell::check();
            for (run, window) in self.runs.iter().zip(&mut windows) {
                if window.to - window.from <= piece / 2 && window.read < run.rows {
                    self.read(run, window, piece)?;
                }
            }
            // All runs have their rows up to this one in memory.
            let last = (0..windows.len())
                .filter(|r| windows[*r].read < self.runs[*r].rows)
                .map(|r| (r, windows[r].to - 1))
                .min_by(|a, b| self.compare(schema, &windows, *a, *b).then(a.0.cmp(&b.0)));
            // Rows that are equal have to come in the order of the runs.
            let ends: Vec<usize> = (0..windows.len())
                .map(|r| {
                    let Window { from, to, .. } = windows[r];
                    let Some(last) = last else { return to };
                    let goes = |row: usize| {
                        let order = self.compare(schema, &windows, (r, row), last);
                        order.then(r.cmp(&last.0)).is_le()
                    };
                    let (mut low, mut high) = (from, to);
                    while low < high {
                        let middle = low + (high - low) / 2;
                        match goes(middle) {
                            true => low = middle + 1,
                            false => high = middle,
                        }
                    }
                    low
                })
                .collect();
            let columns: Vec<Column> = self
                .places
                .iter()
                .map(|place| {
                    let Some(c) = place else { return Column::default() };
                    let parts =
                        windows.iter().zip(&ends).map(|(w, end)| &w.columns[*c][w.from..*end]);
                    parts.collect::<Vec<_>>().concat().into()
                })
                .collect();
            let rows = windows.iter().zip(&ends).map(|(w, end)| end - w.from).sum();
            windows.iter_mut().zip(&ends).for_each(|(w, end)| w.from = *end);
            if rows == 0 {
                return Ok(());
            }
            let table = Table { schema: schema.clone(), columns, rows, large: None };
            let order = sort::order(&table, &self.by, usize::MAX);
            let columns = pick(&table.columns, &order);
            if !f(Table { columns, ..table }) {
                return Ok(());
            }
        }
    }

    /// Puts the next rows of a run behind those that are left.
    fn read(&self, run: &Run, window: &mut Window, piece: usize) -> Result<()> {
        let rows = piece.min(run.rows - window.read);
        let jobs: Vec<(usize, &Column)> = window.columns.iter().enumerate().collect();
        let one = |(c, old): (usize, &Column)| -> Result<Column> {
            let left = &old[window.from..window.to];
            let mut new = vec![0; left.len() + rows];
            new[..left.len()].copy_from_slice(left);
            let at = (c * run.rows + window.read) * size_of::<i64>();
            self.file.read_all(run.at + at as u64, bytes_mut(&mut new[left.len()..]))?;
            Ok(new.into())
        };
        let columns = parallel::each(jobs, one).into_iter().collect::<Result<_>>()?;
        window.columns = columns;
        window.read += rows;
        (window.from, window.to) = (0, window.to - window.from + rows);
        Ok(())
    }

    /// The order of a row of one run and a row of another, just as `sort::key` has it.
    fn compare(
        &self,
        schema: &Schema,
        windows: &[Window],
        (a, i): (usize, usize),
        (b, j): (usize, usize),
    ) -> Ordering {
        let one = |(c, down): &(usize, bool)| {
            let place = self.places[*c].unwrap();
            let (x, y) = (windows[a].columns[place][i], windows[b].columns[place][j]);
            let base = schema[*c].ty.base;
            match (base.is_missing(x), base.is_missing(y)) {
                (false, false) => {}
                (x, y) => return x.cmp(&y),
            }
            let order = match base {
                Base::Str => text::get(x).cmp(text::get(y)),
                Base::Float => f64::from_bits(x as u64).total_cmp(&f64::from_bits(y as u64)),
                _ => x.cmp(&y),
            };
            if *down { order.reverse() } else { order }
        };
        self.by.iter().map(one).find(|o| o.is_ne()).unwrap_or(Ordering::Equal)
    }

    pub fn parts(&self) -> usize {
        self.runs.len()
    }
}

/// Numbers as they are in memory. Only this process reads them again.
fn bytes(values: &[i64]) -> &[u8] {
    // SAFETY: any bytes are fine, and they are the same memory.
    unsafe { std::slice::from_raw_parts(values.as_ptr().cast(), size_of_val(values)) }
}

fn bytes_mut(values: &mut [i64]) -> &mut [u8] {
    // SAFETY: as above, and any bytes make numbers.
    unsafe { std::slice::from_raw_parts_mut(values.as_mut_ptr().cast(), size_of_val(values)) }
}

fn folder() -> PathBuf {
    // `/tmp` is often kept in memory, which is what there is not enough of.
    let roomy = PathBuf::from("/var/tmp");
    match cfg!(unix) && std::env::var_os("TMPDIR").is_none() && roomy.is_dir() {
        true => roomy,
        false => std::env::temp_dir(),
    }
}

/// A file that is gone when nothing uses it any more, however the program ends.
fn temporary() -> Result<File> {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    use std::time::UNIX_EPOCH;
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let now = UNIX_EPOCH.elapsed().map_or(0, |t| t.as_nanos());
    let name = format!("quartile-{}-{now}-{}", std::process::id(), NEXT.fetch_add(1, Relaxed));
    let path = folder().join(name);
    let mut options = File::options();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        // Only for this user, and without a name from the start.
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let file = options.open(&path)?;
        std::fs::remove_file(&path)?;
        Ok(file)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const TEMPORARY: u32 = 0x100;
        const DELETE_ON_CLOSE: u32 = 0x0400_0000;
        options.share_mode(0).attributes(TEMPORARY).custom_flags(DELETE_ON_CLOSE).open(&path)
    }
}
