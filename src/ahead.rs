//! Several pipelines of a script on the same large file read it only once. When the first of them
//! starts, those that come later get the same batches, each on a thread of its own, and their
//! results wait until the script gets there.
//!
//! An error in one of them must not show up before its turn. The thread that finds it waits forever
//! then, and the pipeline runs again, as usual, when the script gets there.
use crate::engine::{Engine, KernelFn};
use crate::ir::*;
use crate::kept;
use crate::large::{self, Start, Stream};
use crate::loose;
use crate::parallel::STACK;
use crate::table::Table;
use crate::types::*;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// So many pipelines read along at most, as the results of all are in memory at once.
const MOST: usize = 8;

/// A pipeline that runs exactly once, in the order in which the script comes to them.
#[derive(Debug)]
pub struct Later {
    pub plan: usize,
    /// The table it works on and its captures, if they are known before the script starts. Tables
    /// are given by their number in the module.
    known: Option<(usize, Vec<i64>)>,
}

/// Finds the pipelines that run exactly once.
pub fn find(module: &Module) -> Vec<Later> {
    let mut finder = Finder {
        plans: &module.plans,
        sets: HashMap::new(),
        values: HashMap::new(),
        found: vec![],
    };
    count_sets(&module.main, &mut finder.sets);
    for stmt in &module.main.stmts {
        match stmt {
            TStmt::Set(slot, e) => {
                finder.look(e);
                if finder.sets[slot] == 1
                    && let Some(v) = finder.value(e)
                {
                    finder.values.insert(*slot, v);
                }
            }
            TStmt::Keep(e) | TStmt::Expr(e) | TStmt::Assert(e, _) => finder.look(e),
            TStmt::While(..) | TStmt::For { .. } => {}
            TStmt::Return(_) | TStmt::Break | TStmt::Continue => return finder.found,
        }
    }
    if let Some(e) = &module.main.tail {
        finder.look(e);
    }
    finder.found
}

/// How often each variable gets a value.
fn count_sets(block: &TBlock, sets: &mut HashMap<usize, usize>) {
    for stmt in &block.stmts {
        match stmt {
            TStmt::Set(slot, e) => {
                *sets.entry(*slot).or_default() += 1;
                count_in(e, sets);
            }
            TStmt::While(e, body) => {
                count_in(e, sets);
                count_sets(body, sets);
            }
            TStmt::For { body, .. } => count_sets(body, sets),
            TStmt::Return(Some(e)) | TStmt::Assert(e, _) | TStmt::Keep(e) | TStmt::Expr(e) => {
                count_in(e, sets)
            }
            TStmt::Return(None) | TStmt::Break | TStmt::Continue => {}
        }
    }
    if let Some(e) = &block.tail {
        count_in(e, sets);
    }
}

/// Only `if` has blocks.
fn count_in(e: &TExpr, sets: &mut HashMap<usize, usize>) {
    if let TKind::If(_, a, b) = &e.kind {
        count_sets(a, sets);
        b.iter().for_each(|b| count_sets(b, sets));
    }
    children(e).into_iter().for_each(|e| count_in(e, sets));
}

/// The expressions in an expression, in order, without those in the blocks of `if`.
fn children(e: &TExpr) -> Vec<&TExpr> {
    match &e.kind {
        TKind::Const(_)
        | TKind::Local(_)
        | TKind::Capture(_)
        | TKind::Column(_)
        | TKind::ConstTable(_) => vec![],
        TKind::Neg(a)
        | TKind::Not(a)
        | TKind::ToFloat(a)
        | TKind::ToTime(a)
        | TKind::IsMissing(a, _)
        | TKind::If(a, ..) => vec![a],
        TKind::Bind(_, a, b)
        | TKind::Arith(_, a, b)
        | TKind::Compare(_, a, b)
        | TKind::MoveDate(_, a, b)
        | TKind::And(a, b)
        | TKind::Or(a, b)
        | TKind::Default(a, b) => vec![a, b],
        TKind::Call(_, args) | TKind::Builtin(_, args) | TKind::Print(args) => {
            args.iter().collect()
        }
        TKind::Run { source, captures, .. } => std::iter::once(&**source).chain(captures).collect(),
    }
}

struct Finder<'a> {
    plans: &'a [Plan],
    sets: HashMap<usize, usize>,
    /// The variables that always have the same value, as far as it is known.
    values: HashMap<usize, i64>,
    found: Vec<Later>,
}

