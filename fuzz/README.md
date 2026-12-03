# fuzz: libFuzzer harnesses

The parsers macrofiche runs on what arrives from the network or the disk,
each with the properties it must keep, for `cargo fuzz` (nightly). A
workspace of its own, so the service's pins and profile stay as they are.

| Target | What it reads | Properties |
|---|---|---|
| `pack` | a commit pack's body (`macrofiche-pack`), cut into pieces the input chooses | never panics; how the body is cut changes nothing; a pack taken is whole (every upsert ended, bytes add up, no chunk for a delete) |
| `names` | query strings, path segments, cursors, org, repo, branch and file names, expected shas (`macrofiche-contract`) | never panics; a cursor read back encodes to one that reads the same; a path taken is quoted for fast-import so git's own unquoting gives it back |
| `time` | any second a commit can carry (`rfc3339`, `http_date`) | never panics: a pushed commit's dates are its pusher's; a time with a four-digit year reads back as its second |
| `token` | a bearer token whole, or a header and claims signed with a fixed org key (`macrofiche-auth`) | never panics; a token taken is alive, at most an hour ahead, its org's, with a repo claim where its scopes need one |
| `git_output` | `ls-tree`, `diff-tree`, `merge-tree`, `cat-file`, raw commits, `rev-list`, `for-each-ref` output (`macrofiche-git::parse`) | never panics; each keeps to its bound. A pushed commit's headers, message and paths are its pusher's |
| `record` | the last-commit index's records (`macrofiche-store::lastcommit`), a chain of them | never panics; a record read writes back to bytes that read the same; a snapshot alone rebuilds to its own map; a chain rebuilds or is refused |
| `smart` | smart HTTP's paths and `Authorization` forms (`macrofiche::smart`) | never panics; a path taken names a valid repository and one of git's three endpoints |

## Running

```sh
rustup toolchain install nightly --profile minimal
cargo install cargo-fuzz --version 0.13.2 --locked
cd fuzz
tar -xzf corpus.tar.gz    # corpus/<target>/, the last campaign's
cargo +nightly fuzz run pack corpus/pack seeds/pack -- -dict=pack.dict -max_total_time=600
cargo +nightly fuzz run time corpus/time seeds/time -- -max_len=8
```

`seeds/` holds hand-written inputs (fragment's own pack, the shapes in
the unit tests). `corpus.tar.gz` is the minimized corpus of the campaign
below: `tar -xzf corpus.tar.gz` makes `corpus/<target>/` (ignored by
git), which a run grows; `cargo +nightly fuzz cmin <target>
corpus/<target>` shrinks it again before the tarball is made anew. A
crash's input lands in `artifacts/<target>/`; `cargo +nightly fuzz tmin`
minimizes it, and each one becomes a regression test beside the code it
broke.

## Campaigns

**2026-12-03**, an arm64 Debian VM (8 cores), the seven targets side by
side for 75 minutes each, one worker each, AddressSanitizer on:

| Target | Runs | Coverage (edges) | Corpus after `cmin` |
|---|---|---|---|
| `pack` | 36,755,384 | 2,965 | 2,418 inputs |
| `names` | 260,043,944 | 1,119 | 812 |
| `time` | 1,594,126,775 | 50 | 2 (seeds) |
| `token` | 71,256,225 | 2,530 | 2,380 |
| `git_output` | 210,615,299 | 1,275 | 1,644 |
| `record` | 42,805,654 | 680 | 768 |
| `smart` | 234,190,442 | 487 | 419 |

Found: `time` panics on `main` for any second past the year 9999 (6
runs); a pushed commit's date took the server down (fixed with its own
PR and test). Nothing else in 2.45 billion runs.
