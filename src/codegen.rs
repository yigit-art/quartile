//! Turns the typed program into machine code with Cranelift.
use crate::ast::Op;
use crate::cell;
use crate::date;
use crate::engine::{KernelFn, is_written};
use crate::ir::*;
use crate::pairs::{self, Pair};
use crate::runtime;
use crate::types::*;
use cranelift::codegen::Context;
use cranelift::codegen::inline::{Inline, InlineCommand};
use cranelift::codegen::ir::{
    self, BlockArg, ExternalName, FuncRef, MemFlagsData, Opcode, UserFuncName,
};
use cranelift::prelude::*;
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{FuncId, Module as _};
use std::borrow::Cow;
use std::collections::HashMap;

pub type TopFn = extern "C" fn(&mut crate::engine::Engine);

pub struct Compiled {
    pub main: TopFn,
    pub tests: Vec<TopFn>,
    pub kernels: Vec<Vec<KernelFn>>,
    /// Owns the machine code; must outlive every function above.
    _code: JITModule,
}

fn clif(ty: Ty) -> Type_ {
    if ty.base == Base::Float { types::F64 } else { types::I64 }
}
type Type_ = cranelift::prelude::Type;
use crate::ir::Type as Kind;

/// A function of the script.
#[derive(Clone, Copy)]
struct Callee {
    id: FuncId,
    /// Whether it takes the engine, too, as its first argument.
    on_tables: bool,
    /// Whether it can call itself, and takes the depth as its last argument.
    deep: bool,
}

struct Unit {
    id: FuncId,
    func: ir::Function,
    /// User functions it calls directly.
    calls: Vec<usize>,
}

/// With `stoppable`, loops look at every turn whether someone wants them to end.
pub fn compile(m: &Module, stoppable: bool) -> Compiled {
    let mut flags = settings::builder();
    flags.set("opt_level", "speed").unwrap();
    flags.set("use_colocated_libcalls", "false").unwrap();
    flags.set("is_pic", "false").unwrap();
    let isa = cranelift_native::builder()
        .expect("this processor is not supported")
        .finish(settings::Flags::new(flags))
        .unwrap();
    let builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
    let mut module = JITModule::new(builder);
    let mut builder_ctx = FunctionBuilderContext::new();

    // Functions that can call themselves count how deep they are. Which ones they are is only
    // known when the code of all is there, so if there are any, it is made again.
    let mut deep = vec![false; m.funcs.len()];
    let (ids, mut units, inlinable) = loop {
        let (ids, units) = functions(&mut module, &mut builder_ctx, m, &deep, stoppable);
        // A function can be inlined unless it is part of a recursive cycle.
        let mut inlinable = vec![false; ids.len()];
        while let Some(i) =
            (0..ids.len()).find(|i| !inlinable[*i] && units[*i].calls.iter().all(|c| inlinable[*c]))
        {
            inlinable[i] = true;
        }
        let found: Vec<bool> = inlinable.iter().map(|i| !i).collect();
        if found == deep {
            break (ids, units, inlinable);
        }
        deep = found;
    };
    let mut tops = Vec::new();
    for body in std::iter::once(&m.main).chain(m.tests.iter().map(|t| &t.1)) {
        let mut sig = module.make_signature();
        sig.params.push(AbiParam::new(types::I64));
        units.push(build(&mut module, &mut builder_ctx, &ids, None, Some(sig), stoppable, |g| {
            g.engine = Some(g.params[0]);
            g.block(body);
            g.b.ins().return_(&[]);
        }));
        tops.push(units.last().unwrap().id);
    }
    let mut kernels = Vec::new();
    for plan in &m.plans {
        let mut of_plan = Vec::new();
        for step in &plan.steps {
            if let PlanStep::Kernel(k) = step {
                let mut sig = module.make_signature();
                sig.params = vec![AbiParam::new(types::I64); 6];
                sig.returns = vec![AbiParam::new(types::I64)];
                units.push(build(
                    &mut module,
                    &mut builder_ctx,
                    &ids,
                    None,
                    Some(sig),
                    stoppable,
                    |g| g.kernel(k),
                ));
                of_plan.push(units.last().unwrap().id);
            }
        }
        kernels.push(of_plan);
    }

    let mut bodies = HashMap::new();
    for i in (0..ids.len()).filter(|i| inlinable[*i] && !m.funcs[*i].on_tables) {
        let ctx = Context::for_function(units[i].func.clone());
        if ctx.func.dfg.num_insts() <= 400 {
            bodies.insert(ids[i].id.as_u32(), ctx.func);
        }
    }

    for unit in units {
        let mut ctx = Context::for_function(unit.func);
        ctx.inline(Inliner { bodies: &bodies, budget: 200 }).unwrap();
        if let Err(e) = module.define_function(unit.id, &mut ctx) {
            panic!("internal compiler error: {e:?}\n{}", ctx.func);
        }
    }
    module.finalize_definitions().unwrap();

    let top = |id: &FuncId| -> TopFn {
        // SAFETY: these functions were built with this signature above.
        unsafe { std::mem::transmute(module.get_finalized_function(*id)) }
    };
    Compiled {
        main: top(&tops[0]),
        tests: tops[1..].iter().map(top).collect(),
        kernels: kernels
            .iter()
            .map(|ids| {
                ids.iter()
                    // SAFETY: as above.
                    .map(|id| unsafe { std::mem::transmute(module.get_finalized_function(*id)) })
                    .collect()
            })
            .collect(),
        _code: module,
    }
}

