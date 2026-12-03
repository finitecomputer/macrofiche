//! Names and query strings as the API decodes them (`macrofiche-contract`):
//! a query, a path segment, a cursor, a repository, branch, org and file
//! path, an expected sha. Properties: nothing panics; a cursor read back
//! encodes to one that reads the same; a path the API takes is quoted for
//! fast-import so that git's own unquoting gives it back whole.
#![no_main]

use libfuzzer_sys::fuzz_target;
use macrofiche_contract::names::{check_path, parse_expected, valid_branch, valid_org, valid_repo_name};
use macrofiche_contract::query::decode_segment;
use macrofiche_contract::{Cursor, Query};
use macrofiche_git::fastimport::quote;

/// git's `unquote_c_style`, as fast-import reads a quoted path: `\"`,
/// `\\`, the C escapes and three-digit octal; anything else after a
/// backslash is refused.
fn unquote(q: &str) -> Option<Vec<u8>> {
    let b = q.as_bytes();
    if b.first() != Some(&b'"') {
        return None;
    }
    let mut out = Vec::new();
    let mut i = 1;
    while i < b.len() {
        match b[i] {
            b'"' => return (i + 1 == b.len()).then_some(out),
            b'\\' => {
                let c = *b.get(i + 1)?;
                i += 2;
                out.push(match c {
                    b'a' => 7,
                    b'b' => 8,
                    b'f' => 12,
                    b'n' => b'\n',
                    b'r' => b'\r',
                    b't' => b'\t',
                    b'v' => 11,
                    b'\\' | b'"' => c,
                    b'0'..=b'3' => {
                        let d = |j: usize| b.get(j).filter(|x| (b'0'..=b'7').contains(x)).map(|x| x - b'0');
                        let (d1, d2) = (d(i)?, d(i + 1)?);
                        i += 2;
                        ((c - b'0') << 6) | (d1 << 3) | d2
                    }
                    _ => return None,
                });
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    None
}

fuzz_target!(|data: &[u8]| {
    let Ok(s) = std::str::from_utf8(data) else { return };
    if let Ok(q) = Query::parse(Some(s)) {
        for k in ["limit", "cursor", "ref", "path", "ephemeral"] {
            let _ = q.get(k);
            let _ = q.limit("limit", 20, 100).map(|n| assert!((1..=100).contains(&n)));
            let _ = q.flag("ephemeral");
        }
    }
    let _ = decode_segment(s);
    if let Some(c) = Cursor::decode(s) {
        assert_eq!(Cursor::decode(&c.encode()), Some(c));
    }
    let _ = (valid_org(s), valid_repo_name(s), parse_expected(Some(s)));
    if valid_branch(s) {
        // what reaches a ref name: printable ASCII, no git specials
        assert!(s.bytes().all(|b| (0x21..0x7f).contains(&b)));
        let _ = macrofiche_store::repo::ref_name(s, false);
    }
    if check_path(s).is_ok() {
        assert_eq!(unquote(&quote(s)).as_deref(), Some(s.as_bytes()), "{s:?} quoted as {:?}", quote(s));
        assert!(!s.starts_with('/') && !s.ends_with('/') && !s.split('/').any(|x| x.is_empty() || x == "." || x == ".."));
    }
});
