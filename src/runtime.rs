//! What compiled code calls back into.
use crate::engine::Engine;
use crate::host::{self, stop};
use crate::import;
use crate::page;
use crate::table::value_text;
use crate::text;
use crate::types::Base;

pub const DIVIDED_BY_ZERO: i64 = 0;
pub const OVERFLOW: i64 = 1;
pub const NO_SUCH_DATE: i64 = 2;
pub const TOO_DEEP: i64 = 3;

/// How many calls of functions that call themselves can be open in compiled code. With the stack
/// of `parallel::STACK`, each of them has more than 6000 bytes.
#[cfg(not(target_arch = "wasm32"))]
pub const DEEPEST: i64 = 10_000;

pub extern "C" fn fail(what: i64, line: i64) {
    let message = match what {
        DIVIDED_BY_ZERO => "division by zero",
        NO_SUCH_DATE => "a date left the years 1 to 9999",
        TOO_DEEP => "functions called each other too many levels deep",
        _ => "a whole number grew beyond 64 bits",
    };
    let help = match what {
        DIVIDED_BY_ZERO => "check first, such as `if b == 0 { missing } else { a / b }`",
        NO_SUCH_DATE => "check the number of days that is added",
        TOO_DEEP => "check that the function stops calling itself at some point, or use a loop",
        _ => "use floats for very large numbers",
    };
    stop(&format!("{message} on {}\n = help: {help}", import::at(line as usize)))
}

pub extern "C" fn print(base: i64, raw: i64, last: i64) {
    let base =
        [Base::Int, Base::Float, Base::Bool, Base::Str, Base::Date, Base::Time][base as usize];
    let text = value_text(base, raw) + if last != 0 { "\n" } else { " " };
    if !page::print(&text) {
        host::print(&text);
    }
}

pub extern "C" fn print_line() {
    if !page::print("\n") {
        host::print("\n");
    }
}

pub extern "C" fn compare(a: i64, b: i64) -> i64 {
    text::get(a).cmp(text::get(b)) as i64
}

pub extern "C" fn concat(a: i64, b: i64) -> i64 {
    text::remember(concat as *const () as usize, [a, b, 0], || {
        text::intern(&[text::get(a), text::get(b)].concat())
    })
}

/// Remainder with the sign of the divisor, to match `//`.
pub extern "C" fn remainder(a: f64, b: f64) -> f64 {
    let r = a % b;
    if r != 0.0 && (r < 0.0) != (b < 0.0) { r + b } else { r }
}

pub extern "C" fn const_table(engine: &mut Engine, id: i64) -> i64 {
    let table = engine.constants[id as usize].clone();
    let key = engine.constant_keys.get(&(id as usize)).copied();
    engine.keep(table, key)
}

#[cfg(not(target_arch = "wasm32"))]
pub extern "C" fn run_plan(
    engine: &mut Engine,
    plan: i64,
    source: i64,
    captures: *const i64,
) -> i64 {
    engine.run(plan as usize, source as usize, captures)
}

#[cfg(not(target_arch = "wasm32"))]
pub extern "C" fn keep(engine: &mut Engine, raw: i64) {
    engine.kept.push(raw);
}

#[cfg(not(target_arch = "wasm32"))]
pub extern "C" fn assert_failed(engine: &mut Engine, line: i64) {
    engine.failed_assert = Some(line as usize);
}
