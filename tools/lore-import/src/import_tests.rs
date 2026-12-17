//! The import loop against an in-memory Target that keeps its state across runs, a real temp
//! git repository (built with plumbing) and the repository itself as the instance (the git checkout).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};

use crate::git::Sha;
use crate::git_tests::{raw, Repo, DATE};
use crate::import::{check_path, lore_message, run, Options};
use crate::lore::{is_nothing_staged, parse_last_copied, status_has_staged, trailer_sha, Committed, Target};

type Files = BTreeMap<String, Vec<u8>>;

/// A Lore stand-in: `pushed` is the server, `local` the unpushed commits of this instance.
struct Fake {
    instance: PathBuf,
    pushed: Vec<String>,
    local: Vec<String>,
    snapshot: Files,
    staged: Vec<String>,
    case_flags: Vec<bool>,
    pushes: usize,
    fail_push: Option<usize>,
    has_staged: bool,
}

impl Fake {
    fn new(instance: &Path) -> Self {
        Fake {
            instance: instance.to_path_buf(),
            pushed: vec![],
            local: vec![],
            snapshot: Files::new(),
            staged: vec![],
            case_flags: vec![],
            pushes: 0,
            fail_push: None,
            has_staged: false,
        }
    }
}

impl Target for Fake {
    fn last_copied(&mut self) -> Result<Option<Sha>> {
        // The real adapter reads the local history: pushed and unpushed commits.
        match self.pushed.iter().chain(self.local.iter()).last() {
            None => Ok(None),
            Some(m) => trailer_sha(m, (self.pushed.len() + self.local.len()) as u64).map(Some),
        }
    }
    fn has_staged(&mut self) -> Result<bool> {
        Ok(self.has_staged || !self.staged.is_empty())
    }
    fn stage(&mut self, paths: &[String], case_rename: bool) -> Result<()> {
        self.staged = paths.to_vec();
        self.case_flags.push(case_rename);
        Ok(())
    }
    fn commit(&mut self, message: &str) -> Result<Committed> {
        let staged = std::mem::take(&mut self.staged);
        let mut changed = false;
        for p in staged {
            match std::fs::read(self.instance.join(&p)) {
                Ok(bytes) => {
                    changed |= self.snapshot.insert(p, bytes.clone()) != Some(bytes);
                }
                Err(_) => changed |= self.snapshot.remove(&p).is_some(),
            }
        }
        if !changed {
            return Ok(Committed::Nothing);
        }
        self.local.push(message.to_string());
        Ok(Committed::Done)
    }
    fn push(&mut self) -> Result<()> {
        self.pushes += 1;
        if self.fail_push == Some(self.pushes) {
            bail!("push failed");
        }
        self.pushed.append(&mut self.local);
        Ok(())
    }
}

