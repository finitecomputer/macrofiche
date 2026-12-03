//! Model-based: random sequences of the API's writes and reads against a
//! model of what the store must hold, with kill -9s and restarts between
//! steps and inside writes. After every step the answer is the one the
//! model predicts (its status, its kind), and the branches it touched
//! read back as the model holds them: every file's bytes, the listing,
//! each path's last commit by git's rule, the history.
//!
//! The model is plain: a tree is a map of path to bytes, a commit its
//! tree and parents, a branch its commit. Merges are file by file from
//! the merge base, as git's are for the files written here: each one line
//! and every write's bytes unique, so no rename is ever detected and two
//! sides changing one file always conflict. Where the model cannot tell
//! (more than one best merge base, a file and a directory of one name
//! meeting in a merge) it takes the store's answer and checks that it is
//! consistent.
//!
//! A run repeats by its seed, but for where a kill lands in a write (which
//! may be before or after it) and for writes the server's clock makes
//! equal or not (two restores of one base in the same second share a sha): `MACROFICHE_MODEL_SEEDS` (a list,
//! or `a..b`; default `1..4`) and `MACROFICHE_MODEL_STEPS` (default 120).
//! A failure prints the seed and the steps that led to it.

mod common;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::Duration;

use common::*;
use macrofiche_testkit::{request, Answer, Macrofiche, Send, Sink};
use serde_json::{json, Value};

type Tree = BTreeMap<String, Vec<u8>>;

/// SplitMix64: a seeded stream, so a run repeats exactly.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn pick<'a, T>(&mut self, v: &'a [T]) -> &'a T {
        &v[self.below(v.len())]
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

/// Paths that clash as files and directories: `g` and `g/h/i`, `posts`
/// and `posts/1`, `d` and `d/e`.
const PATHS: &[&str] = &["a", "b", "d", "d/e", "d/f", "g", "g/h/i", "posts", "posts/1", "posts/2"];
const BRANCHES: &[&str] = &["main", "live", "feat"];
const REPOS: &[&str] = &["m0", "m1", "m2"];

#[derive(Clone)]
struct Commit {
    tree: Tree,
    parents: Vec<String>,
}

#[derive(Default)]
struct Repo {
    branches: BTreeMap<String, String>,
    commits: HashMap<String, Commit>,
    /// Commits in the order the model learnt them: picks come from here,
    /// never from an order of shas (which hold the server's clock).
    order: Vec<String>,
}

impl Repo {
    fn ancestors(&self, c: &str) -> BTreeSet<String> {
        let mut seen = BTreeSet::new();
        let mut stack = vec![c.to_string()];
        while let Some(x) = stack.pop() {
            if seen.insert(x.clone()) {
                stack.extend(self.commits[&x].parents.iter().cloned());
            }
        }
        seen
    }

    /// git's merge bases: the common ancestors no other common ancestor
    /// descends from.
    fn merge_bases(&self, a: &str, b: &str) -> Vec<String> {
        let common: BTreeSet<String> = self.ancestors(a).intersection(&self.ancestors(b)).cloned().collect();
        common.iter().filter(|c| !common.iter().any(|o| o != *c && self.ancestors(o).contains(*c))).cloned().collect()
    }

    /// git's last commit of `path` from `c`: the first parent whose entry
    /// is the same, followed; else `c` itself.
    fn last_commit(&self, c: &str, path: &str) -> String {
        let mut cur = c.to_string();
        loop {
            let commit = &self.commits[&cur];
            let mine = commit.tree.get(path);
            match commit.parents.iter().find(|p| self.commits[*p].tree.get(path) == mine) {
                Some(p) => cur = p.clone(),
                None => return cur,
            }
        }
    }
}

/// A file and, in the same tree, a file under it.
fn dir_file_clash(t: &Tree) -> bool {
    t.keys().any(|p| t.keys().any(|q| q.len() > p.len() && q.starts_with(p.as_str()) && q.as_bytes()[p.len()] == b'/'))
}