/// Declares all functions of the script, and builds their code.
fn functions(
    module: &mut JITModule,
    builder_ctx: &mut FunctionBuilderContext,
    m: &Module,
    deep: &[bool],
    stoppable: bool,
) -> (Vec<Callee>, Vec<Unit>) {
    let mut ids = Vec::new();
    for (f, deep) in m.funcs.iter().zip(deep) {
        let mut sig = module.make_signature();
        if f.on_tables {
            sig.params.push(AbiParam::new(types::I64));
        }
        sig.params.extend(f.params.iter().map(|(_, ty)| AbiParam::new(clif(*ty))));
        if *deep {
            sig.params.push(AbiParam::new(types::I64));
        }
        sig.returns.extend(f.ret.map(|ty| AbiParam::new(clif(ty))));
        let id = module.declare_anonymous_function(&sig).unwrap();
        ids.push(Callee { id, on_tables: f.on_tables, deep: *deep });
    }
    let units = m.funcs.iter().enumerate().map(|(i, f)| {
        build(module, builder_ctx, &ids, Some(ids[i].id), None, stoppable, |g| {
            if f.on_tables {
                g.engine = Some(g.params.remove(0));
            }
            if deep[i] {
                g.depth = g.params.pop();
            }
            for (n, (slot, ty)) in f.params.iter().enumerate() {
                let v = g.params[n];
                g.set(*slot, clif(*ty), v);
            }
            let result = g.block(&f.body);
            let result: Vec<Value> = match (result, f.ret) {
                (Some(v), _) => vec![v],
                (None, Some(ty)) => vec![g.zero(ty)],
                (None, None) => vec![],
            };
            g.b.ins().return_(&result);
        })
    });
    let units = units.collect();
    (ids, units)
}

struct Inliner<'a> {
    bodies: &'a HashMap<u32, ir::Function>,
    budget: usize,
}

impl Inline for Inliner<'_> {
    fn inline(
        &mut self,
        caller: &ir::Function,
        _: ir::Inst,
        op: Opcode,
        callee: FuncRef,
        _: &[Value],
    ) -> InlineCommand<'_> {
        if op == Opcode::Call
            && self.budget > 0
            && let ExternalName::User(name) = caller.dfg.ext_funcs[callee].name
            && let Some(body) = self.bodies.get(&caller.params.user_named_funcs()[name].index)
        {
            self.budget -= 1;
            return InlineCommand::Inline { callee: Cow::Borrowed(body), visit_callee: true };
        }
        InlineCommand::KeepCall
    }
}

/// Builds the code of one function: `id` if it is declared, a new one otherwise.
fn build(
    module: &mut JITModule,
    builder_ctx: &mut FunctionBuilderContext,
    ids: &[Callee],
    id: Option<FuncId>,
    sig: Option<Signature>,
    stoppable: bool,
    body: impl FnOnce(&mut Gen),
) -> Unit {
    let id =
        id.unwrap_or_else(|| module.declare_anonymous_function(sig.as_ref().unwrap()).unwrap());
    let sig = module.declarations().get_function_decl(id).signature.clone();
    let mut func = ir::Function::with_name_signature(UserFuncName::user(0, id.as_u32()), sig);
    let mut b = FunctionBuilder::new(&mut func, builder_ctx);
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    let params = b.block_params(entry).to_vec();
    let mut g = Gen {
        b,
        module,
        ids,
        params,
        vars: HashMap::new(),
        loops: Vec::new(),
        engine: None,
        depth: None,
        row: None,
        calls: Vec::new(),
        stoppable,
    };
    body(&mut g);
    g.b.seal_all_blocks();
    let calls = std::mem::take(&mut g.calls);
    g.b.finalize(module.target_config());
    Unit { id, func, calls }
}

/// Where the values of the current row are, inside a kernel.
struct Row {
    index: Variable,
    inputs: Vec<Value>,
    schema_derived: HashMap<usize, Variable>,
    captures: Value,
}

pub struct Gen<'a, 'b> {
    pub b: FunctionBuilder<'b>,
    module: &'a mut JITModule,
    /// All functions.
    ids: &'a [Callee],
    params: Vec<Value>,
    vars: HashMap<usize, Variable>,
    /// The blocks that `break` and `continue` go to.
    loops: Vec<(Block, Block)>,
    engine: Option<Value>,
    /// How many calls of functions like this one are open, in functions that can call themselves.
    depth: Option<Value>,
    row: Option<Row>,
    calls: Vec<usize>,
    stoppable: bool,
}

