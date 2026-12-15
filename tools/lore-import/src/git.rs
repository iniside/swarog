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
    /// A full object id as printed by `lore` trailers; refuses anything not 40/64 hex digits.
    pub(crate) fn parse(s: &str) -> Result<Self> {
        let s = s.trim();
        if !(s.len() == 40 || s.len() == 64) || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("{s:?} is not a full git sha");
        }
        Ok(Sha(s.to_ascii_lowercase()))
    }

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
        let mut author_date = None;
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
            if author_date.is_none() {
                if let Some(a) = line.strip_prefix("author ") {
                    author_date = Some(iso_from_author(a).with_context(|| format!("commit {sha}: author header"))?);
                }
            }
        }
        let message = std::str::from_utf8(split.1)
            .map_err(|_| anyhow!("commit {sha}: message is not UTF-8"))?
            .to_string();
        let author_date = author_date.ok_or_else(|| anyhow!("commit {sha}: no author header"))?;
        Ok(Commit { parent, message, author_date })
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

/// Strict ISO 8601 with zone (what `%aI` prints) from an author header value
/// `Name <email> <epoch> <+hhmm>`. Read from the raw object so user config (log.showSignature,
/// date settings) cannot change it.
fn iso_from_author(author: &str) -> Result<String> {
    let mut it = author.rsplit(' ');
    let tz = it.next().ok_or_else(|| anyhow!("no timezone"))?;
    let epoch: i64 = it.next().ok_or_else(|| anyhow!("no epoch"))?.parse().context("epoch")?;
    if tz.len() != 5 || !(tz.starts_with('+') || tz.starts_with('-')) {
        bail!("unreadable timezone {tz:?}");
    }
    let hh: i64 = tz[1..3].parse().context("timezone hours")?;
    let mm: i64 = tz[3..5].parse().context("timezone minutes")?;
    let sign = if tz.starts_with('-') { -1 } else { 1 };
    let local = epoch + sign * (hh * 3600 + mm * 60);
    let (days, secs) = (local.div_euclid(86400), local.rem_euclid(86400));
    // Days since 1970-01-01 to a civil date (Hinnant's algorithm).
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    // git prints a zero offset as "Z".
    let zone = if hh == 0 && mm == 0 {
        "Z".to_string()
    } else {
        format!("{}{hh:02}:{mm:02}", if sign < 0 { '-' } else { '+' })
    };
    Ok(format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}{zone}", secs / 3600, secs % 3600 / 60, secs % 60))
}

/// Whether `dir` is inside a git work tree.
pub(crate) fn is_work_tree(dir: &Path) -> Result<bool> {
    let inside = command(dir).args(["rev-parse", "--is-inside-work-tree"]).output().context("spawn git rev-parse")?;
    Ok(inside.status.success())
}

/// Whether the git working tree at `dir` has uncommitted changes to tracked files. A directory
/// that is not inside a git work tree has none (the production instance is the git checkout;
/// the skip only serves a plain directory).
pub(crate) fn has_tracked_changes(dir: &Path) -> Result<bool> {
    let git = Git::new(dir);
    if !is_work_tree(dir)? {
        return Ok(false);
    }
    Ok(!git.run_text(&["status", "--porcelain", "--untracked-files=no"])?.is_empty())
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
            .stderr(Stdio::inherit())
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
        if f.len() != 3 {
            bail!("object {blob}: cat-file answered {:?}", head.trim_end());
        }
        let size: usize = f[2].parse().with_context(|| format!("object {blob}: size"))?;
        // Read the content (and its separator) even for a wrong type, so the stream stays in step.
        let mut buf = vec![0u8; size];
        self.stdout.read_exact(&mut buf)?;
        let mut nl = [0u8; 1];
        self.stdout.read_exact(&mut nl)?;
        if f[1] != "blob" {
            bail!("object {blob}: is a {}, not a blob", f[1]);
        }
        if nl[0] != b'\n' {
            bail!("object {blob}: cat-file content is not followed by a newline");
        }
        Ok(buf)
    }
}

impl Drop for Blobs {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
