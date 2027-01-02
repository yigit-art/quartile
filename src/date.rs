//! Dates, stored as the number of days since 1970-01-01, and dates with a time,
//! stored as microseconds.

/// 0001-01-01 and 9999-12-31, the dates that fit the form `2026-12-31`.
pub const FIRST: i64 = -719_162;
pub const LAST: i64 = 2_932_896;

/// Reads `2026-12-31`, and nothing else.
pub fn parse(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let number = |digits: &[u8]| {
        digits.iter().try_fold(0, |n, d| d.is_ascii_digit().then(|| n * 10 + (d - b'0') as i64))
    };
    let (year, month, day) = (number(&b[..4])?, number(&b[5..7])?, number(&b[8..])?);
    let date = from_parts(year, month, day);
    // Dates that do not exist, such as February 30, come back as another one.
    (year > 0 && parts(date) == (year, month, day)).then_some(date)
}

// Both conversions count years from March, so that the leap day comes last.
// See https://howardhinnant.github.io/date_algorithms.html

pub fn from_parts(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year - 719_468
}

/// The year, month and day of a date.
pub fn parts(date: i64) -> (i64, i64, i64) {
    let days = date + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 { shifted + 3 } else { shifted - 9 };
    (era * 400 + year_of_era + (month <= 2) as i64, month, day)
}

pub fn text(date: i64) -> String {
    let (year, month, day) = parts(date);
    format!("{year:04}-{month:02}-{day:02}")
}

/// The microseconds of a day.
pub const DAY: i64 = 86_400_000_000;

/// The first and the last value of dates or times.
pub fn ends(base: crate::types::Base) -> (i64, i64) {
    match base {
        crate::types::Base::Time => (FIRST * DAY, (LAST + 1) * DAY - 1),
        _ => (FIRST, LAST),
    }
}

/// Whether a date with a time is in the years 1 to 9999.
pub fn is_time(micros: i64) -> bool {
    (FIRST * DAY..(LAST + 1) * DAY).contains(&micros)
}

/// Reads `2026-12-31 14:30`, also with seconds, parts of a second, a `T` in
/// the middle or a time zone at the end. With a zone, the result is in UTC. A
/// date alone is its midnight.
pub fn parse_time(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    let day = parse(s.get(..10)?)?;
    if b.len() == 10 {
        return Some(day * DAY);
    }
    let two = |at: usize, most: i64| {
        let (a, b) = (b.get(at)?, b.get(at + 1)?);
        let n = (a.is_ascii_digit() && b.is_ascii_digit())
            .then(|| (a - b'0') as i64 * 10 + (b - b'0') as i64)?;
        (n <= most).then_some(n)
    };
    if !matches!(b[10], b' ' | b'T' | b't') || b.get(13) != Some(&b':') {
        return None;
    }
    let mut seconds = (two(11, 23)? * 60 + two(14, 59)?) * 60;
    let (mut i, mut micros) = (16, 0);
    if b.get(i) == Some(&b':') {
        seconds += two(17, 59)?;
        i = 19;
        if matches!(b.get(i), Some(b'.' | b',')) {
            let digits = b[i + 1..].iter().take_while(|d| d.is_ascii_digit()).count();
            if digits == 0 {
                return None;
            }
            // Nothing is finer than a microsecond.
            for d in 0..6 {
                let digit = if d < digits { (b[i + 1 + d] - b'0') as i64 } else { 0 };
                micros = micros * 10 + digit;
            }
            i += 1 + digits;
        }
    }
    let zone = match b.get(i) {
        None => 0,
        Some(b'Z' | b'z') if b.len() == i + 1 => 0,
        Some(sign @ (b'+' | b'-')) => {
            let hours = two(i + 1, 15)?;
            let minutes = match b.len() - i {
                3 => 0,
                5 => two(i + 3, 59)?,
                6 if b[i + 3] == b':' => two(i + 4, 59)?,
                _ => return None,
            };
            (hours * 60 + minutes) * if *sign == b'-' { -60 } else { 60 }
        }
        _ => return None,
    };
    Some(day * DAY + (seconds - zone) * 1_000_000 + micros).filter(|t| is_time(*t))
}

