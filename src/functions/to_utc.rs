use super::{Code, Function, in_range};
use crate::zone;

pub const FUNCTIONS: &[Function] = &[Function {
    name: "to_utc",
    about: "The time in UTC at which clocks in a time zone show this time; missing if they skip it or show it twice.",
    example: "to_utc(@2026-07-01 12:00, \"Europe/Berlin\") ?? @2026-01-01 00:00",
    gives: "2026-07-01 10:00:00",
    code: Code::TimeStrToMaybeTime(|t, zone| zone::to_utc(t.0, zone).map(in_range)),
}];
