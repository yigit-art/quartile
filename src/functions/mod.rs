//! Built-in functions. Each file in this directory adds one; `build.rs` finds
//! them, and their `example` is run as a test.
use crate::date;
use crate::text;
use crate::types::*;

pub struct Function {
    pub name: &'static str,
    pub about: &'static str,
    /// A Quartile expression, and what printing it gives.
    pub example: &'static str,
    pub gives: &'static str,
    pub code: Code,
}

impl std::fmt::Debug for Function {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(self.name)
    }
}

macro_rules! signatures {
    ($($name:ident: ($($arg:ident : $arg_rust:ty = $arg_ty:expr),+) -> $ret_rust:ty = $ret_ty:expr;)+) => {
        /// A plain Rust function, tagged with its signature.
        pub enum Code {
            $($name(fn($($arg_rust),+) -> $ret_rust),)+
        }
        impl Code {
            pub fn signature(&self) -> (&'static [Ty], Ty) {
                match self {
                    $(Code::$name(_) => (const { &[$($arg_ty),+] }, $ret_ty),)+
                }
            }
            /// Calls the function with values as they are stored in columns.
            pub fn call(&self, args: &[i64]) -> i64 {
                match self {
                    $(Code::$name(f) => {
                        let [$($arg),+] = args else { unreachable!() };
                        f($(<$arg_rust as Pass>::from_raw(Word::from_word(*$arg))),+)
                            .into_raw()
                            .to_word()
                    })+
                }
            }
            /// The entry point compiled code calls, and the function it forwards to.
            // Rust functions are passed as plain addresses and only called from Rust.
            #[cfg(not(target_arch = "wasm32"))]
            #[allow(improper_ctypes_definitions)]
            pub fn address(&self) -> (usize, usize) {
                match self {
                    $(Code::$name(f) => {
                        extern "C" fn enter(
                            f: fn($($arg_rust),+) -> $ret_rust,
                            $($arg: <$arg_rust as Pass>::Raw),+
                        ) -> <$ret_rust as Pass>::Raw {
                            let call = || f($(<$arg_rust as Pass>::from_raw($arg)),+).into_raw();
                            if !const { $(<$arg_rust as Pass>::IS_TEXT)||+ } {
                                return call();
                            }
                            let mut args = [0; 3];
                            let given = [$($arg.to_word()),+];
                            args[..given.len()].copy_from_slice(&given);
                            Word::from_word(text::remember(f as usize, args, || call().to_word()))
                        }
                        (enter as *const () as usize, *f as *const () as usize)
                    })+
                }
            }
        }
    };
}

