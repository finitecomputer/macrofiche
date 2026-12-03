//! git's plumbing output as macrofiche parses it (`macrofiche-git::parse`).
//! Its bytes are git's, but much of what git prints a client chose: a
//! pushed commit's headers and message, a tree's paths, ref names. So no
//! parser may panic on any bytes, and each keeps to its bound.
#![no_main]

use libfuzzer_sys::fuzz_target;
use macrofiche_git::parse;

fuzz_target!(|data: &[u8]| {
    let Some((&which, out)) = data.split_first() else { return };
    match which % 7 {
        0 => {
            if let Ok(v) = parse::ls_tree(out, 64) {
                assert!(v.len() <= 64 && v.iter().all(|e| !e.path.is_empty()));
            }
        }
        1 => {
            if let Ok(v) = parse::diff_tree(out, 64) {
                assert!(v.len() <= 64);
            }
        }
        2 => {
            if let Ok((_, paths)) = parse::merge_tree(out) {
                assert!(paths.windows(2).all(|w| w[0] < w[1]), "sorted, once each");
            }
        }
        3 => {
            let _ = parse::cat_header(out);
        }
        4 => {
            if let Ok(c) = parse::commit(out) {
                assert!(c.parents.len() <= parse::PARENTS_MAX);
                // what the API prints of it
                let _ = macrofiche_contract::time::rfc3339(c.author.time);
                let _ = macrofiche_contract::time::rfc3339(c.committer.time);
            }
        }
        5 => {
            if let Ok(v) = parse::oids(out, 64) {
                assert!(v.len() <= 64);
            }
        }
        _ => {
            if let Ok(v) = parse::refs(out, 64) {
                assert!(v.len() <= 64);
            }
        }
    }
});