/// What a commit pack must do, as the store's contract has it (5.8):
/// deletes first, then upserts; a path removed that the pack does not
/// delete, or a file and a file under it written together, is a conflict.
fn apply(parent: &Tree, changes: &[(String, Option<Vec<u8>>)]) -> Result<Tree, &'static str> {
    let ups: Vec<&String> = changes.iter().filter(|c| c.1.is_some()).map(|c| &c.0).collect();
    if ups.iter().any(|p| ups.iter().any(|q| q.len() > p.len() && q.starts_with(p.as_str()) && q.as_bytes()[p.len()] == b'/')) {
        return Err("path_conflict");
    }
    let deletes: BTreeSet<&String> = changes.iter().filter(|c| c.1.is_none()).map(|c| &c.0).collect();
    let under = |t: &Tree, d: &str| t.keys().filter(|p| p.len() > d.len() && p.starts_with(d) && p.as_bytes()[d.len()] == b'/').cloned().collect::<Vec<_>>();
    let mut t = parent.clone();
    for d in &deletes {
        t.remove(*d);
        for p in under(&t, d) {
            t.remove(&p);
        }
    }
    for (p, bytes) in changes {
        let Some(bytes) = bytes else { continue };
        // a file where a directory of the path is, or a directory where
        // the path is, goes
        let mut at = 0;
        while let Some(i) = p[at..].find('/') {
            t.remove(&p[..at + i]);
            at += i + 1;
        }
        for q in under(&t, p) {
            t.remove(&q);
        }
        t.insert(p.clone(), bytes.clone());
    }
    // a path the commit lacks that the pack did not delete was lost
    if parent.keys().any(|k| !t.contains_key(k) && !deletes.contains(k)) {
        return Err("path_conflict");
    }
    Ok(t)
}

/// A three-way merge file by file; `None` when a file conflicts.
fn merge3(base: &Tree, ours: &Tree, theirs: &Tree) -> Option<Tree> {
    let paths: BTreeSet<&String> = base.keys().chain(ours.keys()).chain(theirs.keys()).collect();
    let mut out = Tree::new();
    for p in paths {
        let (b, o, t) = (base.get(p), ours.get(p), theirs.get(p));
        let r = if o == t {
            o
        } else if o == b {
            t
        } else if t == b {
            o
        } else {
            return None;
        };
        if let Some(r) = r {
            out.insert(p.clone(), r.clone());
        }
    }
    Some(out)
}

struct Run {
    rng: Rng,
    fx: Option<Fx>,
    repos: BTreeMap<String, Option<Repo>>,
    serial: u64,
    log: Vec<String>,
}

impl Run {
    fn fx(&self) -> &Fx {
        self.fx.as_ref().expect("a server")
    }

    fn fail(&self, why: String) -> ! {
        panic!("{why}\nsteps:\n  {}", self.log.join("\n  "))
    }

    fn expect(&self, ok: bool, what: &str, a: &Answer) {
        if !ok {
            self.fail(format!("{what}: {a}"));
        }
    }

    fn bytes(&mut self, path: &str) -> Vec<u8> {
        self.serial += 1;
        format!("{path} v{}\n", self.serial).into_bytes()
    }

    fn repo(&self, name: &str) -> Option<&Repo> {
        self.repos.get(name).and_then(Option::as_ref)
    }

    fn live_repo(&mut self) -> Option<String> {
        let live: Vec<String> = self.repos.iter().filter(|(_, r)| r.is_some()).map(|(n, _)| n.clone()).collect();
        (!live.is_empty()).then(|| self.rng.pick(&live).clone())
    }

    fn restart(&mut self, graceful: bool) {
        let Fx { m, key, dir } = self.fx.take().expect("a server");
        if graceful {
            m.stop();
        } else {
            m.kill9();
        }
        self.fx = Some(Fx { m: Macrofiche::restart(&bin(), &dir), key, dir });
    }

    /// Every branch of `name` reads back as the model holds it.
    fn check_repo(&mut self, name: &str) {
        let Some(repo) = self.repo(name) else {
            let a = self.fx().get(name, "branch", "name=main");
            self.expect(a.status == 404 && a.json()["code"] == "repository_not_found", &format!("{name} is gone"), &a);
            return;
        };
        let branches: Vec<(String, String)> = repo.branches.iter().map(|(b, c)| (b.clone(), c.clone())).collect();
        for b in BRANCHES {
            let head = self.fx().head(name, b);
            let want = repo.branches.get(*b);
            if head.as_ref() != want {
                self.fail(format!("{name} {b}: the store has {head:?}, the model {want:?}"));
            }
        }
        for (b, c) in branches {
            self.check_commit(name, &b, &c);
        }
    }