type Spec = Vec<(&'static str, &'static str, &'static [u8])>;

struct World {
    repo: Repo,
    shas: Vec<Sha>,
}

/// c1 normal, c2 edit, c3 mode-only, c4 empty-diff merge, c5 rename + delete dir + non-ASCII,
/// c6 case-only rename. Every commit's whole tree is listed.
fn world() -> World {
    let repo = Repo::new();
    let t1: Spec = vec![
        ("a.txt", "100644", b"one\n"),
        ("d/x.txt", "100644", b"x\n"),
        ("x.md", "100644", b"m\n"),
    ];
    let t2: Spec = vec![
        ("a.txt", "100644", b"two\n"),
        ("d/x.txt", "100644", b"x\n"),
        ("x.md", "100644", b"m\n"),
    ];
    let t3: Spec = vec![
        ("a.txt", "100755", b"two\n"),
        ("d/x.txt", "100644", b"x\n"),
        ("x.md", "100644", b"m\n"),
    ];
    let t5: Spec = vec![
        ("b.txt", "100644", b"two\n"),
        ("e/new.txt", "100644", b"new\n"),
        ("x.md", "100644", b"m\n"),
    ];
    let t6: Spec = vec![
        ("b.txt", "100644", b"two\n"),
        ("e/new.txt", "100644", b"new\n"),
        ("X.md", "100644", b"m\n"),
    ];
    let c1 = repo.commit(&[], b"first\n", DATE, &t1, None);
    let c2 = repo.commit(&[&c1], b"second", "2024-03-06T11:00:00-03:30", &t2, None);
    let c3 = repo.commit(&[&c2], b"mode only\n", DATE, &t3, None);
    let side = repo.commit(&[&c2], b"side\n", DATE, &t2, None);
    let c4 = repo.commit(&[&c3, &side], b"merge\n", DATE, &t3, None);
    let c5 = repo.commit(&[&c4], "zażółć gęślą\n\nbody\n\n".as_bytes(), DATE, &t5, None);
    let c6 = repo.commit(&[&c5], b"case\n", DATE, &t6, Some("refs/heads/master"));
    let w = World {
        repo,
        shas: vec![c1, c2, c3, c4, c5, c6],
    };
    checkout(&w, "master");
    w
}

/// Puts the instance (this repository, core.autocrlf off) on `rev`: branch and work tree.
fn checkout(w: &World, rev: &str) {
    raw(w.repo.dir.path(), &[], &["config", "core.autocrlf", "false"], b"");
    raw(w.repo.dir.path(), &[], &["reset", "-q", "--hard", rev], b"");
}

fn opts(upto: &str, chunk: usize) -> Options {
    Options {
        upto: upto.to_string(),
        chunk,
        dry_run: false,
    }
}

fn go(w: &World, t: &mut Fake, o: &Options) -> (Result<()>, String) {
    let mut out = Vec::new();
    let r = run(t, w.repo.dir.path(), o, &mut out);
    (r, String::from_utf8(out).unwrap())
}

fn walk(root: &Path, dir: &Path, out: &mut Files) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.file_name().is_some_and(|n| n == ".git") {
            continue;
        }
        if p.is_dir() {
            walk(root, &p, out);
        } else {
            let rel = p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            out.insert(rel, std::fs::read(&p).unwrap());
        }
    }
}

fn instance_files(w: &World) -> Files {
    let mut f = Files::new();
    walk(w.repo.dir.path(), w.repo.dir.path(), &mut f);
    f
}

/// `git ls-tree -r` of a commit, with content.
fn tree_files(w: &World, sha: &Sha) -> Files {
    let dir = w.repo.dir.path();
    let names = raw(
        dir,
        &[],
        &["-c", "core.quotepath=off", "ls-tree", "-r", "--name-only", sha.as_str()],
        b"",
    );
    names
        .lines()
        .map(|n| {
            // Exact bytes: raw() trims.
            let out = std::process::Command::new("git")
                .current_dir(dir)
                .args(["cat-file", "blob", &format!("{sha}:{n}")])
                .output()
                .unwrap();
            (n.to_string(), out.stdout)
        })
        .collect()
}

fn trailers(f: &Fake) -> Vec<String> {
    f.pushed
        .iter()
        .map(|m| m.lines().rev().nth(1).unwrap().to_string())
        .collect()
}

#[test]
fn full_run_matches_the_tree_and_skips_what_lore_cannot_see() {
    let w = world();
    let mut f = Fake::new(w.repo.dir.path());
    let (r, out) = go(&w, &mut f, &opts("master", 50));
    r.unwrap();
    // c3 (mode-only) and c4 (empty first-parent diff) are skipped with their sha.
    assert!(
        out.contains(&format!("skipped {} (no change Lore can see)", w.shas[2])),
        "{out}"
    );
    assert!(
        out.contains(&format!("skipped {} (no change Lore can see)", w.shas[3])),
        "{out}"
    );
    assert!(out.contains("copied 4 commits"), "{out}");
    assert_eq!(f.pushed.len(), 4);
    // I3: files equal ls-tree -r (the exec bit aside), deleted directories gone.
    assert_eq!(instance_files(&w), tree_files(&w, &w.shas[5]));
    assert!(!w.repo.dir.path().join("d").exists());
    // The case-only rename was staged with the case flag, nothing else was.
    assert_eq!(f.case_flags.iter().filter(|c| **c).count(), 1);
}

