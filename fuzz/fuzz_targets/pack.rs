//! The commit pack's parser (`macrofiche-pack`), fed what a client could
//! send. Properties: it never panics; how the body is cut into pieces
//! changes nothing (the same events, or the same refusal); and a pack it
//! takes is whole: every upsert ended with `eof`, each file's bytes are
//! the sum of its chunks, a delete streams nothing, and the decoded total
//! is every file's together.
#![no_main]

use libfuzzer_sys::fuzz_target;
use macrofiche_pack::{Event, Op, PackError, Parser, Stream};

type Run = Result<(Vec<Event>, Vec<Stream>, u64), PackError>;

fn run(body: &[u8], cuts: &[usize]) -> Run {
    let mut p = Parser::new();
    let mut events = Vec::new();
    let mut at = 0;
    for &c in cuts {
        let end = (at + c).min(body.len());
        events.extend(p.push(&body[at..end])?);
        at = end;
    }
    events.extend(p.push(&body[at..])?);
    events.extend(p.finish()?);
    Ok((events, p.streams().to_vec(), p.decoded()))
}

fuzz_target!(|data: &[u8]| {
    // The first bytes choose where the body is cut; the rest is the body.
    let Some((&n, rest)) = data.split_first() else { return };
    let n = usize::from(n % 8).min(rest.len());
    let (cut_bytes, body) = rest.split_at(n);
    let cuts: Vec<usize> = cut_bytes.iter().map(|b| usize::from(*b) % 97).collect();
    let whole = run(body, &[]);
    let pieced = run(body, &cuts);
    let bytewise = run(body, &vec![1; body.len()]);
    assert_eq!(whole, pieced, "cut at {cuts:?}");
    assert_eq!(whole, bytewise, "a byte at a time");
    let Ok((events, streams, decoded)) = whole else { return };
    let Some(Event::Metadata(meta)) = events.first() else { panic!("a pack taken starts with its metadata: {events:?}") };
    assert_eq!(streams.len(), meta.files.len());
    let mut sums = vec![0u64; meta.files.len()];
    for e in &events[1..] {
        match e {
            Event::Metadata(_) => panic!("metadata twice"),
            Event::Chunk { file, data } => {
                assert!(matches!(meta.files[*file].op, Op::Upsert { .. }), "a chunk for a delete");
                assert!(data.len() <= macrofiche_contract::limits::CHUNK_DECODED_BYTES_MAX);
                sums[*file] += data.len() as u64;
            }
        }
    }
    for ((f, s), sum) in meta.files.iter().zip(&streams).zip(&sums) {
        assert_eq!(s.bytes, *sum);
        match f.op {
            Op::Upsert { mode, .. } => {
                assert!(s.eof, "an upsert taken without its eof");
                assert!(mode == 0o100644 || mode == 0o100755);
            }
            Op::Delete => assert_eq!((s.bytes, s.eof), (0, false)),
        }
        assert!(macrofiche_contract::names::check_path(&f.path).is_ok());
    }
    assert_eq!(decoded, sums.iter().sum::<u64>());
    assert!(macrofiche_contract::names::valid_branch(&meta.target_branch));
});