    fn check_commit(&mut self, name: &str, branch: &str, c: &str) {
        let fx = self.fx();
        let repo = self.repo(name).expect("a repo");
        let tree = &repo.commits[c].tree;
        let listed = fx.list(name, c, 4);
        let paths: Vec<&str> = listed.iter().map(|e| e.0.as_str()).collect();
        let want: Vec<&str> = tree.keys().map(String::as_str).collect();
        if paths != want {
            self.fail(format!("{name} {branch} at {c}: listed {paths:?}, the model {want:?}"));
        }
        for (path, size, last) in &listed {
            let bytes = &tree[path];
            let model_last = repo.last_commit(c, path);
            if *size != bytes.len() as u64 || *last != model_last {
                self.fail(format!("{name} {branch} {path}: size {size} last {last}, the model {} {model_last}", bytes.len()));
            }
            let got = fx.read(name, path, c);
            if got.as_ref() != Some(bytes) {
                self.fail(format!("{name} {branch} {path}: read {:?}", got.map(|g| String::from_utf8_lossy(&g).into_owned())));
            }
        }
        let listed = fx.history(name, c, 100);
        for h in &listed {
            let sha = h["sha"].as_str().unwrap();
            let parents: Vec<String> = h["parent_shas"].as_array().unwrap().iter().map(|p| p.as_str().unwrap().to_string()).collect();
            if repo.commits.get(sha).is_some_and(|m| m.parents != parents) {
                self.fail(format!("{name} {branch}: {sha}'s parents {parents:?}, the model {:?}", repo.commits[sha].parents));
            }
        }
        let history: BTreeSet<String> = listed.iter().map(|h| h["sha"].as_str().unwrap().to_string()).collect();
        let ancestors = repo.ancestors(c);
        if ancestors.len() <= 100 && history != ancestors {
            self.fail(format!("{name} {branch}: history {history:?}, the model {ancestors:?}"));
        }
    }

    fn step(&mut self) {
        match self.rng.below(100) {
            0..=4 => self.create_repo(),
            5 => self.delete_repo(),
            6..=44 => self.commit_pack(false),
            45..=49 => self.commit_pack(true),
            50..=57 => self.create_branch(),
            58..=72 => self.merge(),
            73..=80 => self.restore(),
            81..=84 => self.preview(),
            85..=89 => {
                self.log.push("kill -9, restart".into());
                self.restart(false);
            }
            90..=91 => {
                self.log.push("SIGTERM, restart".into());
                self.restart(true);
            }
            _ => {
                if let Some(r) = self.live_repo() {
                    self.log.push(format!("check {r}"));
                    self.check_repo(&r);
                }
            }
        }
    }

    fn create_repo(&mut self) {
        let name = self.rng.pick(REPOS).to_string();
        let a = self.fx().create(&name);
        self.log.push(format!("create {name}: {}", a.status));
        match self.repos.get(&name) {
            None => {
                self.expect(a.status == 200, "a create", &a);
                self.repos.insert(name, Some(Repo::default()));
            }
            Some(Some(_)) => self.expect(a.status == 409 && a.json()["code"] == "repository_exists", "a create again", &a),
            Some(None) => self.expect(a.status == 409 && a.json()["code"] == "repository_deleted", "a deleted name", &a),
        }
    }

    fn delete_repo(&mut self) {
        let name = self.rng.pick(REPOS).to_string();
        let a = self.fx().call("DELETE", &format!("/api/repos/{name}"), &name, &["repo:write"], None);
        self.log.push(format!("delete {name}: {}", a.status));
        match self.repos.get(&name) {
            None => self.expect(a.status == 404, "a delete of nothing", &a),
            Some(Some(_)) => {
                self.expect(a.status == 200, "a delete", &a);
                self.repos.insert(name.clone(), None);
                self.check_repo(&name);
            }
            Some(None) => self.expect(a.status == 409 && a.json()["code"] == "repository_deleted", "a delete again", &a),
        }
    }