#[test]
fn second_run_copies_nothing() {
    let w = world();
    let mut f = Fake::new(w.repo.dir.path());
    go(&w, &mut f, &opts("master", 50)).0.unwrap();
    let before = f.pushed.clone();
    let (r, out) = go(&w, &mut f, &opts("master", 50));
    r.unwrap();
    assert!(out.contains("nothing to copy"), "{out}");
    assert_eq!(f.pushed, before);
}

#[test]
fn a_new_git_commit_copies_exactly_one() {
    let w = world();
    let mut f = Fake::new(w.repo.dir.path());
    go(&w, &mut f, &opts("master", 50)).0.unwrap();
    let t: Spec = vec![
        ("b.txt", "100644", b"three\n"),
        ("e/new.txt", "100644", b"new\n"),
        ("X.md", "100644", b"m\n"),
    ];
    let c7 = w
        .repo
        .commit(&[&w.shas[5]], b"third\n", DATE, &t, Some("refs/heads/master"));
    checkout(&w, "master");
    let (r, out) = go(&w, &mut f, &opts("master", 50));
    r.unwrap();
    assert!(out.contains("copied 1 commits"), "{out}");
    assert_eq!(trailers(&f).last().unwrap(), &format!("git-commit: {c7}"));
    assert_eq!(instance_files(&w), tree_files(&w, &c7));
}

#[test]
fn upto_stops_there() {
    let w = world();
    let mut f = Fake::new(w.repo.dir.path());
    checkout(&w, w.shas[1].as_str());
    let (r, out) = go(&w, &mut f, &opts(w.shas[1].as_str(), 50));
    r.unwrap();
    assert!(out.contains("copied 2 commits"), "{out}");
    assert_eq!(instance_files(&w), tree_files(&w, &w.shas[1]));
    assert_eq!(trailers(&f).last().unwrap(), &format!("git-commit: {}", w.shas[1]));
}

#[test]
fn dry_run_writes_nothing_and_names_first_and_last() {
    let w = world();
    let mut f = Fake::new(w.repo.dir.path());
    let o = Options {
        upto: "master".into(),
        chunk: 50,
        dry_run: true,
    };
    let (r, out) = go(&w, &mut f, &o);
    r.unwrap();
    assert!(
        out.contains("6 commits") && out.contains(w.shas[0].as_str()) && out.contains(w.shas[5].as_str()),
        "{out}"
    );
    assert!(f.pushed.is_empty() && instance_files(&w) == tree_files(&w, &w.shas[5]));
}

#[test]
fn a_last_copied_outside_upto_is_refused_and_nothing_is_written() {
    let w = world();
    let side = w
        .repo
        .commit(&[&w.shas[0]], b"elsewhere\n", DATE, &[("s", "100644", b"s")], None);
    let mut f = Fake::new(w.repo.dir.path());
    f.pushed.push(lore_message("elsewhere", side.as_str(), DATE));
    let (r, _) = go(&w, &mut f, &opts("master", 50));
    let err = r.unwrap_err().to_string();
    assert!(err.contains(side.as_str()) && err.contains(w.shas[5].as_str()), "{err}");
    assert!(instance_files(&w) == tree_files(&w, &w.shas[5]) && f.local.is_empty());
}

#[test]
fn a_newest_message_without_the_trailer_is_refused() {
    let w = world();
    let mut f = Fake::new(w.repo.dir.path());
    f.pushed.push("made by hand".to_string());
    let err = go(&w, &mut f, &opts("master", 50)).0.unwrap_err().to_string();
    assert!(err.contains("made outside lore-import"), "{err}");
    assert!(instance_files(&w) == tree_files(&w, &w.shas[5]));
}

#[test]
fn staged_changes_in_lore_are_refused() {
    let w = world();
    let mut f = Fake::new(w.repo.dir.path());
    f.has_staged = true;
    let err = go(&w, &mut f, &opts("master", 50)).0.unwrap_err().to_string();
    assert!(
        err.contains("Lore has staged changes") && err.contains("lore unstage"),
        "{err}"
    );
    assert!(instance_files(&w) == tree_files(&w, &w.shas[5]));
}

