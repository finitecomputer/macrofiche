//! Times as the API writes them: RFC 3339, UTC, to the second.

/// The last second either form can print, 9999-12-31T23:59:59Z: both
/// have four-digit years. A commit's dates are its writer's choice (a
/// push may carry any second git's fsck takes, up to i64::MAX), so a time
/// past either end is printed as that end, never refused.
pub const SECS_MAX: i64 = 253_402_300_799;
/// The first, 0000-01-01T00:00:00Z.
pub const SECS_MIN: i64 = -62_167_219_200;

/// A time's civil fields, clamped to `SECS_MIN..=SECS_MAX`: (year,
/// month, day, seconds into the day, days since 1970).
fn civil(secs: i64) -> (i64, i64, i64, i64, i64) {
    let secs = secs.clamp(SECS_MIN, SECS_MAX);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // civil-from-days (Howard Hinnant), as the fake's `iso`.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d, rem, days)
}

/// RFC 3339 in UTC from unix seconds: `2026-10-03T12:00:00Z`.
pub fn rfc3339(secs: i64) -> String {
    let (y, m, d, rem, _) = civil(secs);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// The HTTP date of `Last-Modified`: `Sat, 03 Oct 2026 12:00:00 GMT`.
pub fn http_date(secs: i64) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let (y, m, d, rem, days) = civil(secs);
    let wd = DAYS[days.rem_euclid(7) as usize];
    format!("{wd}, {d:02} {} {y:04} {:02}:{:02}:{:02} GMT", MONTHS[(m - 1) as usize], rem / 3600, rem % 3600 / 60, rem % 60)
}

/// Now, in unix seconds.
pub fn now_s() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Goal: times print as the service prints them. Method: the epoch,
    // a leap day, the webhook test vector's time, and dates before 1970.
    #[test]
    fn times() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(1_790_000_000), "2026-09-21T14:13:20Z");
        assert_eq!(rfc3339(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(rfc3339(-1), "1969-12-31T23:59:59Z");
        assert_eq!(http_date(0), "Thu, 01 Jan 1970 00:00:00 GMT");
        assert_eq!(http_date(1_790_000_000), "Mon, 21 Sep 2026 14:13:20 GMT");
    }

    // Goal: any second a commit can carry prints, and never panics: a
    // pushed commit's dates are its pusher's choice (git's fsck takes up
    // to i64::MAX), and a `GET file` of such a commit's file printed its
    // `Last-Modified` by slicing a year it assumed was four digits, which
    // aborted the whole server. Both forms have four-digit years, so
    // times past them clamp to their ends. Method: each end, one second
    // past it, and the extremes.
    #[test]
    fn far_times_clamp_to_four_digit_years() {
        assert_eq!(rfc3339(SECS_MAX), "9999-12-31T23:59:59Z");
        assert_eq!(http_date(SECS_MAX), "Fri, 31 Dec 9999 23:59:59 GMT");
        for t in [SECS_MAX + 1, 253_402_300_800, 9_999_999_999_999, i64::MAX] {
            assert_eq!(http_date(t), "Fri, 31 Dec 9999 23:59:59 GMT", "{t}");
            assert_eq!(rfc3339(t), "9999-12-31T23:59:59Z", "{t}");
        }
        assert_eq!(rfc3339(SECS_MIN), "0000-01-01T00:00:00Z");
        assert_eq!(http_date(SECS_MIN), "Sat, 01 Jan 0000 00:00:00 GMT");
        for t in [SECS_MIN - 1, i64::MIN] {
            assert_eq!(rfc3339(t), "0000-01-01T00:00:00Z", "{t}");
            assert_eq!(http_date(t), "Sat, 01 Jan 0000 00:00:00 GMT", "{t}");
        }
    }
}
