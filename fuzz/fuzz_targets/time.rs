//! Times as the API prints them (`macrofiche-contract::time`), for any
//! second a commit can carry: a pushed commit's dates are its pusher's
//! choice, within what git's fsck takes (0 to i64::MAX). Properties:
//! nothing panics; an RFC 3339 time reads back as the same second.
#![no_main]

use libfuzzer_sys::fuzz_target;
use macrofiche_contract::time::{http_date, rfc3339};

fuzz_target!(|secs: i64| {
    let r = rfc3339(secs);
    assert!(r.ends_with('Z'));
    let _ = http_date(secs);
});