    fn commit_pack(&mut self, killed: bool) {
        let Some(name) = self.live_repo() else { return };
        let branch = self.rng.pick(BRANCHES).to_string();
        let tip = self.repo(&name).unwrap().branches.get(&branch).cloned();
        let n = 1 + self.rng.below(4);
        let mut changes: Vec<(String, Option<Vec<u8>>)> = Vec::new();
        for _ in 0..n {
            let p = self.rng.pick(PATHS).to_string();
            if changes.iter().any(|c| c.0 == p) {
                continue;
            }
            let bytes = if self.rng.chance(25) { None } else { Some(self.bytes(&p)) };
            changes.push((p, bytes));
        }
        if self.rng.chance(10) {
            // the bytes the branch holds already
            if let Some(t) = tip.as_ref().map(|t| self.repo(&name).unwrap().commits[t].tree.clone()) {
                if let Some((p, b)) = t.iter().next() {
                    changes = vec![(p.clone(), Some(b.clone()))];
                }
            }
        }
        // what it expects of the branch: its tip (or absent), a stale sha,
        // or nothing
        let expected = match self.rng.below(10) {
            0 => Some("0123456789abcdef0123456789abcdef01234567".to_string()),
            1 => None,
            2 => Some(String::new()),
            _ => Some(tip.clone().unwrap_or_default()),
        };
        let cas_ok = match expected.as_deref() {
            None => true,
            Some("") => tip.is_none(),
            Some(x) => tip.as_deref() == Some(x),
        };
        let parent_tree = tip.as_ref().map(|t| self.repo(&name).unwrap().commits[t].tree.clone()).unwrap_or_default();
        let predicted = apply(&parent_tree, &changes);
        let pack_changes: Vec<Change<'_>> = changes.iter().map(|(p, b)| match b {
            Some(b) => up(p, b),
            None => Change::Delete { path: p },
        }).collect();
        let body = commit_pack(&branch, expected.as_deref(), "model", ("fragment/1a2b3c4d", "1a2b3c4d@users.fragment"), &pack_changes);
        let what = format!("pack {name} {branch} {:?} expecting {expected:?}", changes.iter().map(|(p, b)| format!("{}{p}", if b.is_some() { "+" } else { "-" })).collect::<Vec<_>>());
        if killed {
            // the server killed while the pack is on its way or being written
            let (url, token) = (self.fx().m.url.clone(), self.fx().token(&name, &["git:write"]));
            let path = Fx::repo_path(&name, "commit-pack");
            let sender = std::thread::spawn(move || {
                request(&url, "POST", &path, &[("authorization", &format!("Bearer {token}")), ("content-type", "application/x-ndjson")], Send::Bytes(&body), Sink::Keep)
            });
            std::thread::sleep(Duration::from_millis(self.rng.below(25) as u64));
            self.restart(false);
            let answer = sender.join().unwrap().ok();
            let answered = answer.as_ref().map(|a| a.status);
            let acked = answer.as_ref().filter(|a| a.status == 201).and_then(|a| committed(&a.json()));
            let head = self.fx().head(&name, &branch);
            if acked.is_some() && head != acked {
                self.fail(format!("{what}: acknowledged {acked:?}, the branch at {head:?} after the kill"));
            }
            self.log.push(format!("{what}, killed mid-write (answered {answered:?}): {head:?}"));
            if head == tip {
                // it did not land (or landed nothing): nothing to adopt
                if answered == Some(201) {
                    self.fail(format!("{what}: acknowledged, then lost to a kill"));
                }
                return;
            }
            let ok = cas_ok && predicted.as_ref().is_ok_and(|t| *t != parent_tree);
            let new = head.unwrap_or_else(|| self.fail(format!("{what}: the branch is gone after a kill")));
            if !ok {
                self.fail(format!("{what}: a refused pack moved the branch to {new}"));
            }
            self.adopt_commit(&name, &branch, &new, predicted.unwrap(), tip.into_iter().collect());
            return;
        }
        let a = self.fx().pack(&name, &body);
        self.log.push(format!("{what}: {}", a.status));
        if !cas_ok {
            self.expect(a.status == 409, &what, &a);
            return;
        }
        match predicted {
            Err(code) => self.expect(a.status == 400 && a.json()["code"] == code, &what, &a),
            Ok(t) if t == parent_tree => self.expect(a.status == 412, &what, &a),
            Ok(t) => {
                self.expect(a.status == 201, &what, &a);
                let new = committed(&a.json()).unwrap();
                self.adopt_commit(&name, &branch, &new, t, tip.into_iter().collect());
            }
        }
    }

    fn adopt_commit(&mut self, name: &str, branch: &str, new: &str, tree: Tree, parents: Vec<String>) {
        let repo = self.repos.get_mut(name).unwrap().as_mut().unwrap();
        if repo.commits.insert(new.to_string(), Commit { tree, parents }).is_none() {
            repo.order.push(new.to_string());
        }
        repo.branches.insert(branch.to_string(), new.to_string());
        self.check_commit(name, branch, new);
    }

    fn create_branch(&mut self) {
        let Some(name) = self.live_repo() else { return };
        let target = self.rng.pick(BRANCHES).to_string();
        let repo = self.repo(&name).unwrap();
        let mut bases: Vec<String> = repo.branches.keys().cloned().collect();
        bases.extend(repo.order.iter().take(3).cloned());
        bases.push("nope".into());
        let exists = repo.branches.contains_key(&target);
        let base = self.rng.pick(&bases).clone();
        let repo = self.repo(&name).unwrap();
        let at = repo.branches.get(&base).cloned().or_else(|| repo.commits.contains_key(&base).then(|| base.clone()));
        let a = self.fx().create_branch(&name, &base, &target, false);
        let what = format!("branch {name} {target} at {base}");
        self.log.push(format!("{what}: {}", a.status));
        match (at, exists) {
            (None, _) => self.expect(a.status == 404, &what, &a),
            (Some(_), true) => self.expect(a.status == 409, &what, &a),
            (Some(c), false) => {
                self.expect(a.status == 200 && a.json()["commit_sha"] == c.as_str(), &what, &a);
                self.repos.get_mut(&name).unwrap().as_mut().unwrap().branches.insert(target.clone(), c.clone());
                self.check_commit(&name, &target, &c);
            }
        }
    }

    /// The merge's decision as the model sees it: `Err` when it can't tell.
    fn decide(&self, name: &str, target: &str, source: &str, strategy: &str, squash: bool) -> Result<(&'static str, Option<Tree>), ()> {
        let repo = self.repo(name).unwrap();
        let bases = repo.merge_bases(target, source);
        let base = match bases.as_slice() {
            [] => return Ok(("unrelated", None)),
            [b] => b.clone(),
            // several best bases: the branches diverged
            _ if strategy == "ff_only" => return Ok(("not_fast_forward", None)),
            _ => return Err(()),
        };
        if base == source {
            return Ok(("no_op", None));
        }
        if base == target && strategy != "merge" && !squash {
            return Ok(("fast_forward", None));
        }
        if base != target && strategy == "ff_only" {
            return Ok(("not_fast_forward", None));
        }
        let t = |c: &str| &repo.commits[c].tree;
        match merge3(t(&base), t(target), t(source)) {
            None => Ok(("conflict", None)),
            Some(m) if dir_file_clash(&m) => Err(()),
            Some(m) if squash && m == *t(target) => Ok(("unchanged", None)),
            Some(m) => Ok((if squash { "squash" } else { "merge_commit" }, Some(m))),
        }
    }

    fn merge(&mut self) {
        let Some(name) = self.live_repo() else { return };
        let target = self.rng.pick(BRANCHES).to_string();
        let source = self.rng.pick(BRANCHES).to_string();
        let strategy = *self.rng.pick(&["ff_prefer", "ff_prefer", "merge", "ff_only"]);
        let squash = strategy != "ff_only" && self.rng.chance(15);
        let stale = self.rng.chance(10);
        let repo = self.repo(&name).unwrap();
        let (t, s) = (repo.branches.get(&target).cloned(), repo.branches.get(&source).cloned());
        let mut body = json!({ "target_branch": target, "source_ref": source, "strategy": strategy, "squash": squash, "commit_message": "model merge" });
        if let Some(t) = &t {
            body["expected_target_sha"] = if stale { "0123456789abcdef0123456789abcdef01234567".into() } else { Value::from(t.as_str()) };
        }
        let a = self.fx().post_json(&name, "merge", &body);
        let what = format!("merge {name} {source} into {target} {strategy}{}{}", if squash { " squash" } else { "" }, if stale { " stale" } else { "" });
        self.log.push(format!("{what}: {} {}", a.status, a.json()["result"].as_str().or(a.json()["code"].as_str()).unwrap_or("")));
        let (Some(t), Some(s)) = (t, s) else {
            return self.expect(a.status == 404, &what, &a);
        };
        if stale {
            return self.expect(a.status == 409 && a.json()["conflict_type"] == "target_moved", &what, &a);
        }
        let decision = self.decide(&name, &t, &s, strategy, squash);
        let kind = match decision {
            Err(()) => {
                // the store's answer, taken: a merge's own (made, or 409
                // merge_conflict), never a fast-forward of diverged branches
                let conflict = a.status == 409 && a.json()["conflict_type"] == "merge_conflict";
                let unchanged = squash && a.status == 412;
                self.expect(conflict || unchanged || (a.status == 200 && a.json()["result"] != "fast_forward" && a.json()["result"] != "no_op"), &what, &a);
                if a.status == 200 && a.json()["commit_sha"] != t.as_str() {
                    let new = a.json()["commit_sha"].as_str().unwrap().to_string();
                    let parents = if a.json()["result"] == "fast_forward" { None } else { Some(if squash { vec![t.clone()] } else { vec![t.clone(), s.clone()] }) };
                    match parents {
                        None => {
                            self.repos.get_mut(&name).unwrap().as_mut().unwrap().branches.insert(target.clone(), s.clone());
                        }
                        Some(parents) => {
                            let tree = self.read_tree(&name, &new);
                            self.adopt_commit(&name, &target, &new, tree, parents);
                        }
                    }
                }
                return;
            }
            Ok(d) => d,
        };
        match kind {
            ("unrelated", _) => self.expect(a.status == 400 && a.json()["code"] == "unrelated_histories", &what, &a),
            ("no_op", _) => self.expect(a.status == 200 && a.json()["result"] == "no_op" && a.json()["commit_sha"] == t.as_str(), &what, &a),
            ("fast_forward", _) => {
                self.expect(a.status == 200 && a.json()["result"] == "fast_forward" && a.json()["commit_sha"] == s.as_str(), &what, &a);
                self.repos.get_mut(&name).unwrap().as_mut().unwrap().branches.insert(target.clone(), s.clone());
                self.check_commit(&name, &target, &s);
            }
            ("not_fast_forward", _) => self.expect(a.status == 409 && a.json()["conflict_type"] == "not_fast_forward", &what, &a),
            ("conflict", _) => self.expect(a.status == 409 && a.json()["conflict_type"] == "merge_conflict", &what, &a),
            ("unchanged", _) => self.expect(a.status == 412, &what, &a),
            (k, Some(tree)) => {
                self.expect(a.status == 200 && a.json()["result"] == k, &what, &a);
                let new = a.json()["commit_sha"].as_str().unwrap().to_string();
                let parents = if squash { vec![t.clone()] } else { vec![t.clone(), s.clone()] };
                self.adopt_commit(&name, &target, &new, tree, parents);
            }
            (k, None) => self.fail(format!("{what}: the model's {k} without a tree")),
        }
    }

    /// A commit's tree as the store lists it (for a merge the model could
    /// not predict).
    fn read_tree(&self, name: &str, c: &str) -> Tree {
        let fx = self.fx();
        fx.list(name, c, 100).into_iter().map(|(p, _, _)| {
            let b = fx.read(name, &p, c).unwrap();
            (p, b)
        }).collect()
    }

    fn preview(&mut self) {
        let Some(name) = self.live_repo() else { return };
        let (target, source) = (self.rng.pick(BRANCHES).to_string(), self.rng.pick(BRANCHES).to_string());
        let a = self.fx().get(&name, "merge/preview", &format!("source_branch={source}&target_branch={target}"));
        let what = format!("preview {name} {source} into {target}");
        self.log.push(format!("{what}: {} {}", a.status, a.json()["result"].as_str().unwrap_or("")));
        let repo = self.repo(&name).unwrap();
        let (Some(t), Some(s)) = (repo.branches.get(&target).cloned(), repo.branches.get(&source).cloned()) else {
            return self.expect(a.status == 404, &what, &a);
        };
        match self.decide(&name, &t, &s, "ff_prefer", false) {
            Err(()) => {}
            Ok(("unrelated", _)) => self.expect(a.status == 400, &what, &a),
            Ok(("conflict", _)) => self.expect(a.status == 200 && a.json()["status"] == "conflicted", &what, &a),
            Ok((k, _)) => self.expect(a.status == 200 && a.json()["status"] == "clean" && a.json()["result"] == k, &what, &a),
        }
    }

    fn restore(&mut self) {
        let Some(name) = self.live_repo() else { return };
        let target = self.rng.pick(BRANCHES).to_string();
        let repo = self.repo(&name).unwrap();
        let tip = repo.branches.get(&target).cloned();
        let mut bases: Vec<String> = repo.order.clone();
        bases.push("0123456789abcdef0123456789abcdef01234567".into());
        let base = self.rng.pick(&bases).clone();
        let expected = tip.clone().unwrap_or_else(|| "0123456789abcdef0123456789abcdef01234567".into());
        let line = json!({ "metadata": { "target_branch": target, "base_ref": base, "expected_target_sha": expected, "commit_message": "model restore" } });
        let a = self.fx().call("POST", &Fx::repo_path(&name, "restore-commit"), &name, &["git:write"], Some(("application/x-ndjson", format!("{line}\n").as_bytes())));
        let what = format!("restore {name} {target} to {base}");
        self.log.push(format!("{what}: {}", a.status));
        let Some(tip) = tip else {
            return self.expect(a.status == 404, &what, &a);
        };
        let repo = self.repo(&name).unwrap();
        let known = repo.commits.contains_key(&base);
        if !known || base == tip || !repo.ancestors(&tip).contains(&base) || repo.commits[&base].tree == repo.commits[&tip].tree {
            return self.expect(a.status == 412, &what, &a);
        }
        self.expect(a.status == 201, &what, &a);
        let new = committed(&a.json()).unwrap();
        let tree = repo.commits[&base].tree.clone();
        self.adopt_commit(&name, &target, &new, tree, vec![tip]);
    }
}