#[test]
fn a_push_failure_after_chunk_one_resumes_at_chunk_two() {
    let w = world();
    let mut f = Fake::new(w.repo.dir.path());
    f.fail_push = Some(2);
    let (r, out) = go(&w, &mut f, &opts("master", 1));
    assert!(r.is_err());
    assert!(out.contains("pushed 1 commits"), "{out}");
    assert_eq!(trailers(&f), vec![format!("git-commit: {}", w.shas[0])]);
    // The failed push left c2 committed locally; the next run resumes after it, and its first
    // push sends every pending commit.
    assert_eq!(f.local.len(), 1);
    assert_eq!(f.last_copied().unwrap().unwrap(), w.shas[1]);
    f.fail_push = None;
    go(&w, &mut f, &opts("master", 1)).0.unwrap();
    let want: Vec<String> = [0, 1, 4, 5]
        .iter()
        .map(|i| format!("git-commit: {}", w.shas[*i]))
        .collect();
    assert_eq!(trailers(&f), want);
    assert_eq!(instance_files(&w), tree_files(&w, &w.shas[5]));
}

#[test]
fn message_is_git_message_without_trailing_newlines_then_trailer() {
    let w = world();
    let mut f = Fake::new(w.repo.dir.path());
    go(&w, &mut f, &opts("master", 50)).0.unwrap();
    // c1 ends with one newline, c2 with none, c5 with a blank line and non-ASCII text.
    assert_eq!(
        f.pushed[0],
        format!("first\n\ngit-commit: {}\ngit-date: {DATE}", w.shas[0])
    );
    assert_eq!(
        f.pushed[1],
        format!(
            "second\n\ngit-commit: {}\ngit-date: 2024-03-06T11:00:00-03:30",
            w.shas[1]
        )
    );
    assert_eq!(
        f.pushed[2],
        format!("zażółć gęślą\n\nbody\n\ngit-commit: {}\ngit-date: {DATE}", w.shas[4])
    );
    // Only newlines are trimmed, other trailing whitespace stays.
    assert_eq!(lore_message("x \n\n\n", "s", "d"), "x \n\ngit-commit: s\ngit-date: d");
}

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

#[test]
fn parser_shapes_follow_the_lore_source() {
    // Lines in the serde shape of LoreEvent (lore-revision interface.rs); the rehearsal may add real fixtures.
    assert_eq!(parse_last_copied("").unwrap(), None);
    let ok = format!(
        "{{\"tagName\":\"revisionHistoryEntry\",\"data\":{{\"revisionNumber\":3}}}}\n\
         {{\"tagName\":\"metadata\",\"data\":{{\"key\":\"message\",\"value\":{{\"tagName\":\"string\",\"data\":\"m\\n\\ngit-commit: {SHA}\"}}}}}}\n"
    );
    assert_eq!(parse_last_copied(&ok).unwrap().unwrap().as_str(), SHA);
    let bad = ok.replace("git-commit", "other");
    assert!(parse_last_copied(&bad).unwrap_err().to_string().contains("revision 3"));
    // A message that is not the string shape is an error, not an empty message.
    let wrong = ok.replace("\"tagName\":\"string\"", "\"tagName\":\"other\"");
    assert!(parse_last_copied(&wrong).is_err());
    assert!(is_nothing_staged("Error: Nothing staged for commit"));
    assert!(!is_nothing_staged("Error: something else"));
}

#[test]
fn status_staged_flag_is_read_from_repository_status_file() {
    let line = |staged: bool| {
        format!("{{\"tagName\":\"repositoryStatusFile\",\"data\":{{\"path\":\"a\",\"flagStaged\":{staged}}}}}\n")
    };
    let summary = "{\"tagName\":\"repositoryStatusSummary\",\"data\":{\"flagStaged\":true}}\n";
    assert!(status_has_staged(&format!("{summary}{}", line(true))));
    assert!(!status_has_staged(&format!("{summary}{}", line(false))));
    assert!(!status_has_staged(summary));
    assert!(!status_has_staged(""));
}

