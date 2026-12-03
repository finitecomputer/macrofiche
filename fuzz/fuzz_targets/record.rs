//! The last-commit index's records as read from disk
//! (`macrofiche-store::lastcommit`): a record is macrofiche's own file,
//! but a disk can hand back anything. Properties: decoding never panics;
//! a record read writes back to bytes that read the same; a chain of
//! records rebuilds or is refused, never panics.
#![no_main]

use libfuzzer_sys::fuzz_target;
use macrofiche_store::lastcommit::{rebuild, Record};

fuzz_target!(|data: &[u8]| {
    let mut chain = Vec::new();
    // records separated by 0xfe, at most 34 (a chain is at most 32 deep)
    for part in data.split(|b| *b == 0xfe).take(34) {
        if let Ok(r) = Record::decode(part) {
            let again = Record::decode(&r.encode()).expect("a record written reads back");
            assert_eq!(again, r);
            chain.push(r);
        }
    }
    let _ = rebuild(&chain);
});
