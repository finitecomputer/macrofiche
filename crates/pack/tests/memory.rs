//! The commit pack's metadata line in memory: up to 16 MiB arrive from
//! the client, and 64 packs may upload at once (api.rs), so what the
//! parser holds for one line is what a box may need 64 times over.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use macrofiche_pack::{PackError, Parser};

/// The system's allocator, counting the bytes held and their peak.
struct Counting;

static HELD: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call is the system allocator's, with its own arguments;
// only counters are added.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            let now = HELD.fetch_add(l.size(), Ordering::Relaxed) + l.size();
            PEAK.fetch_max(now, Ordering::Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) };
        HELD.fetch_sub(l.size(), Ordering::Relaxed);
    }
}

#[global_allocator]
static A: Counting = Counting;

/// The bytes one line makes the parser hold at its peak, beyond the line.
fn peak_parsing(line: &[u8]) -> (usize, Result<usize, PackError>) {
    let mut p = Parser::new();
    let base = HELD.load(Ordering::Relaxed);
    PEAK.store(base, Ordering::Relaxed);
    let r = p.push(line).map(|e| e.len());
    (PEAK.load(Ordering::Relaxed) - base, r)
}

/// A metadata line of `len` bytes whose file list is `{}` repeated.
fn line_of_empty_files(len: usize) -> Vec<u8> {
    let mut line = br#"{"metadata":{"target_branch":"main","files":["#.to_vec();
    while line.len() + 8 < len {
        line.extend_from_slice(b"{},");
    }
    line.extend_from_slice(b"{}]}}\n");
    line
}

// Goal: a metadata line at its 16 MiB bound costs the parser a few times
// its own size at most, however its JSON is shaped, and a file list past
// the pack's 20,000 files is refused (413) without each entry being
// held. Parsed into a JSON tree first, then cloned, then into the file
// list, 5.6 million `{}` entries made it hold 868 MiB for one line before
// it refused the pack. Method: that line, through a counting allocator.
#[test]
fn a_metadata_line_at_its_bound_costs_little() {
    let line = line_of_empty_files(macrofiche_contract::limits::PACK_METADATA_BYTES_MAX);
    assert!(line.len() - 1 <= macrofiche_contract::limits::PACK_METADATA_BYTES_MAX);
    let (peak, r) = peak_parsing(&line);
    eprintln!("a {} byte metadata line of empty files: {} KiB held at the peak", line.len(), peak >> 10);
    assert!(matches!(&r, Err(PackError::TooLarge(m)) if m.contains("20000 files")), "{r:?}");
    assert!(peak < 64 << 20, "one 16 MiB metadata line held {} MiB", peak >> 20);
}
