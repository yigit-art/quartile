//! Kernels that calculate two rows with each instruction. The compiler underneath never does that
//! by itself.
//!
//! Only expressions without calls and jumps work this way; the others stay as they were. Whatever
//! is unusual, such as a number that gets too large or a division by zero, is not handled here:
//! the two rows, and some after them, go through the loop for single rows, which then does the
//! right thing, in the right order.
use crate::ast::Op;
use crate::codegen::{Gen, can_be_lowest};
use crate::date;
use crate::engine::is_written;
use crate::ir::{Kernel, Source, Stage, TBlock, TExpr, TKind};
use crate::types::{Base, MISSING, Ty};
use cranelift::prelude::*;
use std::collections::HashMap;

const INTS: Type = types::I64X2;
const FLOATS: Type = types::F64X2;

/// So many rows go through the other loop after something unusual. If there is more of it, the
/// work here is rarely in vain.
const AFTER: i64 = 64;

/// What is known while two rows are calculated. Bools have all bits set or none.
pub struct Pair {
    pub index: Value,
    pub inputs: Vec<Value>,
    pub captures: Value,
    derived: HashMap<usize, Value>,
    locals: HashMap<usize, Value>,
    /// Lanes that are set here need the other loop.
    bad: Vec<Value>,
}

pub fn works(k: &Kernel) -> bool {
    let has_vectors = cfg!(any(target_arch = "x86_64", target_arch = "aarch64"));
    let written = k.outputs.iter().filter(|o| is_written(k, **o)).count();
    // With many columns, jumping over a row that does not stay is better.
    has_vectors
        && written > 0
        && (k.filters.is_empty() || written <= 4)
        && !k.stages.is_empty()
        && k.stages.iter().all(|s| match s {
            Stage::Where(e) | Stage::Derive(_, e) => can(e),
        })
}

fn only_value(b: &TBlock) -> Option<&TExpr> {
    if b.stmts.is_empty() { b.tail.as_deref() } else { None }
}

fn can(e: &TExpr) -> bool {
    let ty = Gen::ty_of(e);
    if ty.base == Base::Bool && ty.maybe {
        return false;
    }
    match &e.kind {
        TKind::Const(_) | TKind::Local(_) | TKind::Capture(_) | TKind::Column(_) => true,
        TKind::Bind(_, a, b) | TKind::And(a, b) | TKind::Or(a, b) | TKind::Default(a, b) => {
            can(a) && can(b)
        }
        TKind::Neg(a) | TKind::Not(a) | TKind::ToFloat(a) | TKind::IsMissing(a, _) => can(a),
        TKind::Arith(op, a, b) => {
            let fine = match ty.base {
                Base::Float => matches!(op, Op::Add | Op::Sub | Op::Mul | Op::Div),
                Base::Int => matches!(op, Op::Add | Op::Sub | Op::Mul),
                _ => false,
            };
            fine && can(a) && can(b)
        }
        TKind::MoveDate(op, a, b) => matches!(op, Op::Add | Op::Sub) && can(a) && can(b),
        TKind::Compare(op, a, b) => {
            let ordered = !matches!(Gen::ty_of(a).base, Base::Str | Base::Bool);
            (ordered || matches!(op, Op::Eq | Op::Ne)) && can(a) && can(b)
        }
        TKind::Builtin(f, args) => {
            (f.name == "sqrt" || f.name == "abs" && ty.base == Base::Float) && can(&args[0])
        }
        TKind::If(c, a, Some(b)) => match (only_value(a), only_value(b)) {
            (Some(a), Some(b)) => can(c) && can(a) && can(b),
            _ => false,
        },
        _ => false,
    }
}

fn lanes(ty: Ty) -> Type {
    if ty.base == Base::Float { FLOATS } else { INTS }
}

/// Memory that is valid. Two values together may lie anywhere.
fn anywhere() -> MemFlagsData {
    MemFlagsData::new().with_notrap()
}

