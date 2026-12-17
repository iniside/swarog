//! git.rs against a temp repository built with plumbing (no checkout, so no filesystem
//! case folding or autocrlf in the way).

use std::io::Write;
use std::process::{Command, Stdio};

use crate::git::{Blobs, Change, Git, Sha};

pub(crate) struct Repo {
    pub(crate) dir: tempfile::TempDir,
    pub(crate) git: Git,
}

pub(crate) fn raw(dir: &std::path::Path, env: &[(&str, &str)], args: &[&str], stdin: &[u8]) -> String {
    let mut c = Command::new("git");
    c.current_dir(dir).args(args).envs(env.iter().copied());
    let mut child = c
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stdin).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

impl Repo {
    pub(crate) fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        raw(dir.path(), &[], &["init", "-q", "-b", "master"], b"");
        raw(dir.path(), &[], &["config", "core.autocrlf", "true"], b"");
        let git = Git::new(dir.path());
        Repo { dir, git }
    }

    pub(crate) fn blob(&self, bytes: &[u8]) -> String {
        raw(
            self.dir.path(),
            &[],
            &["hash-object", "-w", "--no-filters", "--stdin"],
            bytes,
        )
    }

    /// A commit whose whole tree is `files` (path, mode, content), on `refname` if given.
    pub(crate) fn commit(
        &self,
        parents: &[&Sha],
        message: &[u8],
        date: &str,
        files: &[(&str, &str, &[u8])],
        refname: Option<&str>,
    ) -> Sha {
        let idx = self.dir.path().join(".git").join("tmp-index");
        let idx = idx.to_str().unwrap();
        let env = [("GIT_INDEX_FILE", idx)];
        raw(self.dir.path(), &env, &["read-tree", "--empty"], b"");
        for (path, mode, content) in files {
            let info = format!("{mode},{},{path}", self.blob(content));
            raw(
                self.dir.path(),
                &env,
                &["update-index", "--add", "--cacheinfo", &info],
                b"",
            );
        }
        let tree = raw(self.dir.path(), &env, &["write-tree"], b"");
        let cenv = [
            ("GIT_AUTHOR_NAME", "A"),
            ("GIT_AUTHOR_EMAIL", "a@example.com"),
            ("GIT_AUTHOR_DATE", date),
            ("GIT_COMMITTER_NAME", "A"),
            ("GIT_COMMITTER_EMAIL", "a@example.com"),
            ("GIT_COMMITTER_DATE", date),
        ];
        let mut args = vec!["commit-tree".to_string(), tree, "-F".into(), "-".into()];
        for p in parents {
            args.push("-p".into());
            args.push(p.to_string());
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let sha = raw(self.dir.path(), &cenv, &args, message);
        if let Some(r) = refname {
            raw(self.dir.path(), &[], &["update-ref", r, &sha], b"");
        }
        self.git.resolve(&sha).unwrap()
    }
}

pub(crate) const DATE: &str = "2024-03-05T10:20:30+02:00";

#[test]
fn message_and_date_round_trip_byte_for_byte() {
    let r = Repo::new();
    let msg = "feat: zażółć gęślą jaźń \u{1F600}\n\nbody line\n\n";
    let c1 = r.commit(
        &[],
        msg.as_bytes(),
        DATE,
        &[("a.txt", "100644", b"x\n")],
        Some("refs/heads/master"),
    );
    let c2 = r.commit(&[&c1], b"second\n", DATE, &[("a.txt", "100644", b"y\n")], None);
    let got = r.git.commit(&c1).unwrap();
    assert_eq!(got.message, msg);
    assert_eq!(got.author_date, DATE);
    assert_eq!(got.parent, None);
    assert_eq!(r.git.commit(&c2).unwrap().parent, Some(c1));
}

#[test]
fn first_parent_skips_side_branch_and_includes_merge() {
    let r = Repo::new();
    let f = |c: &'static [u8]| [("a.txt", "100644", c)];
    let c1 = r.commit(&[], b"c1\n", DATE, &f(b"1"), None);
    let c2 = r.commit(&[&c1], b"c2\n", DATE, &f(b"2"), None);
    let s = r.commit(&[&c1], b"side\n", DATE, &f(b"s"), None);
    let m = r.commit(&[&c2, &s], b"merge\n", DATE, &f(b"m"), Some("refs/heads/master"));
    assert_eq!(r.git.resolve("master").unwrap(), m);
    assert_eq!(
        r.git.first_parent(None, &m).unwrap(),
        vec![c1.clone(), c2.clone(), m.clone()]
    );
    assert_eq!(r.git.first_parent(Some(&c1), &m).unwrap(), vec![c2.clone(), m.clone()]);
    assert!(r.git.is_ancestor(&c1, &m).unwrap());
    assert!(r.git.is_ancestor(&s, &m).unwrap());
    assert!(!r.git.is_ancestor(&m, &c1).unwrap());
    assert_eq!(r.git.commit(&m).unwrap().parent, Some(c2));
}

#[test]
fn root_commit_changes_are_writes() {
    let r = Repo::new();
    let c1 = r.commit(&[], b"c1\n", DATE, &[("d/é.txt", "100644", b"x\n")], None);
    let blob = Sha::test(&r.blob(b"x\n"));
    assert_eq!(
        r.git.changes(None, &c1).unwrap(),
        vec![Change::Write {
            path: "d/é.txt".into(),
            blob
        }]
    );
}

