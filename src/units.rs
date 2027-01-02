//! Units of numbers, such as km or TRY. The compiler checks them and then
//! forgets them, so they cost nothing while a script runs.
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::{Arc, LazyLock, RwLock};

/// A unit, or a product of some such as `km/hour`: a place in a list that only grows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Unit(u32);

impl Unit {
    /// That of a plain number.
    pub const NONE: Unit = Unit(0);
}

/// A named unit, and its size in those that have no size of their own.
#[derive(Clone, Debug, PartialEq)]
struct Named {
    size: f64,
    of: Powers,
}

type Powers = BTreeMap<Arc<str>, i32>;

/// The named units that are multiplied, each to some power.
type Factors = BTreeMap<Arc<str>, (Named, i32)>;

static ALL: RwLock<Vec<Factors>> = RwLock::new(Vec::new());

fn factors(u: Unit) -> Factors {
    match u.0 {
        0 => Factors::new(),
        n => ALL.read().unwrap()[n as usize - 1].clone(),
    }
}

fn unit(factors: Factors) -> Unit {
    if factors.is_empty() {
        return Unit::NONE;
    }
    let mut all = ALL.write().unwrap();
    let at = all.iter().position(|f| *f == factors).unwrap_or_else(|| {
        all.push(factors);
        all.len() - 1
    });
    Unit(at as u32 + 1)
}

/// `a` times `b` to some power. `None` if a power gets out of hand.
pub fn times(a: Unit, b: Unit, power: i32) -> Option<Unit> {
    if b == Unit::NONE || power == 0 {
        return Some(a);
    }
    let mut out = factors(a);
    for (name, (named, n)) in factors(b) {
        let n = n.checked_mul(power)?;
        let all = out.entry(name.clone()).or_insert((named, 0));
        all.1 = all.1.checked_add(n).filter(|n| n.abs() <= 1000)?;
        if all.1 == 0 {
            out.remove(&name);
        }
    }
    Some(unit(out))
}

/// The unit of the square root, if there is one.
pub fn root(u: Unit) -> Option<Unit> {
    let mut all = factors(u);
    for (_, n) in all.values_mut() {
        if *n % 2 != 0 {
            return None;
        }
        *n /= 2;
    }
    Some(unit(all))
}

/// How a number gets from one unit to another.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Change {
    Same,
    Times(f64),
    /// Exact where multiplying by the inverse is not.
    Over(f64),
}

/// `None` if the units measure different things.
pub fn change(from: Unit, to: Unit) -> Option<Change> {
    // What both have in common has no say, and the sizes stay exact for longer.
    let (mut over, mut under) = (1.0, 1.0);
    let mut of = Powers::new();
    for (named, n) in factors(times(from, to, -1)?).into_values() {
        *(if n > 0 { &mut over } else { &mut under }) *= named.size.powi(n.abs());
        for (name, m) in named.of {
            *of.entry(name).or_default() += m * n;
        }
    }
    if of.values().any(|n| *n != 0) {
        return None;
    }
    let whole = |a: f64, b: f64| {
        let n = (a / b).round();
        (n >= 1.0 && (a / b - n).abs() <= n * 1e-12).then_some(n)
    };
    Some(match (whole(over, under), whole(under, over)) {
        (Some(1.0), _) => Change::Same,
        (Some(n), _) => Change::Times(n),
        (_, Some(n)) => Change::Over(n),
        _ if over == 1.0 => Change::Over(under),
        _ => Change::Times(over / under),
    })
}

/// Whether this is a unit of money, possibly times others.
pub fn is_money(u: Unit) -> bool {
    let money = |name: &Arc<str>| name.len() == 3 && name.chars().all(|c| c.is_ascii_uppercase());
    factors(u).values().any(|(named, _)| named.of.keys().any(money))
}

/// The same way in which it is written in scripts.
impl fmt::Display for Unit {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let all = factors(*self);
        if all.is_empty() {
            return f.write_str("number");
        }
        let list = |sign: i32| {
            let of_sign = all.iter().filter(move |(_, (_, n))| n.signum() == sign);
            of_sign
                .flat_map(|(name, (_, n))| std::iter::repeat_n(&**name, n.unsigned_abs() as usize))
        };
        let over: Vec<&str> = list(1).collect();
        f.write_str(&if over.is_empty() { "1".into() } else { over.join("*") })?;
        list(-1).try_for_each(|name| write!(f, "/{name}"))
    }
}

/// A unit with a name of its own, which is `size` of `of`, or of nothing else.
pub fn named(name: &str, size: Option<(f64, Unit)>) -> Unit {
    let name: Arc<str> = name.into();
    let named = match size {
        None => Named { size: 1.0, of: Powers::from([(name.clone(), 1)]) },
        Some((mut size, of)) => {
            let mut all = Powers::new();
            for (named, n) in factors(of).into_values() {
                size *= named.size.powi(n);
                for (name, m) in named.of {
                    *all.entry(name).or_default() += m * n;
                }
            }
            all.retain(|_, n| *n != 0);
            Named { size, of: all }
        }
    };
    unit(Factors::from([(name, (named, 1))]))
}

/// A unit that every script knows.
pub struct Known {
    pub name: &'static str,
    /// Its size, as it is written in the list.
    pub size: &'static str,
    /// Its name in words.
    pub about: &'static str,
    /// Other ways to write it, which are not accepted but explained.
    others: Vec<&'static str>,
    pub unit: Unit,
}