impl Gen<'_, '_> {
    /// Two rows of a kernel. Goes to `next` with both done, and the new number of rows that were
    /// written, or to `single` with how many rows to do there.
    pub fn pair(
        &mut self,
        k: &Kernel,
        mut p: Pair,
        targets: &[(usize, Value)],
        (count, counters): (Variable, &[Variable]),
        (next, single): (Block, Block),
    ) {
        let mut stays: Option<Value> = None;
        let mut passed = Vec::new();
        for stage in &k.stages {
            match stage {
                Stage::Where(e) => {
                    let c = self.both(&mut p, e);
                    let c = stays.map_or(c, |before| self.b.ins().band(before, c));
                    stays = Some(c);
                    passed.push(c);
                }
                Stage::Derive(slot, e) => {
                    let v = self.both(&mut p, e);
                    p.derived.insert(*slot, v);
                }
            }
        }
        // Nothing has been written until here.
        if let Some(bad) = p.bad.iter().copied().reduce(|a, b| self.b.ins().bor(a, b)) {
            let bad = self.b.ins().vany_true(bad);
            let fine = self.b.create_block();
            let some = self.b.ins().iadd_imm_s(p.index, AFTER);
            self.b.ins().brif(bad, single, &[some.into()], fine, &[]);
            self.b.switch_to_block(fine);
        }
        for (counter, c) in counters.iter().zip(passed) {
            let n = self.b.use_var(*counter);
            let (a, b) = self.each(c);
            // A lane that is set is -1.
            let n = self.b.ins().isub(n, a);
            let n = self.b.ins().isub(n, b);
            self.b.def_var(*counter, n);
        }
        let n = self.b.use_var(count);
        let places = match stays {
            Some(c) => {
                let (a, b) = self.each(c);
                let second = self.b.ins().isub(n, a);
                self.b.def_var(count, second);
                let after = self.b.ins().isub(second, b);
                self.b.def_var(count, after);
                Some(second)
            }
            None => {
                let after = self.b.ins().iadd_imm_s(n, 2);
                self.b.def_var(count, after);
                None
            }
        };
        let at = |g: &mut Self, target: Value, n: Value| {
            let offset = g.b.ins().ishl_imm_s(n, 3);
            g.b.ins().iadd(target, offset)
        };
        for (i, target) in targets {
            let v = match k.outputs[*i] {
                Source::Input(c) => self.load_both(&p, c, INTS),
                Source::Derived(slot) if k.schema[*i].ty.base == Base::Bool => {
                    let one = self.all(INTS, 1);
                    self.b.ins().band(p.derived[&slot], one)
                }
                Source::Derived(slot) => p.derived[&slot],
                Source::Unused => unreachable!(),
            };
            let first = at(self, *target, n);
            match places {
                None => {
                    self.b.ins().store(anywhere(), v, first, 0);
                }
                Some(second) => {
                    // The next one overwrites a row that does not stay.
                    let (a, b) = self.each(v);
                    self.b.ins().store(anywhere(), a, first, 0);
                    let second = at(self, *target, second);
                    self.b.ins().store(anywhere(), b, second, 0);
                }
            }
        }
        self.b.ins().jump(next, &[]);
    }

    fn each(&mut self, v: Value) -> (Value, Value) {
        (self.b.ins().extractlane(v, 0), self.b.ins().extractlane(v, 1))
    }

    fn all(&mut self, ty: Type, raw: i64) -> Value {
        let one = match ty {
            FLOATS => self.b.ins().f64const(f64::from_bits(raw as u64)),
            _ => self.b.ins().iconst(types::I64, raw),
        };
        self.b.ins().splat(ty, one)
    }

    fn load_both(&mut self, p: &Pair, input: usize, ty: Type) -> Value {
        let offset = self.b.ins().ishl_imm_s(p.index, 3);
        let at = self.b.ins().iadd(p.inputs[input], offset);
        self.b.ins().load(ty, anywhere(), at, 0)
    }

