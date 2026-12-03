//! Smart HTTP's request line and credentials (`macrofiche::smart`): the
//! path names a repository and a service, and the `Authorization` header
//! carries the JWT as a Basic password or a bearer. Properties: nothing
//! panics; a path taken names a valid repository and one of git's three
//! endpoints; the API's own router never sends `/api/` here.
#![no_main]

use libfuzzer_sys::fuzz_target;
use macrofiche::smart::{credentials, parse_path};

fuzz_target!(|data: &[u8]| {
    let Ok(s) = std::str::from_utf8(data) else { return };
    if let Some((name, op)) = parse_path(s) {
        assert!(macrofiche_contract::names::valid_repo_name(&name));
        assert!(matches!(op, "info/refs" | "git-upload-pack" | "git-receive-pack"));
    }
    let _ = credentials(Some(s));
});