#[test]
fn git_paths_that_leave_the_instance_are_refused() {
    for bad in [
        "../x",
        "a/../../x",
        "/abs",
        "C:/x",
        "C:\\x",
        ".git/config",
        ".GIT/x",
        ".lore/x",
        "a\\..\\b",
    ] {
        assert!(check_path(bad).is_err(), "{bad}");
    }
    for ok in ["a/b.txt", ".gitignore", ".github/x", "a/.git/x", "d/..x"] {
        assert!(check_path(ok).is_ok(), "{ok}");
    }
}

fn checkout_files(w: &World, sha: &Sha) {
    for (name, bytes) in tree_files(w, sha) {
        assert_eq!(std::fs::read(w.repo.dir.path().join(&name)).unwrap(), bytes, "{name}");
    }
}

#[test]
fn the_instance_as_the_git_checkout_is_copied_and_copied_again() {
    let w = world();
    let mut f = Fake::new(w.repo.dir.path());
    let (r, out) = go(&w, &mut f, &opts("master", 50));
    r.unwrap();
    assert!(out.contains("copied 4 commits"), "{out}");
    checkout_files(&w, &w.shas[5]);
    // One new git commit, checked out as the user would: only it is copied.
    let t: Spec = vec![
        ("b.txt", "100644", b"three\n"),
        ("e/new.txt", "100644", b"new\n"),
        ("X.md", "100644", b"m\n"),
    ];
    let c7 = w
        .repo
        .commit(&[&w.shas[5]], b"third\n", DATE, &t, Some("refs/heads/master"));
    checkout(&w, "master");
    let (r, out) = go(&w, &mut f, &opts("master", 50));
    r.unwrap();
    assert!(out.contains("copied 1 commits"), "{out}");
    assert_eq!(trailers(&f).last().unwrap(), &format!("git-commit: {c7}"));
    checkout_files(&w, &c7);
}

#[test]
fn an_upto_other_than_the_checkout_head_is_refused() {
    let w = world();
    let mut f = Fake::new(w.repo.dir.path());
    let (r, _) = go(&w, &mut f, &opts(w.shas[1].as_str(), 50));
    let err = r.unwrap_err().to_string();
    assert!(
        err.contains(w.shas[1].as_str()) && err.contains(w.shas[5].as_str()),
        "{err}"
    );
    assert!(f.pushed.is_empty() && f.local.is_empty());
    checkout_files(&w, &w.shas[5]);
}

#[test]
fn uncommitted_tracked_changes_in_the_instance_git_tree_are_refused() {
    let w = world();
    let dir = w.repo.dir.path();
    // An untracked file does not count.
    std::fs::write(dir.join("untracked.txt"), "u").unwrap();
    assert!(!crate::git::has_tracked_changes(dir).unwrap());
    std::fs::write(dir.join("b.txt"), "dirty").unwrap();
    let mut f = Fake::new(dir);
    let err = go(&w, &mut f, &opts("master", 50)).0.unwrap_err().to_string();
    assert!(err.contains("git tree has uncommitted changes"), "{err}");
    assert_eq!(std::fs::read(dir.join("b.txt")).unwrap(), b"dirty");
    assert!(f.pushed.is_empty() && f.local.is_empty());
}

#[test]
fn an_instance_that_is_not_a_git_work_tree_is_refused_before_any_write() {
    let w = world();
    let plain = tempfile::tempdir().unwrap();
    let mut f = Fake::new(plain.path());
    let mut out = Vec::new();
    let err = run(&mut f, plain.path(), &opts("master", 50), &mut out)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("is not a git work tree; run lore-import in the git checkout that is the Lore instance"),
        "{err}"
    );
    assert!(out.is_empty() && f.pushed.is_empty() && f.local.is_empty());
    assert_eq!(std::fs::read_dir(plain.path()).unwrap().count(), 0);
    checkout_files(&w, &w.shas[5]);
}
