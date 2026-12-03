//! Times as the API prints them (`macrofiche-contract::time`), for any
//! second a commit can carry: a pushed commit's dates are its pusher's
//! choice, within what git's fsck takes (0 to i64::MAX). Properties:
//! nothing panics; an RFC 3339 time of a four-digit year reads back as
//! the same second.
#![no_main]

use libfuzzer_sys::fuzz_target;
use macrofiche_contract::time::{http_date, rfc3339};

/// The first and last second of a four-digit year.
const FIRST: i64 = -62_167_219_200;
const LAST: i64 = 253_402_300_799;

/// `YYYY-MM-DDTHH:MM:SSZ` back to unix seconds (days-from-civil, Howard
/// Hinnant), or `None` when it is not that shape.
fn read_back(t: &str) -> Option<i64> {
    let b = t.as_bytes();
    if b.len() != 20 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' || b[19] != b'Z' {
        return None;
    }
    let n = |r: std::ops::Range<usize>| t.get(r)?.parse::<i64>().ok();
    let (y, m, d, hh, mm, ss) = (n(0..4)?, n(5..7)?, n(8..10)?, n(11..13)?, n(14..16)?, n(17..19)?);
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hh * 3600 + mm * 60 + ss)
}

fuzz_target!(|secs: i64| {
    let r = rfc3339(secs);
    assert!(r.ends_with('Z'));
    if (FIRST..=LAST).contains(&secs) {
        assert_eq!(read_back(&r), Some(secs), "{secs} printed {r}");
    }
    let _ = http_date(secs);
});