/// Memory that is valid and does not change while the function runs.
fn fixed() -> MemFlagsData {
    MemFlagsData::trusted().with_readonly(true).with_can_move(true)
}

pub fn float_cc(op: Op) -> FloatCC {
    match op {
        Op::Eq => FloatCC::Equal,
        Op::Ne => FloatCC::NotEqual,
        Op::Lt => FloatCC::LessThan,
        Op::Le => FloatCC::LessThanOrEqual,
        Op::Gt => FloatCC::GreaterThan,
        _ => FloatCC::GreaterThanOrEqual,
    }
}

pub fn int_cc(op: Op) -> IntCC {
    match op {
        Op::Eq => IntCC::Equal,
        Op::Ne => IntCC::NotEqual,
        Op::Lt => IntCC::SignedLessThan,
        Op::Le => IntCC::SignedLessThanOrEqual,
        Op::Gt => IntCC::SignedGreaterThan,
        _ => IntCC::SignedGreaterThanOrEqual,
    }
}

/// Whether a result can be the lowest number of 64 bits, which stands for a missing value and so is
/// out of range. `a` and `b` themselves are never that low.
pub fn can_be_lowest(op: Op, a: &TExpr, b: &TExpr) -> bool {
    let known = |e: &TExpr| if let TKind::Const(v) = e.kind { Some(v) } else { None };
    let (x, y) = (known(a), known(b));
    match op {
        Op::Add => x.or(y).is_none_or(|v| v < 0),
        Op::Sub => x.is_none_or(|v| v < 0) && y.is_none_or(|v| v > 0),
        _ => {
            let halves = |v: i64| v.unsigned_abs().is_power_of_two() && v.unsigned_abs() > 1;
            x.or(y).is_none_or(halves)
        }
    }
}

/// Whether an expression of a row takes a few instructions and cannot fail, so
/// that it may run when its value is not needed.
fn is_simple(e: &TExpr) -> bool {
    match &e.kind {
        TKind::Const(_) | TKind::Capture(_) | TKind::Column(_) | TKind::Local(_) => true,
        TKind::Not(a) | TKind::ToFloat(a) | TKind::ToTime(a) | TKind::IsMissing(a, _) => {
            is_simple(a)
        }
        TKind::Neg(a) => Gen::ty_of(e).base == Base::Float && is_simple(a),
        TKind::Arith(Op::Add | Op::Sub | Op::Mul, a, b) => {
            Gen::ty_of(e).base == Base::Float && is_simple(a) && is_simple(b)
        }
        TKind::Compare(op, a, b) => {
            (Gen::ty_of(a).base != Base::Str || matches!(op, Op::Eq | Op::Ne))
                && is_simple(a)
                && is_simple(b)
        }
        TKind::And(a, b) | TKind::Or(a, b) | TKind::Default(a, b) => is_simple(a) && is_simple(b),
        _ => false,
    }
}

impl Gen<'_, '_> {
    fn int(&mut self, v: i64) -> Value {
        self.b.ins().iconst(types::I64, v)
    }

    fn zero(&mut self, ty: Ty) -> Value {
        if ty.base == Base::Float { self.b.ins().f64const(0.0) } else { self.int(0) }
    }

    fn set(&mut self, slot: usize, ty: Type_, v: Value) {
        let var = *self.vars.entry(slot).or_insert_with(|| self.b.declare_var(ty));
        self.b.def_var(var, v);
    }

    fn call_rust(&mut self, address: usize, args: &[Value], ret: Option<Type_>) -> Option<Value> {
        let mut sig = self.module.make_signature();
        for a in args {
            sig.params.push(AbiParam::new(self.b.func.dfg.value_type(*a)));
        }
        sig.returns.extend(ret.map(AbiParam::new));
        let sig = self.b.import_signature(sig);
        let f = self.int(address as i64);
        let call = self.b.ins().call_indirect(sig, f, args);
        self.b.inst_results(call).first().copied()
    }

    /// Ends the program with an error if `bad` is not zero.
    fn fail_if(&mut self, bad: Value, what: i64, line: usize) {
        let (stop, go) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(stop);
        self.b.ins().brif(bad, stop, &[], go, &[]);
        self.b.switch_to_block(stop);
        let args = [self.int(what), self.int(line as i64)];
        self.call_rust(runtime::fail as *const () as usize, &args, None);
        self.b.ins().trap(TrapCode::unwrap_user(1));
        self.b.switch_to_block(go);
    }

