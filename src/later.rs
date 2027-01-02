//! Columns that are read when a step needs them: of a Parquet file, and of what `--watch` kept.
use crate::table::{Column, Table};
use std::fmt::{Debug, Formatter, Result};
use std::sync::{Arc, Mutex};

/// Where the columns are.
pub trait From: Send + Sync {
    /// Reads these columns in their order.
    fn read(&self, columns: &[usize]) -> Vec<Column>;
}

pub struct Columns {
    from: Box<dyn From>,
    /// What was read already, for the next pipeline.
    read: Mutex<Vec<Option<Column>>>,
}

impl Debug for Columns {
    fn fmt(&self, f: &mut Formatter) -> Result {
        f.write_str("columns to read later")
    }
}

impl Columns {
    pub fn new(from: Box<dyn From>, read: Vec<Option<Column>>) -> Columns {
        Columns { from, read: Mutex::new(read) }
    }

    /// Columns that are not needed are left empty.
    pub fn read(&self, needed: &[bool]) -> Vec<Column> {
        let mut read = self.read.lock().unwrap();
        let missing = |c: &usize| needed[*c] && read[*c].is_none();
        let wanted: Vec<usize> = (0..needed.len()).filter(missing).collect();
        for (c, column) in wanted.iter().zip(self.from.read(&wanted)) {
            read[*c] = Some(column);
        }
        let one = |(needed, read): (&bool, &Option<Column>)| match needed {
            true => read.clone().unwrap(),
            false => Column::default(),
        };
        needed.iter().zip(&*read).map(one).collect()
    }

    /// Uses the columns of `new` from now on where `old` has those that were read, so that what was
    /// done to them is done once.
    pub fn replace(&self, old: &Arc<Table>, new: &Table) {
        let mut read = self.read.lock().unwrap();
        for ((read, old), new) in read.iter_mut().zip(&old.columns).zip(&new.columns) {
            if read.as_ref().is_some_and(|r| r.is(old)) && !old.is(new) {
                *read = Some(new.clone());
            }
        }
    }
}