    /// One or the other for each row.
    fn either(&mut self, c: Value, a: Value, b: Value) -> Value {
        let ty = self.b.func.dfg.value_type(a);
        let little = MemFlagsData::new().with_endianness(codegen::ir::Endianness::Little);
        let c = if ty == INTS { c } else { self.b.ins().bitcast(ty, little, c) };
        self.b.ins().bitselect(c, a, b)
    }

    fn lanes_missing(&mut self, v: Value) -> Value {
        if self.b.func.dfg.value_type(v) == FLOATS {
            self.b.ins().fcmp(FloatCC::Unordered, v, v)
        } else {
            let missing = self.all(INTS, MISSING);
            self.b.ins().icmp(IntCC::Equal, v, missing)
        }
    }

    /// An overflow changes the sign in a way that cannot be.
    fn int_both(&mut self, p: &mut Pair, op: Op, x: Value, y: Value) -> Value {
        if op == Op::Mul {
            // Numbers of 32 bits are always fine.
            let half = self.all(INTS, 1 << 31);
            let (a, b) = (self.b.ins().iadd(x, half), self.b.ins().iadd(y, half));
            let both = self.b.ins().bor(a, b);
            let high = self.b.ins().ushr_imm_u(both, 32);
            p.bad.push(high);
            return self.b.ins().imul(x, y);
        }
        let (v, a, b) = if op == Op::Add {
            let v = self.b.ins().iadd(x, y);
            (v, self.b.ins().bxor(x, v), self.b.ins().bxor(y, v))
        } else {
            let v = self.b.ins().isub(x, y);
            (v, self.b.ins().bxor(x, y), self.b.ins().bxor(x, v))
        };
        let both = self.b.ins().band(a, b);
        let sign = self.b.ins().ushr_imm_u(both, 63);
        p.bad.push(sign);
        v
    }

