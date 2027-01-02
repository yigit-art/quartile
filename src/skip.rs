//! Which parts of a file cannot have a row that a pipeline keeps. A Parquet file says the lowest
//! and the highest value of every part, so many can be left out without a look at their rows.
use crate::ast::Op;
use crate::ir::{Kernel, Source, Stage, TExpr, TKind, Type};
use crate::text;
use crate::types::*;
use std::cmp::Ordering;

/// What a file says about the values of a column in one of its parts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Seen {
    Unknown,
    /// All values are missing.
    Nothing,
    /// The lowest and the highest one, or something beyond them.
    Between(i64, i64),
}

/// Gets how many rows a part has and what is known about its columns. Says whether to leave it out.
pub type Skip<'a> = &'a dyn Fn(usize, &dyn Fn(usize) -> Seen) -> bool;

/// Something that is true of every row that a pipeline keeps.
#[derive(Debug)]
pub enum Rule {
    All(Vec<Rule>),
    Any(Vec<Rule>),
    /// A column against a value, both of this type.
    Compare {
        column: usize,
        from: Base,
        base: Base,
        op: Op,
        value: i64,
    },
}

impl Rule {
    pub fn can_be_true(&self, seen: &dyn Fn(usize) -> Seen) -> bool {
        match self {
            Rule::All(rules) => rules.iter().all(|r| r.can_be_true(seen)),
            Rule::Any(rules) => rules.iter().any(|r| r.can_be_true(seen)),
            Rule::Compare { column, from, base, op, value } => {
                let (low, high) = match seen(*column) {
                    Seen::Unknown => return true,
                    // A comparison with a missing value is never true.
                    Seen::Nothing => return false,
                    Seen::Between(low, high) => (lift(low, *from, *base), lift(high, *from, *base)),
                };
                let (Some(low), Some(high)) =
                    (compare(*base, low, *value), compare(*base, high, *value))
                else {
                    return true;
                };
                match op {
                    Op::Eq => low.is_le() && high.is_ge(),
                    Op::Lt => low.is_lt(),
                    Op::Le => low.is_le(),
                    Op::Gt => high.is_gt(),
                    Op::Ge => high.is_ge(),
                    _ => true,
                }
            }
        }
    }
}

/// A whole number as a number with a fraction, or a date as the time at which it starts.
pub fn lift(v: i64, from: Base, to: Base) -> i64 {
    match (from, to) {
        (Base::Int, Base::Float) => (v as f64).to_bits() as i64,
        (Base::Date, Base::Time) => v.saturating_mul(crate::date::DAY),
        _ => v,
    }
}

fn compare(base: Base, a: i64, b: i64) -> Option<Ordering> {
    match base {
        Base::Float => f64::from_bits(a as u64).partial_cmp(&f64::from_bits(b as u64)),
        Base::Str => Some(text::get(a).cmp(text::get(b))),
        _ => Some(a.cmp(&b)),
    }
}

/// The rules in the filters at the start of a kernel. `capture` gives the values from outside.
pub fn rules(kernel: &Kernel, capture: &dyn Fn(usize) -> i64) -> Vec<Rule> {
    let mut rules = Vec::new();
    for stage in &kernel.stages {
        let (Stage::Where(e) | Stage::Derive(_, e)) = stage;
        if let Stage::Where(e) = stage {
            rules.extend(rule(e, None, capture));
        }
        // An error that a row causes here must not go away.
        if !is_calm(e) {
            break;
        }
    }
    rules
}

/// A column or a value, and its type before it was lifted.
enum Side {
    Column(usize, Base),
    Value(i64),
}

/// `bound` is a column that was given a place of its own, as in `city in ["Lima", "Osaka"]`.
fn rule(e: &TExpr, bound: Option<(usize, &TExpr)>, capture: &dyn Fn(usize) -> i64) -> Option<Rule> {
    Some(match &e.kind {
        TKind::And(a, b) => {
            // `b` only gets the rows for which `a` is true.
            let right = if is_calm(a) { rule(b, bound, capture) } else { None };
            let all: Vec<Rule> = rule(a, bound, capture).into_iter().chain(right).collect();
            if all.is_empty() {
                return None;
            }
            Rule::All(all)
        }
        TKind::Or(a, b) => Rule::Any(vec![rule(a, bound, capture)?, rule(b, bound, capture)?]),
        TKind::Bind(slot, a, b) => rule(b, Some((*slot, a)), capture)?,
        TKind::Compare(op, a, b) => {
            let base = base_of(a)?;
            let (left, right) = (side(a, bound, capture)?, side(b, bound, capture)?);
            let (column, from, op, value) = match (left, right) {
                (Side::Column(c, from), Side::Value(v)) => (c, from, *op, v),
                (Side::Value(v), Side::Column(c, from)) => {
                    let turned = match op {
                        Op::Lt => Op::Gt,
                        Op::Le => Op::Ge,
                        Op::Gt => Op::Lt,
                        Op::Ge => Op::Le,
                        op => *op,
                    };
                    (c, from, turned, v)
                }
                _ => return None,
            };
            if !matches!(op, Op::Eq | Op::Lt | Op::Le | Op::Gt | Op::Ge) {
                return None;
            }
            Rule::Compare { column, from, base, op, value }
        }
        _ => return None,
    })
}

fn base_of(e: &TExpr) -> Option<Base> {
    match e.ty {
        Type::Value(ty) => Some(ty.base),
        _ => None,
    }
}

fn side(e: &TExpr, bound: Option<(usize, &TExpr)>, capture: &dyn Fn(usize) -> i64) -> Option<Side> {
    Some(match &e.kind {
        TKind::Const(v) => Side::Value(*v),
        TKind::Capture(i) => Side::Value(capture(*i)),
        TKind::Column(Source::Input(i)) => Side::Column(*i, base_of(e)?),
        TKind::Local(slot) => match bound {
            Some((s, a)) if s == *slot => side(a, None, capture)?,
            _ => return None,
        },
        TKind::Neg(a) => match (side(a, bound, capture)?, base_of(e)?) {
            (Side::Value(v), Base::Int) => Side::Value(v.checked_neg()?),
            (Side::Value(v), Base::Float) => {
                Side::Value((-f64::from_bits(v as u64)).to_bits() as i64)
            }
            _ => return None,
        },
        TKind::ToFloat(a) | TKind::ToTime(a) => match side(a, bound, capture)? {
            Side::Value(v) => Side::Value(lift(v, base_of(a)?, base_of(e)?)),
            column => column,
        },
        _ => return None,
    })
}

/// Whether nothing in it can stop the script or print.
fn is_calm(e: &TExpr) -> bool {
    match &e.kind {
        TKind::Const(_) | TKind::Local(_) | TKind::Capture(_) | TKind::Column(_) => true,
        TKind::Not(a) | TKind::ToFloat(a) | TKind::ToTime(a) | TKind::IsMissing(a, _) => is_calm(a),
        TKind::Neg(a) => base_of(e) == Some(Base::Float) && is_calm(a),
        TKind::Arith(Op::Add | Op::Sub | Op::Mul, a, b) => {
            base_of(e) == Some(Base::Float) && is_calm(a) && is_calm(b)
        }
        TKind::And(a, b)
        | TKind::Or(a, b)
        | TKind::Compare(_, a, b)
        | TKind::Default(a, b)
        | TKind::Bind(_, a, b) => is_calm(a) && is_calm(b),
        _ => false,
    }
}