signatures! {
    FloatToFloat: (a: f64 = FLOAT) -> f64 = FLOAT;
    Float2ToFloat: (a: f64 = FLOAT, b: f64 = FLOAT) -> f64 = FLOAT;
    FloatIntToFloat: (a: f64 = FLOAT, b: i64 = INT) -> f64 = FLOAT;
    FloatToInt: (a: f64 = FLOAT) -> i64 = INT;
    IntToInt: (a: i64 = INT) -> i64 = INT;
    Int2ToInt: (a: i64 = INT, b: i64 = INT) -> i64 = INT;
    StrToStr: (a: &'static str = STR) -> String = STR;
    StrToBool: (a: &'static str = STR) -> bool = BOOL;
    StrToInt: (a: &'static str = STR) -> i64 = INT;
    Str2ToStr: (a: &'static str = STR, b: &'static str = STR) -> String = STR;
    Str2ToBool: (a: &'static str = STR, b: &'static str = STR) -> bool = BOOL;
    Str2ToMaybeStr: (a: &'static str = STR, b: &'static str = STR) -> Option<String> = Ty::new(Base::Str, true);
    Str3ToStr: (a: &'static str = STR, b: &'static str = STR, c: &'static str = STR) -> String = STR;
    StrIntToStr: (a: &'static str = STR, b: i64 = INT) -> String = STR;
    StrInt2ToStr: (a: &'static str = STR, b: i64 = INT, c: i64 = INT) -> String = STR;
    StrToMaybeInt: (a: &'static str = STR) -> Option<i64> = Ty::new(Base::Int, true);
    StrToMaybeFloat: (a: &'static str = STR) -> Option<f64> = Ty::new(Base::Float, true);
    IntToStr: (a: i64 = INT) -> String = STR;
    FloatToStr: (a: f64 = FLOAT) -> String = STR;
    DateToInt: (a: Date = DATE) -> i64 = INT;
    DateToDate: (a: Date = DATE) -> Date = DATE;
    DateToStr: (a: Date = DATE) -> String = STR;
    StrToMaybeDate: (a: &'static str = STR) -> Option<Date> = Ty::new(Base::Date, true);
    DateIntToDate: (a: Date = DATE, b: i64 = INT) -> Date = DATE;
    TimeToInt: (a: Time = TIME) -> i64 = INT;
    TimeToDate: (a: Time = TIME) -> Date = DATE;
    TimeToTime: (a: Time = TIME) -> Time = TIME;
    TimeToStr: (a: Time = TIME) -> String = STR;
    TimeIntToTime: (a: Time = TIME, b: i64 = INT) -> Time = TIME;
    TimeFloatToTime: (a: Time = TIME, b: f64 = FLOAT) -> Time = TIME;
    Time2ToFloat: (a: Time = TIME, b: Time = TIME) -> f64 = FLOAT;
    StrToMaybeTime: (a: &'static str = STR) -> Option<Time> = Ty::new(Base::Time, true);
    TimeStrToTime: (a: Time = TIME, b: &'static str = STR) -> Time = TIME;
    TimeStrToMaybeTime: (a: Time = TIME, b: &'static str = STR) -> Option<Time> = Ty::new(Base::Time, true);
    BoolToStr: (a: bool = BOOL) -> String = STR;
}

/// A date; `parts` gives its year, month and day.
pub struct Date(pub i64);

impl Date {
    pub fn parts(&self) -> (i64, i64, i64) {
        date::parts(self.0)
    }
}

/// A date with a time, in microseconds.
pub struct Time(pub i64);

/// A time that was calculated, unless it is not in the years 1 to 9999.
pub fn in_range(micros: i64) -> Time {
    if date::is_time(micros) { Time(micros) } else { no_such_date() }
}

impl Time {
    pub fn date(&self) -> Date {
        Date(self.0.div_euclid(date::DAY))
    }

    /// The microseconds since midnight.
    pub fn clock(&self) -> i64 {
        self.0.rem_euclid(date::DAY)
    }

    /// The time some units of this many microseconds later.
    pub fn later(&self, units: f64, micros: f64) -> Time {
        let moved = units * micros;
        // A float turns into the nearest `i64`, so this cannot leave its range unseen.
        let to = self.0.checked_add(moved.round() as i64);
        Time(
            to.filter(|t| moved.is_finite() && date::is_time(*t)).unwrap_or_else(|| no_such_date()),
        )
    }
}

pub fn no_such_date() -> ! {
    crate::host::stop("a date left the years 1 to 9999")
}

/// A rounded float as an `int`.
pub fn whole(a: f64) -> i64 {
    if a.is_nan() {
        crate::host::stop(
            "a calculation without an answer, such as `sqrt(-1.0)`, cannot be rounded to a whole \
             number\n = help: give a replacement first, such as `round(x ?? 0.0)`",
        );
    }
    // Every `int` is closer to zero than 2 to the power of 63.
    if a.abs() >= 2f64.powi(63) {
        crate::host::stop(&format!("{a:e} is too large for a whole number"));
    }
    a as i64
}

/// How a Rust value travels to and from compiled code.
pub trait Pass {
    type Raw: Word + Copy;
    const IS_TEXT: bool = false;
    fn from_raw(raw: Self::Raw) -> Self;
    fn into_raw(self) -> Self::Raw;
}

/// A raw value as the 8 bytes it takes in a column.
pub trait Word {
    fn from_word(word: i64) -> Self;
    fn to_word(self) -> i64;
}
impl Word for i64 {
    fn from_word(word: i64) -> i64 {
        word
    }
    fn to_word(self) -> i64 {
        self
    }
}
impl Word for f64 {
    fn from_word(word: i64) -> f64 {
        f64::from_bits(word as u64)
    }
    fn to_word(self) -> i64 {
        self.to_bits() as i64
    }
}

macro_rules! pass {
    ($t:ty, $raw:ty, $from:expr, $into:expr $(, $text:expr)?) => {
        impl Pass for $t {
            type Raw = $raw;
            $(const IS_TEXT: bool = $text;)?
            fn from_raw(raw: $raw) -> Self {
                let f: fn($raw) -> $t = $from;
                f(raw)
            }
            fn into_raw(self) -> $raw {
                let f: fn($t) -> $raw = $into;
                f(self)
            }
        }
    };
}

pass!(f64, f64, |r| r, |v| v);
pass!(i64, i64, |r| r, |v| v);
pass!(Date, i64, Date, |v| v.0);
pass!(Option<Date>, i64, |r| (r != MISSING).then_some(Date(r)), |v| v.map_or(MISSING, |d| d.0));
pass!(Time, i64, Time, |v| v.0);
pass!(Option<Time>, i64, |r| (r != MISSING).then_some(Time(r)), |v| v.map_or(MISSING, |t| t.0));
pass!(bool, i64, |r| r != 0, |v| v as i64);
pass!(&'static str, i64, text::get, text::intern, true);
pass!(String, i64, |r| text::get(r).into(), |v| text::intern(&v));
pass!(Option<String>, i64, |r| (r != MISSING).then(|| text::get(r).into()), |v| v
    .map_or(MISSING, |v| text::intern(&v)));
pass!(Option<i64>, i64, |r| (r != MISSING).then_some(r), |v| v.unwrap_or(MISSING));
pass!(Option<f64>, f64, |r| (!r.is_nan()).then_some(r), |v| v.unwrap_or(f64::NAN));

include!(concat!(env!("OUT_DIR"), "/functions.rs"));

pub fn all() -> impl Iterator<Item = &'static Function> {
    ALL.iter().flat_map(|f| f.iter())
}