fn seeds() -> Vec<u64> {
    let s = std::env::var("MACROFICHE_MODEL_SEEDS").unwrap_or_else(|_| "1..4".into());
    match s.split_once("..") {
        Some((a, b)) => (a.parse().unwrap()..b.parse().unwrap()).collect(),
        None => s.split(',').map(|x| x.trim().parse().unwrap()).collect(),
    }
}

// Goal: whatever order of writes, reads, kill -9s and restarts a client
// meets, the store answers as its contract says and holds exactly what
// it acknowledged: no write half-landed, none lost, none that changed a
// path it did not name, every last commit git's. Method: seeded random
// sequences against the model above (see its header for the knobs);
// fsck of every repository at each seed's end.
#[test]
fn random_sequences_match_the_model() {
    let steps: usize = std::env::var("MACROFICHE_MODEL_STEPS").ok().and_then(|s| s.parse().ok()).unwrap_or(120);
    for seed in seeds() {
        let mut run = Run { rng: Rng(seed), fx: Some(Fx::start(&format!("model-{seed}"))), repos: BTreeMap::new(), serial: 0, log: vec![format!("seed {seed}")] };
        for _ in 0..steps {
            run.step();
        }
        let names: Vec<String> = run.repos.keys().cloned().collect();
        for n in names {
            run.check_repo(&n);
        }
        // a deleted repository keeps only its marked repo.json
        let fsck = run.fx().fsck_all();
        if let Some((p, _, e)) = fsck.iter().find(|(p, ok, _)| !ok && p.join("HEAD").exists()) {
            run.fail(format!("fsck {}: {e}", p.display()));
        }
        eprintln!("seed {seed}: {steps} steps, {} repos, {} commits", run.repos.len(), run.repos.values().flatten().map(|r| r.commits.len()).sum::<usize>());
    }
}
