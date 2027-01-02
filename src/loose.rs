//! Texts that were loaded without looking for equal ones.
//!
//! Equal texts have the same number, so comparing and grouping them is fast. But finding that number
//! for each of many different texts takes most of the time of loading them, and a script may never
//! need it: `contains` and `save` only read the text. So a column of a Parquet file can have loose
//! numbers, which two equal texts do not share. Here are the steps that need the usual ones, and
//! the columns they need them for. Whatever is not known to work with loose numbers gets usual ones.
use crate::ir::{Kernel, PlanStep, Source, TExpr, TKind, Type};
use crate::large;
use crate::parallel;
use crate::table::{Column, Table};
use crate::text;
use crate::types::{Base, MISSING};
use std::sync::Arc;

fn is_loose(column: &Column) -> bool {
    match column.narrow() {
        // All numbers of such a column are near each other.
        Some(narrow) => narrow.how.low() >= text::LOOSE,
        None => {
            parallel::pieces(column.len(), |rows| column[rows].iter().any(|v| *v >= text::LOOSE))
                .contains(&true)
        }
    }
}

/// The same texts with their usual numbers.
fn settle(column: &Column) -> Column {
    let old = column.values().all();
    let texts = parallel::fill(old.len(), |row| match old[row] {
        v if v >= text::LOOSE => text::get(v),
        _ => "",
    });
    let new = text::intern_kept(&texts);
    let values = parallel::fill(old.len(), |row| match old[row] {
        v if v >= text::LOOSE => new[row],
        v => v,
    });
    Column::packed(values, Base::Str)
}

/// The table with the usual numbers in these columns, or `None` if it has them.
fn settled(table: &Table, columns: impl Iterator<Item = usize>) -> Option<Table> {
    let mut new = None;
    for c in columns {
        // Columns beyond the schema never have loose numbers, see `before`.
        let text = table.schema.get(c).is_some_and(|f| f.ty.base == Base::Str);
        if !text || table.columns[c].is_empty() {
            continue;
        }
        if is_loose(&table.columns[c]) {
            new.get_or_insert_with(|| table.clone()).columns[c] = settle(&table.columns[c]);
        }
    }
    new
}

/// A column with the usual numbers, or `None` if it has them.
pub fn column(column: &Column, base: Base) -> Option<Column> {
    (base == Base::Str && !column.is_empty() && is_loose(column)).then(|| settle(column))
}

/// For everything that is not a step of a pipeline.
pub fn settle_all(table: Table) -> Table {
    settled(&table, 0..table.columns.len()).unwrap_or(table)
}

/// Whether an expression never looks at the numbers of texts.
fn only_reads(e: &TExpr) -> bool {
    let is_text = |e: &TExpr| !matches!(e.ty, Type::Value(ty) if ty.base != Base::Str);
    match &e.kind {
        TKind::Const(_) | TKind::Capture(_) | TKind::Column(_) | TKind::Local(_) => true,
        TKind::Neg(x) | TKind::Not(x) | TKind::ToFloat(x) | TKind::ToTime(x) => only_reads(x),
        TKind::IsMissing(x, _) => only_reads(x),
        TKind::Compare(_, a, b) => !is_text(a) && !is_text(b) && only_reads(a) && only_reads(b),
        TKind::Arith(_, a, b)
        | TKind::And(a, b)
        | TKind::Or(a, b)
        | TKind::MoveDate(_, a, b)
        | TKind::Default(a, b)
        | TKind::Bind(_, a, b) => only_reads(a) && only_reads(b),
        TKind::Builtin(_, args) => args.iter().all(only_reads),
        _ => false,
    }
}

fn kernel_only_reads(k: &Kernel) -> bool {
    k.stages.iter().all(|s| match s {
        crate::ir::Stage::Where(e) | crate::ir::Stage::Derive(_, e) => only_reads(e),
    })
}

/// The table as this step needs it, or `None` if it is fine.
pub fn before(step: &PlanStep, table: &Table) -> Option<Table> {
    match step {
        // Nothing says later which of the columns beyond the schema are texts.
        PlanStep::Kernel(k) if k.outputs.len() <= k.schema.len() && kernel_only_reads(k) => None,
        PlanStep::Kernel(k) => settled(table, k.reads.iter().copied()),
        PlanStep::Take { .. } | PlanStep::Show | PlanStep::Save(_) => None,
        PlanStep::Sort(by) => settled(table, by.iter().map(|b| b.0)),
        PlanStep::Distinct(by) | PlanStep::Complete { by, .. } => {
            settled(table, by.iter().copied())
        }
        PlanStep::Join { left, .. } => settled(table, left.iter().copied()),
        PlanStep::Compute(agg) => settled(table, agg.input.into_iter()),
        _ => settled(table, 0..table.columns.len()),
    }
}

/// The other table of a join, in the same way.
pub fn other(step: &PlanStep, table: &Table) -> Option<Table> {
    let PlanStep::Join { right, .. } = step else { return None };
    settled(table, right.iter().copied())
}

/// Whether the value of this aggregate could be made from loose numbers, if it gets the values right
/// from the kernel before it.
pub fn reaches(k: &Kernel, input: Option<usize>, table: &Table) -> bool {
    let Some(input) = input else { return false };
    let is_loose = |c: usize| {
        table.schema[c].ty.base == Base::Str
            && !table.columns[c].is_empty()
            && is_loose(&table.columns[c])
    };
    k.schema.get(input).is_none_or(|f| f.ty.base == Base::Str)
        && match k.outputs[input] {
            Source::Input(c) => is_loose(c),
            _ => k.reads.iter().any(|c| is_loose(*c)),
        }
}

/// The tables that steps on a large file are joined with.
pub fn whole(table: Arc<Table>) -> Arc<Table> {
    let table = large::at_hand(&table, || vec![true; table.schema.len()]);
    if table.large.is_some() {
        return table;
    }
    settled(&table, 0..table.columns.len()).map_or(table, Arc::new)
}

const _: () = assert!(MISSING < text::LOOSE);
