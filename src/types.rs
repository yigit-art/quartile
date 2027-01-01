use std::fmt;

/// The basic kinds of value. Every one is stored in 8 bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Base {
    Int,
    Float,
    Bool,
    /// An index into the text table, see `text.rs`.
    Str,
    /// Days since 1970-01-01, see `date.rs`.
    Date,
    /// Microseconds since 1970-01-01 00:00, see `date.rs`.
    Time,
}

/// A value type. `maybe` marks a type that may be missing, written `int?`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Ty {
    pub base: Base,
    pub maybe: bool,
}

pub const INT: Ty = Ty { base: Base::Int, maybe: false };
pub const FLOAT: Ty = Ty { base: Base::Float, maybe: false };
pub const BOOL: Ty = Ty { base: Base::Bool, maybe: false };
pub const STR: Ty = Ty { base: Base::Str, maybe: false };
pub const TIME: Ty = Ty { base: Base::Time, maybe: false };
pub const DATE: Ty = Ty { base: Base::Date, maybe: false };

/// How a missing value other than a float is stored. A missing float is NaN.
pub const MISSING: i64 = i64::MIN;

impl Base {
    /// The type that holds values of both without losing anything.
    pub fn common(self, other: Base) -> Option<Base> {
        match (self, other) {
            (a, b) if a == b => Some(a),
            (Base::Int, Base::Float) | (Base::Float, Base::Int) => Some(Base::Float),
            (Base::Date, Base::Time) | (Base::Time, Base::Date) => Some(Base::Time),
            _ => None,
        }
    }
    /// Whether every value can also be one of the type `to`.
    pub fn fits(self, to: Base) -> bool {
        self.common(to) == Some(to)
    }
    pub fn missing(self) -> i64 {
        match self {
            Base::Float => f64::NAN.to_bits() as i64,
            _ => MISSING,
        }
    }
    pub fn is_missing(self, raw: i64) -> bool {
        match self {
            Base::Float => f64::from_bits(raw as u64).is_nan(),
            _ => raw == MISSING,
        }
    }
}

impl Ty {
    pub fn maybe(self) -> Ty {
        Ty { maybe: true, ..self }
    }
    pub fn sure(self) -> Ty {
        Ty { maybe: false, ..self }
    }
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self.base {
            Base::Int => "int",
            Base::Float => "float",
            Base::Bool => "bool",
            Base::Str => "str",
            Base::Date => "date",
            Base::Time => "datetime",
        })?;
        if self.maybe { f.write_str("?") } else { Ok(()) }
    }
}

/// A column as the compiler knows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub name: String,
    pub ty: Ty,
    /// How many values were missing out of how many, when the column comes
    /// straight from a file. Only used to write better error messages.
    pub seen: Option<(usize, usize)>,
    /// The table and column that all values come from, if the compiler can look
    /// at them. Steps may have left some out.
    pub origin: Option<(usize, usize)>,
}

pub type Schema = Vec<Field>;