    fn look_for_stop(&mut self) {
        if !self.stoppable {
            return;
        }
        let flag = self.int(cell::STOP.as_ptr() as i64);
        let flag = self.b.ins().load(types::I8, MemFlagsData::trusted(), flag, 0);
        let (stop, go) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(stop);
        self.b.ins().brif(flag, stop, &[], go, &[]);
        self.b.switch_to_block(stop);
        self.call_rust(cell::stopped as *const () as usize, &[], None);
        self.b.ins().jump(go, &[]);
        self.b.switch_to_block(go);
    }

    fn block(&mut self, block: &TBlock) -> Option<Value> {
        for s in &block.stmts {
            self.stmt(s);
        }
        block.tail.as_ref().map(|e| self.value(e))
    }

    /// Code after a jump is never reached, but still needs a block to be in.
    fn dead_code(&mut self) {
        let dead = self.b.create_block();
        self.b.switch_to_block(dead);
    }

    fn stmt(&mut self, s: &TStmt) {
        match s {
            TStmt::Set(slot, e) => {
                let v = self.value(e);
                let ty = self.b.func.dfg.value_type(v);
                self.set(*slot, ty, v);
            }
            TStmt::Expr(e) => {
                self.expr(e);
            }
            TStmt::Keep(e) => {
                let mut v = self.value(e);
                if self.b.func.dfg.value_type(v) == types::F64 {
                    v = self.bits(v);
                }
                let args = [self.engine.unwrap(), v];
                self.call_rust(runtime::keep as *const () as usize, &args, None);
            }
            TStmt::While(cond, body) => {
                let (head, inside, after) =
                    (self.b.create_block(), self.b.create_block(), self.b.create_block());
                self.b.ins().jump(head, &[]);
                self.b.switch_to_block(head);
                let c = self.value(cond);
                self.b.ins().brif(c, inside, &[], after, &[]);
                self.b.switch_to_block(inside);
                self.look_for_stop();
                self.loops.push((after, head));
                self.block(body);
                self.loops.pop();
                self.b.ins().jump(head, &[]);
                self.b.switch_to_block(after);
            }
            TStmt::For { var, limit, from, to, body } => {
                let start = self.value(from);
                let end = self.value(to);
                self.set(*var, types::I64, start);
                self.set(*limit, types::I64, end);
                let [head, inside, step, after] = std::array::from_fn(|_| self.b.create_block());
                self.b.ins().jump(head, &[]);
                self.b.switch_to_block(head);
                let (i, n) = (self.b.use_var(self.vars[var]), self.b.use_var(self.vars[limit]));
                let c = self.b.ins().icmp(IntCC::SignedLessThan, i, n);
                self.b.ins().brif(c, inside, &[], after, &[]);
                self.b.switch_to_block(inside);
                self.look_for_stop();
                self.loops.push((after, step));
                self.block(body);
                self.loops.pop();
                self.b.ins().jump(step, &[]);
                self.b.switch_to_block(step);
                let i = self.b.use_var(self.vars[var]);
                let next = self.b.ins().iadd_imm_s(i, 1);
                self.set(*var, types::I64, next);
                self.b.ins().jump(head, &[]);
                self.b.switch_to_block(after);
            }
            TStmt::Break | TStmt::Continue => {
                let (after, next) = *self.loops.last().unwrap();
                self.b.ins().jump(if matches!(s, TStmt::Break) { after } else { next }, &[]);
                self.dead_code();
            }
            TStmt::Return(e) => {
                let v: Vec<Value> = e.iter().map(|e| self.value(e)).collect();
                self.b.ins().return_(&v);
                self.dead_code();
            }
            TStmt::Assert(e, line) => {
                let ok = self.value(e);
                let (bad, go) = (self.b.create_block(), self.b.create_block());
                self.b.ins().brif(ok, go, &[], bad, &[]);
                self.b.switch_to_block(bad);
                let args = [self.engine.unwrap(), self.int(*line as i64)];
                self.call_rust(runtime::assert_failed as *const () as usize, &args, None);
                self.b.ins().return_(&[]);
                self.b.switch_to_block(go);
            }
        }
    }

    fn value(&mut self, e: &TExpr) -> Value {
        self.expr(e).expect("the checker only lets values through")
    }

    fn values(&mut self, list: &[TExpr]) -> Vec<Value> {
        list.iter().map(|e| self.value(e)).collect()
    }

    fn is_missing(&mut self, v: Value) -> Value {
        if self.b.func.dfg.value_type(v) == types::F64 {
            self.b.ins().fcmp(FloatCC::Unordered, v, v)
        } else {
            self.b.ins().icmp_imm_s(IntCC::Equal, v, MISSING)
        }
    }

    /// Comparisons give a byte; bools are stored in 8 bytes.
    fn wide(&mut self, v: Value) -> Value {
        self.b.ins().uextend(types::I64, v)
    }