    fn both(&mut self, p: &mut Pair, e: &TExpr) -> Value {
        let ty = Self::ty_of(e);
        let is_bool = ty.base == Base::Bool;
        match &e.kind {
            TKind::Const(v) => self.all(lanes(ty), if is_bool { -*v } else { *v }),
            TKind::Local(slot) => p.locals[slot],
            TKind::Bind(slot, input, body) => {
                let v = self.both(p, input);
                p.locals.insert(*slot, v);
                self.both(p, body)
            }
            TKind::Capture(i) => {
                let one = lanes(ty).lane_type();
                let v = self.b.ins().load(one, anywhere(), p.captures, (*i * 8) as i32);
                let v = if is_bool { self.b.ins().ineg(v) } else { v };
                self.b.ins().splat(lanes(ty), v)
            }
            TKind::Column(Source::Derived(slot)) => p.derived[slot],
            TKind::Column(Source::Input(i)) => {
                let v = self.load_both(p, *i, lanes(ty));
                if is_bool { self.b.ins().ineg(v) } else { v }
            }
            TKind::Neg(a) => {
                let v = self.both(p, a);
                if ty.base == Base::Float {
                    self.b.ins().fneg(v)
                } else {
                    let zero = self.all(INTS, 0);
                    self.int_both(p, Op::Sub, zero, v)
                }
            }
            TKind::Not(a) => {
                let v = self.both(p, a);
                self.b.ins().bnot(v)
            }
            TKind::ToFloat(a) => {
                let v = self.both(p, a);
                // The whole number lands in the low bits of a large float. That works for 52 bits.
                let half = self.all(INTS, 1 << 51);
                let from_low = self.b.ins().iadd(v, half);
                let mut large = self.b.ins().ushr_imm_u(from_low, 52);
                const LARGE: f64 = (3u64 << 51) as f64;
                let bits = self.all(INTS, LARGE.to_bits() as i64);
                let sum = self.b.ins().iadd(v, bits);
                let little = MemFlagsData::new().with_endianness(codegen::ir::Endianness::Little);
                let sum = self.b.ins().bitcast(FLOATS, little, sum);
                let less = self.all(FLOATS, LARGE.to_bits() as i64);
                let mut f = self.b.ins().fsub(sum, less);
                if Self::ty_of(a).maybe {
                    let missing = self.lanes_missing(v);
                    large = self.b.ins().band_not(large, missing);
                    let nan = self.all(FLOATS, f64::NAN.to_bits() as i64);
                    f = self.either(missing, nan, f);
                }
                p.bad.push(large);
                f
            }
            TKind::Arith(op, a, b) => {
                let (x, y) = (self.both(p, a), self.both(p, b));
                if ty.base != Base::Float {
                    let v = self.int_both(p, *op, x, y);
                    if can_be_lowest(*op, a, b) {
                        let lowest = self.lanes_missing(v);
                        p.bad.push(lowest);
                    }
                    return v;
                }
                match op {
                    Op::Add => self.b.ins().fadd(x, y),
                    Op::Sub => self.b.ins().fsub(x, y),
                    Op::Mul => self.b.ins().fmul(x, y),
                    _ => {
                        if !matches!(b.kind, TKind::Const(v) if f64::from_bits(v as u64) != 0.0) {
                            let zero = self.all(FLOATS, 0);
                            let none = self.b.ins().fcmp(FloatCC::Equal, y, zero);
                            p.bad.push(none);
                        }
                        self.b.ins().fdiv(x, y)
                    }
                }
            }
            TKind::MoveDate(op, a, b) => {
                let (x, y) = (self.both(p, a), self.both(p, b));
                let v = self.int_both(p, *op, x, y);
                let (first, last) = date::ends(ty.base);
                let (first, last) = (self.all(INTS, first), self.all(INTS, last));
                let early = self.b.ins().icmp(IntCC::SignedLessThan, v, first);
                let late = self.b.ins().icmp(IntCC::SignedGreaterThan, v, last);
                p.bad.extend([early, late]);
                v
            }
            TKind::Compare(op, a, b) => {
                let (x, y) = (self.both(p, a), self.both(p, b));
                if Self::ty_of(a).base == Base::Float {
                    self.b.ins().fcmp(crate::codegen::float_cc(*op), x, y)
                } else {
                    self.b.ins().icmp(crate::codegen::int_cc(*op), x, y)
                }
            }
            TKind::And(a, b) => {
                let (x, y) = (self.both(p, a), self.both(p, b));
                self.b.ins().band(x, y)
            }
            TKind::Or(a, b) => {
                let (x, y) = (self.both(p, a), self.both(p, b));
                self.b.ins().bor(x, y)
            }
            TKind::Default(a, b) => {
                let (x, y) = (self.both(p, a), self.both(p, b));
                let missing = self.lanes_missing(x);
                self.either(missing, y, x)
            }
            TKind::IsMissing(a, not) => {
                let of = Self::ty_of(a);
                let v = self.both(p, a);
                if !of.maybe && of.base != Base::Float {
                    return self.all(INTS, -(*not as i64));
                }
                let m = self.lanes_missing(v);
                if *not { self.b.ins().bnot(m) } else { m }
            }
            TKind::Builtin(f, args) => {
                let v = self.both(p, &args[0]);
                if f.name == "sqrt" { self.b.ins().sqrt(v) } else { self.b.ins().fabs(v) }
            }
            TKind::If(c, a, Some(b)) => {
                let c = self.both(p, c);
                let (a, b) = (only_value(a).unwrap(), only_value(b).unwrap());
                let (a, b) = (self.both(p, a), self.both(p, b));
                self.either(c, a, b)
            }
            _ => unreachable!("`can` says what there is"),
        }
    }
}

impl Pair {
    pub fn new(index: Value, inputs: Vec<Value>, captures: Value) -> Pair {
        Pair {
            index,
            inputs,
            captures,
            derived: HashMap::new(),
            locals: HashMap::new(),
            bad: Vec::new(),
        }
    }
}
