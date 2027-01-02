use super::{Code, Function, in_range};
use crate::zone;

pub const FUNCTIONS: &[Function] = &[Function {
    name: "to_zone",
    about: "What clocks in a time zone show at a time in UTC.",
    example: "to_zone(@2026-07-01 12:00, \"Europe/Istanbul\")",
    gives: "2026-07-01 15:00:00",
    code: Code::TimeStrToTime(|t, zone| in_range(zone::from_utc(t.0, zone))),
}];