    /// Evaluates one of two branches into a single value.
    fn choose(
        &mut self,
        cond: Value,
        ty: Type_,
        then: impl FnOnce(&mut Self) -> Value,
        other: impl FnOnce(&mut Self) -> Value,
    ) -> Value {
        let [a, b, end] = std::array::from_fn(|_| self.b.create_block());
        let out = self.b.append_block_param(end, ty);
        self.b.ins().brif(cond, a, &[], b, &[]);
        self.b.switch_to_block(a);
        let v = then(self);
        self.b.ins().jump(end, &[BlockArg::Value(v)]);
        self.b.switch_to_block(b);
        let v = other(self);
        self.b.ins().jump(end, &[BlockArg::Value(v)]);
        self.b.switch_to_block(end);
        out
    }

    pub fn ty_of(e: &TExpr) -> Ty {
        match e.ty {
            Kind::Value(t) => t,
            _ => INT,
        }
    }

    fn expr(&mut self, e: &TExpr) -> Option<Value> {
        let ty = Self::ty_of(e);
        Some(match &e.kind {
            TKind::Const(v) if ty.base == Base::Float => {
                self.b.ins().f64const(f64::from_bits(*v as u64))
            }
            TKind::Const(v) => self.int(*v),
            TKind::Local(slot) => self.b.use_var(self.vars[slot]),
            TKind::Bind(slot, input, body) => {
                let v = self.value(input);
                self.set(*slot, clif(Self::ty_of(input)), v);
                return self.expr(body);
            }
            TKind::Capture(i) => {
                let at = self.row.as_ref().unwrap().captures;
                self.b.ins().load(clif(ty), fixed(), at, (*i * 8) as i32)
            }
            TKind::Column(source) => self.column(*source, clif(ty)),
            TKind::Neg(a) => {
                let v = self.value(a);
                if ty.base == Base::Float {
                    self.b.ins().fneg(v)
                } else {
                    let zero = self.int(0);
                    self.int_op(Op::Sub, zero, v, e.line)
                }
            }
            TKind::Not(a) => {
                let v = self.value(a);
                self.b.ins().bxor_imm_s(v, 1)
            }
            TKind::ToTime(a) => {
                let v = self.value(a);
                let time = self.b.ins().imul_imm_s(v, date::DAY);
                if Self::ty_of(a).maybe {
                    let missing = self.is_missing(v);
                    self.b.ins().select(missing, v, time)
                } else {
                    time
                }
            }
            TKind::ToFloat(a) => {
                let v = self.value(a);
                let f = self.b.ins().fcvt_from_sint(types::F64, v);
                if Self::ty_of(a).maybe {
                    let missing = self.is_missing(v);
                    let nan = self.b.ins().f64const(f64::NAN);
                    self.b.ins().select(missing, nan, f)
                } else {
                    f
                }
            }
            TKind::Arith(op, a, b) => {
                let (x, y) = (self.value(a), self.value(b));
                match ty.base {
                    Base::Str => self.call_rust(
                        runtime::concat as *const () as usize,
                        &[x, y],
                        Some(types::I64),
                    )?,
                    Base::Float => self.float_op(*op, x, y, b, e.line),
                    _ if matches!(op, Op::IntDiv | Op::Rem) => self.int_div(*op, x, y, b, e.line),
                    _ => {
                        let v = self.int_op(*op, x, y, e.line);
                        if can_be_lowest(*op, a, b) {
                            // Only the lowest number cannot get lower. This is the fastest test.
                            let one = self.int(1);
                            let (_, lowest) = self.b.ins().ssub_overflow(v, one);
                            self.fail_if(lowest, runtime::OVERFLOW, e.line);
                        }
                        v
                    }
                }
            }
            TKind::MoveDate(op, a, b) => {
                let (x, y) = (self.value(a), self.value(b));
                let v = self.int_op(*op, x, y, e.line);
                let (first, last) = date::ends(ty.base);
                let from_first = self.b.ins().iadd_imm_s(v, -first);
                let length = last - first;
                let bad = self.b.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, from_first, length);
                self.fail_if(bad, runtime::NO_SUCH_DATE, e.line);
                v
            }
            TKind::Compare(op, a, b) => {
                let base = Self::ty_of(a).base;
                let (mut x, mut y) = (self.value(a), self.value(b));
                if base == Base::Float {
                    let c = self.b.ins().fcmp(float_cc(*op), x, y);
                    return Some(self.wide(c));
                }
                // Equal texts have equal numbers, but the order needs a look.
                if base == Base::Str && !matches!(op, Op::Eq | Op::Ne) {
                    x = self.call_rust(
                        runtime::compare as *const () as usize,
                        &[x, y],
                        Some(types::I64),
                    )?;
                    y = self.int(0);
                }
                let c = self.b.ins().icmp(int_cc(*op), x, y);
                self.wide(c)
            }
            TKind::And(a, b) if is_simple(b) => {
                let (x, y) = (self.value(a), self.value(b));
                self.b.ins().band(x, y)
            }
            TKind::Or(a, b) if is_simple(b) => {
                let (x, y) = (self.value(a), self.value(b));
                self.b.ins().bor(x, y)
            }
            TKind::And(a, b) => {
                let x = self.value(a);
                self.choose(x, types::I64, |g| g.value(b), |g| g.int(0))
            }
            TKind::Or(a, b) => {
                let x = self.value(a);
                self.choose(x, types::I64, |g| g.int(1), |g| g.value(b))
            }
            TKind::Default(a, b) => {
                let x = self.value(a);
                let missing = self.is_missing(x);
                if is_simple(b) {
                    let y = self.value(b);
                    self.b.ins().select(missing, y, x)
                } else {
                    self.choose(missing, clif(ty), |g| g.value(b), |_| x)
                }
            }
            TKind::IsMissing(a, not) => {
                // A float can also be missing because a calculation has no answer.
                let ty = Self::ty_of(a);
                let known = !ty.maybe && ty.base != Base::Float;
                let v = self.value(a);
                if known {
                    return Some(self.int(*not as i64));
                }
                let m = self.is_missing(v);
                let m = self.wide(m);
                if *not { self.b.ins().bxor_imm_s(m, 1) } else { m }
            }
            TKind::Call(id, args) => {
                let mut args = self.values(args);
                let Callee { id: callee, on_tables, deep } = self.ids[*id];
                if on_tables {
                    args.insert(0, self.engine.unwrap());
                }
                if deep {
                    let depth = match self.depth {
                        None => self.int(1),
                        Some(d) => {
                            let d = self.b.ins().iadd_imm_s(d, 1);
                            let bad = self.b.ins().icmp_imm_s(
                                IntCC::SignedGreaterThan,
                                d,
                                runtime::DEEPEST,
                            );
                            self.fail_if(bad, runtime::TOO_DEEP, e.line);
                            d
                        }
                    };
                    args.push(depth);
                }
                self.calls.push(*id);
                let f = self.module.declare_func_in_func(callee, self.b.func);
                let call = self.b.ins().call(f, &args);
                return self.b.inst_results(call).first().copied();
            }
            TKind::Builtin(f, args) => {
                let mut args = self.values(args);
                let float = ty.base == Base::Float;
                match f.name {
                    // One instruction instead of a call.
                    "sqrt" => self.b.ins().sqrt(args[0]),
                    "abs" if float => self.b.ins().fabs(args[0]),
                    _ => {
                        let (enter, target) = f.code.address();
                        args.insert(0, self.int(target as i64));
                        self.call_rust(enter, &args, Some(clif(ty)))?
                    }
                }
            }
            TKind::Print(args) => {
                let vs = self.values(args);
                for (i, (a, v)) in args.iter().zip(&vs).enumerate() {
                    let base = Self::ty_of(a).base;
                    let raw = if base == Base::Float { self.bits(*v) } else { *v };
                    let list = [self.int(base as i64), raw, self.int((i + 1 == vs.len()) as i64)];
                    self.call_rust(runtime::print as *const () as usize, &list, None);
                }
                if args.is_empty() {
                    self.call_rust(runtime::print_line as *const () as usize, &[], None);
                }
                return None;
            }
            TKind::If(cond, then, other) => {
                let c = self.value(cond);
                let has_value = matches!(e.ty, Kind::Value(_) | Kind::Table(_));
                if has_value {
                    let other = other.as_ref().unwrap();
                    let branch = |b: &TBlock, g: &mut Self| match g.block(b) {
                        Some(v) => v,
                        None => g.zero(ty),
                    };
                    return Some(self.choose(
                        c,
                        clif(ty),
                        |g| branch(then, g),
                        |g| branch(other, g),
                    ));
                }
                let [a, b, end] = std::array::from_fn(|_| self.b.create_block());
                self.b.ins().brif(c, a, &[], b, &[]);
                self.b.switch_to_block(a);
                self.block(then);
                self.b.ins().jump(end, &[]);
                self.b.switch_to_block(b);
                if let Some(other) = other {
                    self.block(other);
                }
                self.b.ins().jump(end, &[]);
                self.b.switch_to_block(end);
                return None;
            }
            TKind::ConstTable(id) => {
                let args = [self.engine.unwrap(), self.int(*id as i64)];
                self.call_rust(runtime::const_table as *const () as usize, &args, Some(types::I64))?
            }
            TKind::Run { plan, source, captures } => {
                let source = self.value(source);
                let values = self.values(captures);
                let size = (values.len().max(1) * 8) as u32;
                let slot = self.b.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    size,
                    3,
                ));
                for (i, v) in values.iter().enumerate() {
                    self.b.ins().stack_store(types::I64, *v, slot, (i * 8) as i32);
                }
                let at = self.b.ins().stack_addr(types::I64, slot, 0);
                let args = [self.engine.unwrap(), self.int(*plan as i64), source, at];
                let raw = self.call_rust(
                    runtime::run_plan as *const () as usize,
                    &args,
                    Some(types::I64),
                )?;
                if ty.base == Base::Float {
                    self.b.ins().bitcast(types::F64, MemFlagsData::new(), raw)
                } else {
                    raw
                }
            }
        })
    }

    fn bits(&mut self, v: Value) -> Value {
        self.b.ins().bitcast(types::I64, MemFlagsData::new(), v)
    }

    fn int_op(&mut self, op: Op, x: Value, y: Value, line: usize) -> Value {
        let (v, overflow) = match op {
            Op::Add => self.b.ins().sadd_overflow(x, y),
            Op::Sub => self.b.ins().ssub_overflow(x, y),
            _ => self.b.ins().smul_overflow(x, y),
        };
        self.fail_if(overflow, runtime::OVERFLOW, line);
        v
    }

    /// Rounds down, and the remainder has the sign of the divisor, so that
    /// `a // b * b + a % b == a` and `a % 7` is never negative.
    fn int_div(&mut self, op: Op, x: Value, y: Value, divisor: &TExpr, line: usize) -> Value {
        let known = if let TKind::Const(v) = divisor.kind { Some(v) } else { None };
        if known.is_none_or(|v| v == 0) {
            let zero = self.b.ins().icmp_imm_s(IntCC::Equal, y, 0);
            self.fail_if(zero, runtime::DIVIDED_BY_ZERO, line);
        }
        if known.is_none_or(|v| v == -1) {
            let lowest = self.b.ins().icmp_imm_s(IntCC::Equal, x, i64::MIN);
            let minus = self.b.ins().icmp_imm_s(IntCC::Equal, y, -1);
            let both = self.b.ins().band(lowest, minus);
            self.fail_if(both, runtime::OVERFLOW, line);
        }
        let q = self.b.ins().sdiv(x, y);
        let back = self.b.ins().imul(q, y);
        let r = self.b.ins().isub(x, back);
        let inexact = self.b.ins().icmp_imm_s(IntCC::NotEqual, r, 0);
        let signs = self.b.ins().bxor(r, y);
        let differ = self.b.ins().icmp_imm_s(IntCC::SignedLessThan, signs, 0);
        let adjust = self.b.ins().band(inexact, differ);
        let (plain, fixed) = if op == Op::IntDiv {
            (q, self.b.ins().iadd_imm_s(q, -1))
        } else {
            (r, self.b.ins().iadd(r, y))
        };
        self.b.ins().select(adjust, fixed, plain)
    }

    fn float_op(&mut self, op: Op, x: Value, y: Value, divisor: &TExpr, line: usize) -> Value {
        if matches!(op, Op::Div | Op::Rem) {
            let known = match &divisor.kind {
                TKind::Const(v) => f64::from_bits(*v as u64) != 0.0,
                TKind::ToFloat(e) => matches!(e.kind, TKind::Const(v) if v != 0),
                _ => false,
            };
            if !known {
                let zero = self.b.ins().f64const(0.0);
                let bad = self.b.ins().fcmp(FloatCC::Equal, y, zero);
                self.fail_if(bad, runtime::DIVIDED_BY_ZERO, line);
            }
        }
        match op {
            Op::Add => self.b.ins().fadd(x, y),
            Op::Sub => self.b.ins().fsub(x, y),
            Op::Mul => self.b.ins().fmul(x, y),
            Op::Div => self.b.ins().fdiv(x, y),
            _ => self
                .call_rust(runtime::remainder as *const () as usize, &[x, y], Some(types::F64))
                .unwrap(),
        }
    }

    fn column(&mut self, source: Source, ty: Type_) -> Value {
        let row = self.row.as_ref().unwrap();
        match source {
            Source::Derived(i) => self.b.use_var(row.schema_derived[&i]),
            Source::Unused => unreachable!(),
            Source::Input(i) => {
                let (base, index) = (row.inputs[i], row.index);
                let at = self.b.use_var(index);
                let offset = self.b.ins().ishl_imm_s(at, 3);
                let address = self.b.ins().iadd(base, offset);
                self.b.ins().load(ty, fixed(), address, 0)
            }
        }
    }

    /// One loop over rows `start..end` that runs every stage on each row.
    fn kernel(&mut self, k: &Kernel) {
        let [inputs, start, end, outputs, captures, passed] = self.params[..] else {
            unreachable!()
        };
        let inputs: Vec<Value> = (0..k.inputs)
            .map(|i| self.b.ins().load(types::I64, fixed(), inputs, (i * 8) as i32))
            .collect();
        let written: Vec<usize> =
            (0..k.outputs.len()).filter(|i| is_written(k, k.outputs[*i])).collect();
        let targets: Vec<Value> = written
            .iter()
            .map(|i| self.b.ins().load(types::I64, fixed(), outputs, (*i * 8) as i32))
            .collect();
        let zero = self.int(0);
        let index = self.b.declare_var(types::I64);
        self.b.def_var(index, start);
        let count = self.b.declare_var(types::I64);
        self.b.def_var(count, zero);
        let counters: Vec<Variable> = k
            .filters
            .iter()
            .map(|_| {
                let v = self.b.declare_var(types::I64);
                self.b.def_var(v, zero);
                v
            })
            .collect();
        let [head, body, next, done] = std::array::from_fn(|_| self.b.create_block());
        // Without pairs, the loop goes to the end. With them, it only does what they leave.
        let mut until = end;
        let mut after = done;
        if pairs::works(k) {
            let [pair, single, two, done_two] = std::array::from_fn(|_| self.b.create_block());
            let limit = self.b.append_block_param(single, types::I64);
            self.b.ins().jump(pair, &[]);
            self.b.switch_to_block(pair);
            let i = self.b.use_var(index);
            let second = self.b.ins().iadd_imm_s(i, 1);
            let both = self.b.ins().icmp(IntCC::SignedLessThan, second, end);
            self.b.ins().brif(both, two, &[], single, &[end.into()]);
            self.b.switch_to_block(two);
            let p = Pair::new(i, inputs.clone(), captures);
            let places: Vec<_> = written.iter().copied().zip(targets.iter().copied()).collect();
            self.pair(k, p, &places, (count, &counters), (done_two, single));
            self.b.switch_to_block(done_two);
            let i = self.b.ins().iadd_imm_s(i, 2);
            self.b.def_var(index, i);
            self.b.ins().jump(pair, &[]);
            self.b.switch_to_block(single);
            until = self.b.ins().smin(limit, end);
            after = self.b.create_block();
            self.b.ins().jump(head, &[]);
            self.b.switch_to_block(after);
            let i = self.b.use_var(index);
            let more = self.b.ins().icmp(IntCC::SignedLessThan, i, end);
            self.b.ins().brif(more, pair, &[], done, &[]);
        } else {
            self.b.ins().jump(head, &[]);
        }
        self.row = Some(Row { index, inputs, schema_derived: HashMap::new(), captures });
        self.b.switch_to_block(head);
        let i = self.b.use_var(index);
        let more = self.b.ins().icmp(IntCC::SignedLessThan, i, until);
        self.b.ins().brif(more, body, &[], after, &[]);
        self.b.switch_to_block(body);

        let mut counter = counters.iter();
        // Whether the row stays, if that is not decided by jumping. Jumps that
        // the processor cannot guess cost more than some work in vain.
        let mut stays: Option<Value> = None;
        for (at, stage) in k.stages.iter().enumerate() {
            match stage {
                Stage::Where(e)
                    if written.len() <= 4
                        && k.stages[at..].iter().all(|s| match s {
                            Stage::Where(e) | Stage::Derive(_, e) => is_simple(e),
                        }) =>
                {
                    let c = self.value(e);
                    let c = match stays {
                        Some(before) => self.b.ins().band(before, c),
                        None => c,
                    };
                    stays = Some(c);
                    let n = *counter.next().unwrap();
                    let v = self.b.use_var(n);
                    let v = self.b.ins().iadd(v, c);
                    self.b.def_var(n, v);
                }
                Stage::Where(e) => {
                    let c = self.value(e);
                    let go = self.b.create_block();
                    self.b.ins().brif(c, go, &[], next, &[]);
                    self.b.switch_to_block(go);
                    let n = *counter.next().unwrap();
                    let v = self.b.use_var(n);
                    let v = self.b.ins().iadd_imm_s(v, 1);
                    self.b.def_var(n, v);
                }
                Stage::Derive(slot, e) => {
                    let v = self.value(e);
                    let var = self.b.declare_var(self.b.func.dfg.value_type(v));
                    self.b.def_var(var, v);
                    self.row.as_mut().unwrap().schema_derived.insert(*slot, var);
                }
            }
        }
        let n = self.b.use_var(count);
        let offset = self.b.ins().ishl_imm_s(n, 3);
        for (i, target) in written.iter().zip(targets) {
            let v = self.column(k.outputs[*i], clif(k.schema[*i].ty));
            let at = self.b.ins().iadd(target, offset);
            self.b.ins().store(MemFlagsData::trusted(), v, at, 0);
        }
        // The next row overwrites one that does not stay.
        let n = match stays {
            Some(c) => self.b.ins().iadd(n, c),
            None => self.b.ins().iadd_imm_s(n, 1),
        };
        self.b.def_var(count, n);
        self.b.ins().jump(next, &[]);

        self.b.switch_to_block(next);
        let i = self.b.use_var(index);
        let i = self.b.ins().iadd_imm_s(i, 1);
        self.b.def_var(index, i);
        self.b.ins().jump(head, &[]);

        self.b.switch_to_block(done);
        for (i, c) in counters.iter().enumerate() {
            let v = self.b.use_var(*c);
            self.b.ins().store(MemFlagsData::trusted(), v, passed, (i * 8) as i32);
        }
        let n = self.b.use_var(count);
        self.b.ins().return_(&[n]);
    }
}
