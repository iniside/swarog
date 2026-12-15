//! The git reader: every git fact the import needs, read from git objects.
//!
//! `.gitattributes` here is `* text=auto eol=lf` while the global `core.autocrlf` may be true, so
//! file content is never read from a checkout: it comes from `git cat-file`, and every git
//! call runs with `core.autocrlf=false` and `core.quotepath=off`. Paths are read with `-z`.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use anyhow::{anyhow, bail, Context, Result};

/// A full 40-hex (or 64-hex) object id.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Sha(String);

impl Sha {
    #[cfg(test)]
    pub(crate) fn test(s: &str) -> Self {
        Sha(s.to_string())
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for Sha {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// One commit as the import needs it.
#[derive(Clone, Debug)]
pub(crate) struct Commit {
    pub(crate) sha: Sha,
    /// First parent; `None` for a root commit.
    pub(crate) parent: Option<Sha>,
    /// The commit object's bytes after the header, verbatim (trailing newlines kept).
    pub(crate) message: String,
    /// Author date, strict ISO 8601 with zone (`%aI`).
    pub(crate) author_date: String,
}

/// One tree change between a commit and its first parent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Change {
    Delete { path: String },
    Write { path: String, blob: Sha },
}

/// A git repository, addressed by its working directory.
#[derive(Clone, Debug)]
pub(crate) struct Git {
    dir: PathBuf,
}

fn command(dir: &Path) -> Command {
    let mut c = Command::new("git");
    c.current_dir(dir)
        .args(["-c", "core.autocrlf=false", "-c", "core.quotepath=off"]);
    c
}

impl Git {
    pub(crate) fn new(dir: impl Into<PathBuf>) -> Self {
        Git { dir: dir.into() }
    }

    fn run(&self, args: &[&str]) -> Result<Vec<u8>> {
        let out = command(&self.dir)
            .args(args)
            .output()
            .with_context(|| format!("spawn git {}", args.join(" ")))?;
        if !out.status.success() {
            bail!(
                "git {} failed ({}): {}",
                args.join(" "),
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(out.stdout)
    }

    fn run_text(&self, args: &[&str]) -> Result<String> {
        let out = self.run(args)?;
        Ok(String::from_utf8(out)
            .with_context(|| format!("git {} printed non-UTF-8", args.join(" ")))?
            .trim_end()
            .to_string())
    }

    /// The commit a revision names.
    pub(crate) fn resolve(&self, rev: &str) -> Result<Sha> {
        let spec = format!("{rev}^{{commit}}");
        Ok(Sha(self.run_text(&["rev-parse", "--verify", &spec])?))
    }

    /// Whether `a` is an ancestor of (or equal to) `b`.
    pub(crate) fn is_ancestor(&self, a: &Sha, b: &Sha) -> Result<bool> {
        let out = command(&self.dir)
            .args(["merge-base", "--is-ancestor", a.as_str(), b.as_str()])
            .output()
            .context("spawn git merge-base")?;
        match out.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => bail!(
                "git merge-base --is-ancestor {a} {b} failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        }
    }

    /// The first-parent line up to `upto`, oldest first, excluding `since` and its history.
    pub(crate) fn first_parent(&self, since: Option<&Sha>, upto: &Sha) -> Result<Vec<Sha>> {
        let range = match since {
            Some(s) => format!("{s}..{upto}"),
            None => upto.to_string(),
        };
        let text = self.run_text(&["rev-list", "--first-parent", "--reverse", &range])?;
        Ok(text.lines().map(|l| Sha(l.to_string())).collect())
    }

    /// One commit: first parent, raw message and author date.
    pub(crate) fn commit(&self, sha: &Sha) -> Result<Commit> {
        let raw = self.run(&["cat-file", "commit", sha.as_str()])?;
        let split = raw
            .windows(2)
            .position(|w| w == b"\n\n")
            .map(|i| (&raw[..i], &raw[i + 2..]))
            .unwrap_or((&raw[..], &raw[raw.len()..]));
        let header = std::str::from_utf8(split.0)
            .map_err(|_| anyhow!("commit {sha}: header is not UTF-8"))?;
        let mut parent = None;
        for line in header.lines() {
            // Continuation lines (a gpgsig block) start with a space and are skipped.
            if line.starts_with("encoding ") {
                bail!("commit {sha}: has an encoding header ({line})");
            }
            if parent.is_none() {
                if let Some(p) = line.strip_prefix("parent ") {
                    parent = Some(Sha(p.to_string()));
                }
            }
        }
        let message = std::str::from_utf8(split.1)
            .map_err(|_| anyhow!("commit {sha}: message is not UTF-8"))?
            .to_string();
        let author_date = self.run_text(&["show", "-s", "--format=%aI", sha.as_str()])?;
        Ok(Commit { sha: sha.clone(), parent, message, author_date })
    }

    /// The tree changes of `sha` against `parent`, all deletes first.
    pub(crate) fn changes(&self, parent: Option<&Sha>, sha: &Sha) -> Result<Vec<Change>> {
        let mut args = vec!["diff-tree", "-r", "-z", "--raw", "--no-renames", "--no-commit-id"];
        let p;
        match parent {
            Some(x) => {
                p = x.to_string();
                args.push(&p);
            }
            None => args.push("--root"),
        }
        args.push(sha.as_str());
        let out = self.run(&args)?;
        let mut parts = out.split(|b| *b == 0).filter(|s| !s.is_empty());
        let (mut deletes, mut writes) = (Vec::new(), Vec::new());
        while let Some(meta) = parts.next() {
            let meta = std::str::from_utf8(meta).context("diff-tree meta")?;
            let path = parts
                .next()
                .ok_or_else(|| anyhow!("commit {sha}: diff-tree entry without a path"))?;
            let path = String::from_utf8(path.to_vec())
                .map_err(|_| anyhow!("commit {sha}: a path is not UTF-8"))?;
            // ":<old mode> <new mode> <old sha> <new sha> <status>"
            let f: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
            if f.len() != 5 {
                bail!("commit {sha}: unreadable diff-tree entry {meta:?}");
            }
            for mode in [f[0], f[1]] {
                if mode == "120000" || mode == "160000" {
                    bail!("commit {sha}: {path} has mode {mode} (symlink or submodule is not supported)");
                }
            }
            match f[4] {
                "D" => deletes.push(Change::Delete { path }),
                "A" | "M" | "T" => writes.push(Change::Write { path, blob: Sha(f[3].to_string()) }),
                s => bail!("commit {sha}: {path} has unsupported status {s}"),
            }
        }
        deletes.extend(writes);
        Ok(deletes)
    }
}

/// One long-lived `git cat-file --batch` returning object bytes.
pub(crate) struct Blobs {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Blobs {
    pub(crate) fn open(git: &Git) -> Result<Self> {
        let mut child = command(&git.dir)
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("spawn git cat-file --batch")?;
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = BufReader::new(child.stdout.take().expect("piped stdout"));
        Ok(Blobs { child, stdin, stdout })
    }

    /// The bytes of one blob, exactly as stored.
    pub(crate) fn get(&mut self, blob: &Sha) -> Result<Vec<u8>> {
        writeln!(self.stdin, "{blob}")?;
        self.stdin.flush()?;
        let mut head = String::new();
        self.stdout.read_line(&mut head)?;
        let f: Vec<&str> = head.trim_end().split(' ').collect();
        if f.len() != 3 || f[1] != "blob" {
            bail!("object {blob}: cat-file answered {:?}", head.trim_end());
        }
        let size: usize = f[2].parse().with_context(|| format!("object {blob}: size"))?;
        let mut buf = vec![0u8; size];
        self.stdout.read_exact(&mut buf)?;
        let mut nl = [0u8; 1];
        self.stdout.read_exact(&mut nl)?;
        Ok(buf)
    }
}

impl Drop for Blobs {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
