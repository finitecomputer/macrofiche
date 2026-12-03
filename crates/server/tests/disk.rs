//! A real disk: power cuts and a full disk.
//!
//! Power loss (docs/contract.md, section 13: nothing acknowledged is
//! lost): the machine loses power the moment after macrofiche answers,
//! so what was written but not yet flushed to the disk is gone, then it
//! boots and macrofiche starts again. kill -9 (crash.rs) keeps the page
//! cache and so tests renames and locks; this tests what fsync makes
//! durable, as a self-hosted box's VM stopped hard would.
//!
//! The disk is ext4 (a Debian box's) on device-mapper's `flakey` target
//! over a loop device: to cut the power, its table is swapped for one
//! that drops every write, the filesystem unmounted (what the page cache
//! held is dropped, as a power cut drops it), the table swapped back and
//! the filesystem mounted again (its journal replayed). That needs root,
//! so the test is ignored unless asked for, as a user with passwordless
//! sudo: `MACROFICHE_POWERLOSS=1 cargo test -p macrofiche --test disk --
//! --ignored`.

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use common::*;
use macrofiche_testkit::{Key, Macrofiche};
use serde_json::json;

fn sudo(args: &[&str]) -> Output {
    let o = Command::new("sudo").arg("-n").args(args).output().expect("sudo runs");
    assert!(o.status.success(), "sudo {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    o
}

/// An ext4 filesystem on a `flakey` device over a loop device.
struct Disk {
    image: PathBuf,
    dev: String,
    name: String,
    mnt: PathBuf,
    sectors: u64,
}

impl Disk {
    /// A disk of `bytes`, its device named for `tag` and this process.
    fn new(dir: &Path, bytes: u64, tag: &str) -> Disk {
        let image = dir.join("disk.img");
        std::fs::File::create(&image).unwrap().set_len(bytes).unwrap();
        let dev = String::from_utf8(sudo(&["losetup", "--find", "--show", image.to_str().unwrap()]).stdout).unwrap().trim().to_string();
        let name = format!("mf-{tag}-{}", std::process::id());
        let d = Disk { image, dev, name, mnt: dir.join("mnt"), sectors: bytes / 512 };
        sudo(&["dmsetup", "create", &d.name, "--table", &d.table(false)]);
        sudo(&["mkfs.ext4", "-q", &d.mapper()]);
        std::fs::create_dir_all(&d.mnt).unwrap();
        d.mount();
        d
    }

    fn mapper(&self) -> String {
        format!("/dev/mapper/{}", self.name)
    }

    /// `flakey` always up, or always down and dropping writes.
    fn table(&self, drop_writes: bool) -> String {
        let (up, down) = if drop_writes { ("0 180 1 drop_writes", "") } else { ("180 0", "") };
        format!("0 {} flakey {} 0 {up}{down}", self.sectors, self.dev)
    }

    fn load(&self, drop_writes: bool) {
        // --nolockfs: no freeze, which would flush the filesystem first
        sudo(&["dmsetup", "suspend", "--nolockfs", &self.name]);
        sudo(&["dmsetup", "load", &self.name, "--table", &self.table(drop_writes)]);
        sudo(&["dmsetup", "resume", &self.name]);
    }

    fn mount(&self) {
        sudo(&["mount", "-t", "ext4", &self.mapper(), self.mnt.to_str().unwrap()]);
        use std::os::unix::fs::MetadataExt;
        let owner = std::fs::metadata(self.mnt.parent().expect("the mount point's directory")).expect("its directory");
        let me = format!("{}:{}", owner.uid(), owner.gid());
        sudo(&["chown", &me, self.mnt.to_str().unwrap()]);
    }

    /// The power goes: from now every write is dropped, and what was not
    /// on the disk yet never will be.
    fn cut(&self) {
        self.load(true);
    }

    /// The machine boots: the filesystem mounted again from what reached
    /// the disk.
    fn boot(&self) {
        sudo(&["umount", self.mnt.to_str().unwrap()]);
        self.load(false);
        self.mount();
    }
}

impl Drop for Disk {
    fn drop(&mut self) {
        let _ = Command::new("sudo").args(["-n", "umount", self.mnt.to_str().unwrap()]).output();
        let _ = Command::new("sudo").args(["-n", "dmsetup", "remove", &self.name]).output();
        let _ = Command::new("sudo").args(["-n", "losetup", "-d", &self.dev]).output();
        let _ = std::fs::remove_file(&self.image);
    }
}

/// The git client, for pushes.
fn git(dir: &Path, home: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "agent")
        .env("GIT_AUTHOR_EMAIL", "agent@computer.fragment")
        .env("GIT_COMMITTER_NAME", "agent")
        .env("GIT_COMMITTER_EMAIL", "agent@computer.fragment")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

/// After a write is answered: the power goes, macrofiche with it, and the
/// machine boots; macrofiche starts again on what reached the disk.
fn power_cut(fx: Fx, disk: &Disk) -> Fx {
    let Fx { m, key, dir } = fx;
    disk.cut();
    m.kill9();
    disk.boot();
    Fx { m: Macrofiche::restart(&bin(), &dir), key, dir }
}

fn check(lost: &mut Vec<String>, what: &str, ok: bool, detail: String) {
    eprintln!("{} {what}: {detail}", if ok { "kept" } else { "LOST" });
    if !ok {
        lost.push(format!("{what}: {detail}"));
    }
}

// Goal: every write macrofiche acknowledges is still there after the
// power goes the moment after its answer: a commit to a branch, a
// branch made, a fast-forward merge, a restore, a merge commit, a push,
// a repository made and one deleted. Method: each write, then the power
// cut, the filesystem mounted again from what reached the disk,
// macrofiche started on it, and the write read back; each write and its
// check below run on the state the ones before left; fsck at the end.
#[test]
#[ignore = "needs root: MACROFICHE_POWERLOSS=1, passwordless sudo, dm-flakey"]
fn acknowledged_writes_survive_a_power_cut() {
    if std::env::var_os("MACROFICHE_POWERLOSS").is_none() {
        eprintln!("MACROFICHE_POWERLOSS is not set: skipped");
        return;
    }
    let dir = macrofiche_testkit::scratch("powerloss");
    let disk = Disk::new(&dir, 1 << 30, "powerloss");
    let key = Key::generate();
    let cfg = config(&dir, &key, json!({ "state_dir": disk.mnt.join("state") }));
    let mut fx = Fx { m: Macrofiche::start(&bin(), &dir, cfg), key, dir: dir.clone() };
    let mut lost = Vec::new();

    // a repository made
    let repo = fx.create_repo("power--loss");
    fx = power_cut(fx, &disk);
    let a = fx.get(&repo, "branch", "name=main");
    check(&mut lost, "a repository made", a.status == 404 && a.json()["code"] == "branch_not_found", a.to_string());

    // a branch's first commit, then a commit on it
    let c1 = fx.commit_at_head(&repo, &[up("a.txt", b"one\n")]);
    fx = power_cut(fx, &disk);
    let h = fx.head(&repo, "main");
    check(&mut lost, "a branch's first commit", h.as_deref() == Some(c1.as_str()), format!("main at {h:?}, acknowledged {c1}"));
    let c2 = fx.commit_at_head(&repo, &[up("a.txt", b"two\n")]);
    fx = power_cut(fx, &disk);
    let h = fx.head(&repo, "main");
    check(&mut lost, "a commit on main", h.as_deref() == Some(c2.as_str()), format!("main at {h:?}, acknowledged {c2}"));

    // live made at main's head
    let head = fx.head(&repo, "main").unwrap();
    let a = fx.create_branch(&repo, &head, "live", false);
    assert_eq!(a.status, 200, "{a}");
    fx = power_cut(fx, &disk);
    let l = fx.head(&repo, "live");
    check(&mut lost, "a branch made", l.as_deref() == Some(head.as_str()), format!("live at {l:?}, made at {head}"));

    // a deploy: live fast-forwarded to main
    let live = fx.head(&repo, "live").unwrap();
    let c3 = fx.commit_at_head(&repo, &[up("b.txt", b"three\n")]);
    let a = fx.merge_live(&repo, &live, "deploy");
    assert_eq!((a.status, a.json()["result"].as_str()), (200, Some("fast_forward")), "{a}");
    fx = power_cut(fx, &disk);
    let l = fx.head(&repo, "live");
    check(&mut lost, "a fast-forward of live", l.as_deref() == Some(c3.as_str()), format!("live at {l:?}, deployed {c3}"));

    // a rollback: live restored to the commit before
    let live = fx.head(&repo, "live").unwrap();
    let a = fx.restore_live(&repo, &head, &live, "rollback");
    assert_eq!(a.status, 201, "{a}");
    let restored = committed(&a.json()).unwrap();
    fx = power_cut(fx, &disk);
    let l = fx.head(&repo, "live");
    check(&mut lost, "a restore of live", l.as_deref() == Some(restored.as_str()), format!("live at {l:?}, restored {restored}"));

    // a deploy after the rollback: a merge commit
    let live = fx.head(&repo, "live").unwrap();
    fx.commit_at_head(&repo, &[up("c.txt", b"four\n")]);
    let a = fx.merge_live(&repo, &live, "deploy again");
    assert_eq!((a.status, a.json()["result"].as_str()), (200, Some("merge_commit")), "{a}");
    let merged = a.json()["commit_sha"].as_str().unwrap().to_string();
    fx = power_cut(fx, &disk);
    let l = fx.head(&repo, "live");
    check(&mut lost, "a merge commit on live", l.as_deref() == Some(merged.as_str()), format!("live at {l:?}, merged {merged}"));

    // a push that moves main back to a commit it already holds
    let home = macrofiche_testkit::scratch("powerloss-home");
    let token = fx.key.token(ORG, "editor:ab12", &repo, &["git:read", "git:write"], 900);
    let url = format!("http://t:{token}@{}/{repo}.git", fx.m.url.strip_prefix("http://").unwrap());
    git(&home, &home, &["clone", "--quiet", &url, "w"]);
    git(&home.join("w"), &home, &["push", "--quiet", "--force", "origin", &format!("{c2}:refs/heads/main")]);
    assert_eq!(fx.head(&repo, "main").as_deref(), Some(c2.as_str()));
    fx = power_cut(fx, &disk);
    let h = fx.head(&repo, "main");
    check(&mut lost, "a push", h.as_deref() == Some(c2.as_str()), format!("main at {h:?}, pushed {c2}"));

    // a repository deleted
    let gone = fx.create_repo("power--gone");
    let a = fx.call("DELETE", &format!("/api/repos/{gone}"), &gone, &["repo:write"], None);
    assert_eq!(a.status, 200, "{a}");
    fx = power_cut(fx, &disk);
    let a = fx.get(&gone, "branch", "name=main");
    check(&mut lost, "a repository deleted", a.status == 404 && a.json()["code"] == "repository_not_found", a.to_string());

    // a deleted repository keeps only its marked repo.json
    let fsck = fsck_all(&disk.mnt.join("state"));
    assert!(fsck.iter().all(|(p, ok, _)| *ok || !p.join("HEAD").exists()), "fsck: {fsck:?}");
    drop(fx);
    assert!(lost.is_empty(), "acknowledged writes lost to a power cut:\n{}", lost.join("\n"));
}

/// `len` bytes no compressor shrinks, different for each `seed`.
fn noise(seed: u64, len: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

// Goal: a full disk refuses writes and loses nothing acknowledged: a write
// it cannot make is refused, never answered 201 without landing, and
// never moves a branch while refused; reads go on; once space is freed
// the next write lands with nothing left in its way; a restart opens the
// state whole, every acknowledged commit on its branch, fsck clean.
// Method: a 96 MiB ext4 disk filled by a file, commits of 256 KiB of
// noise until twenty have been tried, a branch made and a deploy merge
// tried on it too; then the filler removed, a commit, a kill -9 and a
// restart.
#[test]
#[ignore = "needs root: MACROFICHE_POWERLOSS=1, passwordless sudo, dm-flakey"]
fn a_full_disk_refuses_writes_and_recovers() {
    use std::io::Write;
    if std::env::var_os("MACROFICHE_POWERLOSS").is_none() {
        eprintln!("MACROFICHE_POWERLOSS is not set: skipped");
        return;
    }
    let dir = macrofiche_testkit::scratch("fulldisk");
    let disk = Disk::new(&dir, 96 << 20, "fulldisk");
    let key = Key::generate();
    let cfg = config(&dir, &key, json!({ "state_dir": disk.mnt.join("state") }));
    let fx = Fx { m: Macrofiche::start(&bin(), &dir, cfg), key, dir: dir.clone() };
    let repo = fx.create_repo("full--disk");
    let mut acked = vec![fx.commit_at_head(&repo, &[up("seed.txt", b"seed")])];
    assert_eq!(fx.create_branch(&repo, &acked[0], "live", false).status, 200);
    let filler = disk.mnt.join("filler");
    {
        let mut f = std::fs::File::create(&filler).unwrap();
        let chunk = noise(0, 1 << 20);
        // Bounded by the disk: it fills.
        while f.write_all(&chunk).is_ok() {}
        let _ = f.sync_all();
    }
    let mut seen = std::collections::BTreeMap::new();
    let mut faults = Vec::new();
    for i in 1..=20u64 {
        let head = fx.head(&repo, "main");
        let a = fx.commit(&repo, head.as_deref(), &[up(&format!("f{i}.bin"), &noise(i, 256 << 10))]);
        *seen.entry(a.status).or_insert(0) += 1;
        let now = fx.head(&repo, "main");
        match a.status {
            201 => {
                let c = committed(&a.json()).unwrap();
                if now.as_deref() != Some(c.as_str()) {
                    faults.push(format!("commit {i}: 201 for {c}, main at {now:?}"));
                }
                acked.push(c);
            }
            _ if now != head => faults.push(format!("commit {i}: {a} but main moved from {head:?} to {now:?}")),
            500..=599 => {}
            _ => faults.push(format!("commit {i}: {a}")),
        }
    }
    let live = fx.head(&repo, "live");
    let m = fx.merge_live(&repo, live.as_deref().unwrap(), "deploy on a full disk");
    let b = fx.create_branch(&repo, &acked[0], "preview-full", false);
    eprintln!("on a full disk: commits {seen:?}; a merge {}; a branch {}", m.status, b.status);
    let now_live = fx.head(&repo, "live");
    if m.status != 200 && now_live != live {
        faults.push(format!("a merge refused ({m}) moved live to {now_live:?}"));
    }
    // reads go on
    assert_eq!(fx.read(&repo, "seed.txt", "main").as_deref(), Some(&b"seed"[..]));
    assert!(!fx.list(&repo, "main", 100).is_empty());
    // space freed: the next write lands, and survives a restart
    std::fs::remove_file(&filler).unwrap();
    let after = fx.commit_at_head(&repo, &[up("after.txt", b"room again")]);
    acked.push(after.clone());
    let fx = fx.restart();
    assert_eq!(fx.head(&repo, "main").as_deref(), Some(after.as_str()));
    let history = fx.shas(&repo, "main", 100);
    for c in &acked {
        if !history.contains(c) {
            faults.push(format!("acknowledged {c} is not in main's history"));
        }
    }
    let fsck = fsck_all(&disk.mnt.join("state"));
    assert!(fsck.iter().all(|(_, ok, _)| *ok), "fsck: {fsck:?}");
    assert!(faults.is_empty(), "a full disk:\n{}", faults.join("\n"));
}