#[test]
fn rename_is_delete_plus_write() {
    let r = Repo::new();
    let c1 = r.commit(
        &[],
        b"c1\n",
        DATE,
        &[("old.txt", "100644", b"same\n"), ("k.txt", "100644", b"k")],
        None,
    );
    let c2 = r.commit(
        &[&c1],
        b"c2\n",
        DATE,
        &[("new.txt", "100644", b"same\n"), ("k.txt", "100644", b"k")],
        None,
    );
    let blob = Sha::test(&r.blob(b"same\n"));
    assert_eq!(
        r.git.changes(Some(&c1), &c2).unwrap(),
        vec![
            Change::Delete { path: "old.txt".into() },
            Change::Write {
                path: "new.txt".into(),
                blob
            }
        ]
    );
}

#[test]
fn case_only_rename_lists_the_delete_first() {
    let r = Repo::new();
    let c1 = r.commit(&[], b"c1\n", DATE, &[("readme.md", "100644", b"r")], None);
    let c2 = r.commit(&[&c1], b"c2\n", DATE, &[("README.md", "100644", b"r")], None);
    let ch = r.git.changes(Some(&c1), &c2).unwrap();
    assert_eq!(ch.len(), 2);
    assert_eq!(
        ch[0],
        Change::Delete {
            path: "readme.md".into()
        }
    );
    assert!(matches!(&ch[1], Change::Write { path, .. } if path == "README.md"));
}

#[test]
fn symlink_is_refused_naming_sha_and_path() {
    let r = Repo::new();
    let c1 = r.commit(&[], b"c1\n", DATE, &[("link", "120000", b"target")], None);
    let err = r.git.changes(None, &c1).unwrap_err().to_string();
    assert!(err.contains(c1.as_str()) && err.contains("link"), "{err}");
}

#[test]
fn blob_bytes_stay_lf() {
    let r = Repo::new();
    let c1 = r.commit(
        &[],
        b"c1\n",
        DATE,
        &[("a.txt", "100644", b"a\nb\n"), ("b.txt", "100644", b"c\r\nd\r\n")],
        None,
    );
    let mut blobs = Blobs::open(&r.git).unwrap();
    let mut got = Vec::new();
    for ch in r.git.changes(None, &c1).unwrap() {
        if let Change::Write { path, blob } = ch {
            got.push((path, blobs.get(&blob).unwrap()));
        }
    }
    assert_eq!(got[0], ("a.txt".to_string(), b"a\nb\n".to_vec()));
    // Stored bytes are returned as stored, never converted.
    assert_eq!(got[1], ("b.txt".to_string(), b"c\r\nd\r\n".to_vec()));
    // The reader stays usable for a second round on the same process.
    assert_eq!(blobs.get(&Sha::test(&r.blob(b"a\nb\n"))).unwrap(), b"a\nb\n");
}

fn raw_commit(r: &Repo, header_extra: &str, message: &[u8]) -> Sha {
    let tree = raw(r.dir.path(), &[], &["hash-object", "-t", "tree", "-w", "--stdin"], b"");
    let mut body = format!(
        "tree {tree}\nauthor A <a@example.com> 1700000000 +0000\ncommitter A <a@example.com> 1700000000 +0000\n{header_extra}\n"
    )
    .into_bytes();
    body.extend_from_slice(message);
    let sha = raw(
        r.dir.path(),
        &[],
        &["hash-object", "-t", "commit", "-w", "--literally", "--stdin"],
        &body,
    );
    Sha::test(&sha)
}

#[test]
fn encoding_header_and_non_utf8_message_are_errors_naming_the_sha() {
    let r = Repo::new();
    let enc = raw_commit(&r, "encoding ISO-8859-1\n", b"caf\xe9\n");
    let err = r.git.commit(&enc).unwrap_err().to_string();
    assert!(err.contains(enc.as_str()) && err.contains("encoding"), "{err}");
    let bad = raw_commit(&r, "", b"caf\xe9\n");
    let err = r.git.commit(&bad).unwrap_err().to_string();
    assert!(err.contains(bad.as_str()) && err.contains("UTF-8"), "{err}");
}

#[test]
fn author_date_comes_from_the_object_not_from_user_config() {
    let r = Repo::new();
    // A signature-printing config would put gpg lines before `git show` output.
    raw(r.dir.path(), &[], &["config", "log.showSignature", "true"], b"");
    for date in [
        "2024-03-05T10:20:30-03:30",
        "1999-12-31T23:59:59+00:00",
        "2024-02-29T00:00:00+14:00",
    ] {
        let c = r.commit(&[], b"m\n", date, &[("a", "100644", b"x")], None);
        let want = raw(
            r.dir.path(),
            &[],
            &[
                "-c",
                "log.showSignature=false",
                "show",
                "-s",
                "--format=%aI",
                c.as_str(),
            ],
            b"",
        );
        assert_eq!(r.git.commit(&c).unwrap().author_date, want);
        assert!(want == date || want.ends_with('Z'), "{want} vs {date}");
    }
}

#[test]
fn blobs_get_on_a_tree_errors_and_stays_in_step() {
    let r = Repo::new();
    let c1 = r.commit(&[], b"c1\n", DATE, &[("a.txt", "100644", b"abc\n")], None);
    let tree = Sha::test(&raw(r.dir.path(), &[], &["rev-parse", &format!("{c1}^{{tree}}")], b""));
    let mut blobs = Blobs::open(&r.git).unwrap();
    let err = blobs.get(&tree).unwrap_err().to_string();
    assert!(err.contains("not a blob"), "{err}");
    assert_eq!(blobs.get(&Sha::test(&r.blob(b"abc\n"))).unwrap(), b"abc\n");
}