static KNOWN: LazyLock<(Vec<Known>, HashMap<&str, usize>)> = LazyLock::new(|| {
    let mut all: Vec<Known> = Vec::new();
    let mut places = HashMap::new();
    for line in include_str!("units.list").lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (front, words) = line.split_once(';').unwrap_or((line, ""));
        let (name, size) = front.split_once('=').unwrap_or((front, ""));
        let (name, size) = (name.trim(), size.trim());
        let of = |text: &str| {
            let mut unit = Unit::NONE;
            let mut power = 1;
            for part in text.split_inclusive(['*', '/']) {
                let known: &Known = &all[places[part.trim_end_matches(['*', '/'])]];
                unit = times(unit, known.unit, power).unwrap();
                power = if part.ends_with('/') { -1 } else { 1 };
            }
            unit
        };
        let given = size.split_once(' ').map(|(n, text)| (n.parse().unwrap(), of(text)));
        let others: Vec<&str> = words.split(',').map(str::trim).filter(|w| !w.is_empty()).collect();
        places.insert(name, all.len());
        let about = others.first().copied().unwrap_or("");
        all.push(Known { name, size, about, others, unit: named(name, given) });
    }
    (all, places)
});

pub fn known() -> &'static [Known] {
    &KNOWN.0
}

pub fn find(name: &str) -> Option<Unit> {
    KNOWN.1.get(name).map(|i| KNOWN.0[*i].unit)
}

/// How a unit is written that someone wrote in another way.
pub fn meant(name: &str) -> Option<&'static str> {
    let same = |k: &&Known| {
        k.name.eq_ignore_ascii_case(name) || k.others.iter().any(|o| o.eq_ignore_ascii_case(name))
    };
    known().iter().find(same).map(|k| k.name)
}

/// What a built-in function does to the unit of its first number.
#[derive(Clone, Copy, PartialEq)]
pub enum Effect {
    /// The result has the unit. Other numbers have to have it too.
    Keeps,
    /// The result has the unit. Other numbers are plain, such as the decimals of `round`.
    KeepsFirst,
    /// The result is a plain number, whatever the unit.
    Drops,
    Root,
    Power,
    /// The function only makes sense for plain numbers, such as `ln`.
    Plain,
}

pub fn of_function(name: &str) -> Effect {
    match name {
        "max" | "min" => Effect::Keeps,
        "abs" | "ceil" | "floor" | "round" | "to_float" | "to_int" => Effect::KeepsFirst,
        "sign" | "str" => Effect::Drops,
        "sqrt" => Effect::Root,
        "pow" => Effect::Power,
        _ => Effect::Plain,
    }
}

/// The unit that an aggregate gives for values in `u`. `None` if it is not known.
pub fn of_aggregate(name: &str, u: Unit) -> Option<Unit> {
    match name {
        "first" | "last" | "max" | "mean" | "median" | "min" | "quantile" | "std" | "sum" => {
            Some(u)
        }
        "count" | "distinct" => Some(Unit::NONE),
        "variance" => times(u, u, 1),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(name: &str) -> Unit {
        find(name).unwrap()
    }

    fn per(a: &str, b: &str) -> Unit {
        times(u(a), u(b), -1).unwrap()
    }

    #[test]
    fn units_combine() {
        assert_eq!(per("km", "hour").to_string(), "km/hour");
        assert_eq!(times(per("km", "hour"), u("hour"), 1), Some(u("km")));
        assert_eq!(per("km", "km"), Unit::NONE);
        assert_eq!(times(Unit::NONE, u("hour"), -1).unwrap().to_string(), "1/hour");
        assert_eq!(times(u("USD"), per("TRY", "USD"), 1), Some(u("TRY")));
        let square = times(u("TRY"), u("TRY"), 1).unwrap();
        assert_eq!(square.to_string(), "TRY*TRY");
        assert_eq!(root(square), Some(u("TRY")));
        assert_eq!(root(u("TRY")), None);
    }

    #[test]
    fn units_convert() {
        assert_eq!(change(u("km"), u("m")), Some(Change::Times(1000.0)));
        assert_eq!(change(u("m"), u("km")), Some(Change::Over(1000.0)));
        assert_eq!(change(u("mile"), u("km")), Some(Change::Times(1.609344)));
        assert_eq!(change(u("foot"), u("inch")), Some(Change::Times(12.0)));
        assert_eq!(change(u("m"), u("foot")), Some(Change::Over(0.3048)));
        assert_eq!(change(per("m", "second"), per("km", "hour")), Some(Change::Times(3.6)));
        assert_eq!(change(u("kWh"), times(u("kW"), u("hour"), 1).unwrap()), Some(Change::Same));
        assert_eq!(change(u("km"), u("hour")), None);
        assert_eq!(change(u("TRY"), u("USD")), None);
        let dozen = named("box", Some((12.0, named("egg", None))));
        assert_eq!(change(dozen, named("egg", None)), Some(Change::Times(12.0)));
    }

    /// A word that two lines claim, or a line that hides an earlier one, would mislead.
    #[test]
    fn the_list_is_clear() {
        let mut seen = HashMap::new();
        for k in known() {
            for word in [k.name].into_iter().chain(k.others.iter().copied()) {
                let before = seen.insert(word, k.name);
                assert!(before.is_none_or(|b| b == k.name), "`{word}` is there twice");
            }
            assert!(k.name.chars().all(char::is_alphanumeric), "`{}` is no name", k.name);
        }
    }
}
