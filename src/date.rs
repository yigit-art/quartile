//! Dates, stored as the number of days since 1970-01-01.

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