pub fn time_text(micros: i64) -> String {
    let (day, rest) = (micros.div_euclid(DAY), micros.rem_euclid(DAY));
    let seconds = rest / 1_000_000;
    let clock = format!("{:02}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60);
    let part = match rest % 1_000_000 {
        0 => String::new(),
        micros => format!(".{micros:06}").trim_end_matches('0').to_string(),
    };
    format!("{} {clock}{part}", text(day))
}

/// The same day some months later, or the last day of that month if it is
/// shorter.
pub fn add_months(date: i64, months: i64) -> Option<i64> {
    let (year, month, day) = parts(date);
    let all = (year * 12 + month - 1).checked_add(months)?;
    let (year, month) = (all.div_euclid(12), all.rem_euclid(12) + 1);
    if !(1..=9999).contains(&year) {
        return None;
    }
    let first = |y, m| if m > 12 { from_parts(y + 1, 1, 1) } else { from_parts(y, m, 1) };
    Some((first(year, month) + day - 1).min(first(year, month + 1) - 1))
}

/// Today's date in UTC.
#[cfg(not(target_arch = "wasm32"))]
pub fn today() -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    text(now.map_or(0, |t| t.as_secs() as i64 / 86_400))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_day_goes_there_and_back() {
        assert_eq!((text(FIRST), text(LAST)), ("0001-01-01".into(), "9999-12-31".into()));
        assert_eq!(text(0), "1970-01-01");
        for date in (FIRST..=LAST).step_by(17).chain(-800..800) {
            assert_eq!(parse(&text(date)), Some(date));
        }
    }

    #[test]
    fn times() {
        let same = |s: &str| parse_time(s).map(time_text);
        for (given, text) in [
            ("2026-12-31 14:30", "2026-12-31 14:30:00"),
            ("2026-12-31T14:30:05Z", "2026-12-31 14:30:05"),
            ("2026-12-31 14:30:05.25", "2026-12-31 14:30:05.25"),
            ("2026-12-31T23:30:05.123456789+00", "2026-12-31 23:30:05.123456"),
            ("2026-12-31 23:30-03:30", "2027-01-01 03:00:00"),
            ("2026-01-01T01:00:00+0300", "2025-12-31 22:00:00"),
            ("1969-12-31 23:59:59.999999", "1969-12-31 23:59:59.999999"),
            ("2026-12-31", "2026-12-31 00:00:00"),
        ] {
            assert_eq!(same(given).as_deref(), Some(text), "{given}");
            assert_eq!(same(text).as_deref(), Some(text));
        }
        for s in [
            "2026-12-31 24:00",
            "2026-12-31 1:30",
            "2026-12-31 14:60",
            "2026-12-31 14:30:60",
            "2026-12-31 14",
            "2026-12-31 14:30.",
            "2026-12-31 14:30:00.",
            "2026-12-31  14:30",
            "2026-02-30 14:30",
            "2026-12-31 14:30 UTC",
            "2026-12-31 14:30+3",
            "2026-12-31é 14:30",
            "2026-12-31 14:30Z1",
            "0001-01-01 00:00+01:00",
            "2026-12-31 ",
            "14:30",
        ] {
            assert_eq!(same(s), None, "{s}");
        }
    }

    #[test]
    fn months() {
        let later = |s: &str, n| add_months(parse(s).unwrap(), n).map(text);
        assert_eq!(later("2026-01-31", 1).as_deref(), Some("2026-02-28"));
        assert_eq!(later("2023-12-31", 2).as_deref(), Some("2024-02-29"));
        assert_eq!(later("2026-03-15", -15).as_deref(), Some("2024-12-15"));
        assert_eq!(later("9999-12-31", 0).as_deref(), Some("9999-12-31"));
        assert_eq!((later("9999-12-31", 1), later("2026-01-01", i64::MAX)), (None, None));
    }

    #[test]
    fn dates_that_do_not_exist_are_refused() {
        assert!(parse("2024-02-29").is_some());
        for s in [
            "2026-02-29",
            "2026-13-01",
            "2026-00-10",
            "2026-01-00",
            "0000-01-01",
            "2026-1-1",
            "2026-12-3x",
        ] {
            assert_eq!(parse(s), None, "{s}");
        }
    }
}