impl Finder<'_> {
    fn look(&mut self, e: &TExpr) {
        let children = children(e);
        // Whether the second side is needed depends on the first.
        let sure = match e.kind {
            TKind::And(..) | TKind::Or(..) | TKind::Default(..) => &children[..1],
            _ => &children[..],
        };
        sure.iter().for_each(|e| self.look(e));
        if let TKind::Run { plan, source, captures } = &e.kind {
            let known =
                self.value(source).filter(|_| can_follow(&self.plans[*plan])).and_then(|source| {
                    let captures = captures.iter().map(|e| self.value(e));
                    Some((source as usize, captures.collect::<Option<_>>()?))
                });
            self.found.push(Later { plan: *plan, known });
        }
    }

    fn value(&self, e: &TExpr) -> Option<i64> {
        Some(match &e.kind {
            TKind::Const(v) => *v,
            TKind::ConstTable(id) => *id as i64,
            TKind::Local(slot) => *self.values.get(slot)?,
            TKind::ToFloat(a) => (self.value(a)? as f64).to_bits() as i64,
            TKind::Neg(a) => match e.ty {
                Type::Value(Ty { base: Base::Float, .. }) => {
                    (-f64::from_bits(self.value(a)? as u64)).to_bits() as i64
                }
                _ => self.value(a)?.checked_neg()?,
            },
            _ => return None,
        })
    }
}

/// Whether a pipeline needs all rows once, and little memory for the result.
fn can_follow(plan: &Plan) -> bool {
    if saves_wrong(plan).next().is_some() {
        return false;
    }
    let rest = plan.steps.iter().position(|s| !large::is_for_any_rows(s));
    match &plan.steps[rest.unwrap_or(plan.steps.len())..] {
        [PlanStep::Group { .. } | PlanStep::Compute(_), ..] => true,
        rest => plan.unused && !rest.is_empty() && rest.iter().all(large::is_output),
    }
}

/// The files for rows that break a rule.
fn saves_wrong(plan: &Plan) -> impl Iterator<Item = &String> {
    plan.steps.iter().filter_map(|s| match s {
        PlanStep::Expect { save, .. } => save.as_ref(),
        _ => None,
    })
}

fn saves(plan: &Plan) -> impl Iterator<Item = &String> {
    plan.steps.iter().filter_map(|s| match s {
        PlanStep::Save(path) => Some(path),
        _ => None,
    })
}

/// What the thread of a pipeline and the one that reads tell each other.
#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    batch: Option<Table>,
    /// There are no more batches.
    ended: bool,
    failed: bool,
    result: Option<Start>,
}

thread_local! {
    /// The pipeline that this thread works for, if it is not its turn yet.
    static OF: Cell<Option<&'static Shared>> = const { Cell::new(None) };
}

/// For threads that work for this one.
#[derive(Clone, Copy)]
pub struct Of(Option<&'static Shared>);

pub fn current() -> Of {
    Of(OF.get())
}

pub fn enter(of: Of) {
    OF.set(of.0);
}

/// Called for every error. Does not return if it is not its turn yet: compiled code is between here
/// and the start of the thread, and nothing can unwind through that.
pub fn postpone_error() {
    if let Some(shared) = OF.get() {
        shared.state.lock().unwrap().failed = true;
        shared.changed.notify_all();
        loop {
            std::thread::park();
        }
    }
}

/// A pipeline that reads along.
pub struct Follower {
    plan: usize,
    shared: &'static Shared,
    /// What it needs of the file.
    pub needed: Vec<bool>,
    pub rules: Vec<crate::skip::Rule>,
}

impl Follower {
    /// Gives it a batch, once it is done with the one before the last.
    pub fn give(&self, batch: &Table) {
        let state = self.shared.state.lock().unwrap();
        let wait = |s: &mut State| s.batch.is_some() && !s.failed;
        let mut state = self.shared.changed.wait_while(state, wait).unwrap();
        if !state.failed {
            state.batch = Some(batch.clone());
            self.shared.changed.notify_all();
        }
    }

    fn finish(self) -> Option<(usize, Start)> {
        let mut state = self.shared.state.lock().unwrap();
        state.ended = true;
        self.shared.changed.notify_all();
        let wait = |s: &mut State| s.result.is_none() && !s.failed;
        let mut state = self.shared.changed.wait_while(state, wait).unwrap();
        state.batch = None;
        Some((self.plan, state.result.take()?))
    }
}

/// Everything that a thread needs.
struct Job {
    plans: Arc<Vec<Plan>>,
    plan: usize,
    funcs: Arc<Vec<TFunc>>,
    kernels: Option<Vec<KernelFn>>,
    constants: Vec<Arc<Table>>,
    table: Arc<Table>,
    captures: Vec<i64>,
}

impl Job {
    fn run(self, shared: &'static Shared) {
        OF.set(Some(shared));
        // A mistake in Quartile itself is also better told when it is its turn.
        struct Failed(&'static Shared);
        impl Drop for Failed {
            fn drop(&mut self) {
                if std::thread::panicking() {
                    self.0.state.lock().unwrap_or_else(|e| e.into_inner()).failed = true;
                    self.0.changed.notify_all();
                }
            }
        }
        let _failed = Failed(shared);
        let other = |id: i64| loose::whole(self.constants[id as usize].clone());
        let plan = &self.plans[self.plan];
        let mut stream = Stream::new(
            plan,
            0,
            self.kernels.as_deref(),
            &self.funcs,
            &self.table,
            self.captures.as_ptr(),
            &other,
        );
        loop {
            let state = shared.state.lock().unwrap();
            let wait = |s: &mut State| s.batch.is_none() && !s.ended;
            let mut state = shared.changed.wait_while(state, wait).unwrap();
            let Some(batch) = state.batch.take() else { break };
            drop(state);
            shared.changed.notify_all();
            stream.add(batch);
        }
        let result = stream.finish();
        shared.state.lock().unwrap().result = Some(result);
        shared.changed.notify_all();
    }
}

impl Engine {
    /// Starts the pipelines after `plan` that can read along with it.
    pub fn followers(&self, plan: usize, table: &Arc<Table>) -> Vec<Follower> {
        let Some(at) = self.later.iter().position(|l| l.plan == plan) else { return vec![] };
        if crate::cell::is_on() || !large::gives_all_rows(&self.plans[plan]) {
            return vec![];
        }
        // Two pipelines must not write the same file at once, whatever way its name is written.
        let name = |path: &String| path.rsplit(['/', '\\']).next().unwrap_or("").to_lowercase();
        let mut names = HashSet::new();
        let all = self.plans.iter().flat_map(|p| saves(p).chain(saves_wrong(p)).map(name));
        let twice: HashSet<String> = all.filter(|n| !names.insert(n.clone())).collect();
        let same = |t: &Table| match (&t.large, &table.large) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        };
        // Steps that are kept need no file.
        let is_kept = |later: &Later, (source, captures): &(usize, Vec<i64>)| {
            let source = (self.constant_keys.get(source), &self.constants[*source].schema);
            let plan = &self.plans[later.plan];
            let keys = |id: i64| self.constant_keys.get(&(id as usize)).copied();
            let capture = |i: usize| captures[i];
            let (key, schema) = (source.0.copied(), source.1);
            let keys = kept::keys_of_steps(plan, key, schema, &self.funcs, &capture, &keys);
            keys.iter().any(|k| kept::has(k.0))
        };
        let fits = |later: &&Later| {
            !self.ready.contains_key(&later.plan)
                && later.known.as_ref().is_some_and(|(t, _)| same(&self.constants[*t]))
                && !later.known.as_ref().is_some_and(|known| is_kept(later, known))
                && !saves(&self.plans[later.plan]).any(|n| twice.contains(&name(n)))
        };
        let start = |later: &Later| {
            let (source, captures) = later.known.clone()?;
            let job = Job {
                plans: self.plans.clone(),
                plan: later.plan,
                funcs: self.funcs.clone(),
                kernels: self.kernels.as_ref().map(|k| k[later.plan].clone()),
                constants: self.constants.clone(),
                table: self.constants[source].clone(),
                captures,
            };
            let plan = &self.plans[later.plan];
            let needed = large::needed(plan, 0, table);
            let rules = large::rules(plan, 0, &|i| job.captures[i]);
            let shared: &'static Shared = Box::leak(Box::default());
            let thread = std::thread::Builder::new().stack_size(STACK);
            thread.spawn(move || job.run(shared)).ok()?;
            Some(Follower { plan: later.plan, shared, needed, rules })
        };
        self.later[at + 1..].iter().filter(fits).take(MOST).filter_map(start).collect()
    }

    /// Waits for the results, and keeps them until it is their turn.
    pub fn collect(&mut self, followers: Vec<Follower>, took: Duration) {
        for follower in followers {
            let plan = follower.plan;
            match follower.finish() {
                Some((plan, mut result)) => {
                    result.took = took;
                    self.ready.insert(plan, result);
                }
                None => saves(&self.plans[plan]).for_each(|path| large::forget_output(path)),
            }
        }
    }
}
