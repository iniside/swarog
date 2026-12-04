//! The stack host of `loadgen run --remote`: its tool-owned checkout, synced to the local `HEAD` over ssh, the local CA
//! copied into it, the lock one run holds there, and the address the generators dial it at.

use std::net::Ipv6Addr;
use std::path::Path;
use std::process::Command;

use serde::Serialize;

use crate::host::{quote, ssh_script, Host};

pub const DEFAULT_DIR: &str = "/opt/swarog-loadgen";
/// The operator's own checkout on the host, which the run never reads or writes.
const OPERATOR_DIR: &str = "/opt/swarog";
/// The lock, relative to the checkout. A directory, so `mkdir` creates it atomically.
const LOCK: &str = ".git/loadgen-run.lock";
const BUNDLE: &str = ".git/loadgen.bundle";
const CA_FILES: [&str; 2] = ["edge-ca.crt", "edge-ca.key"];

/// `--remote <alias>` and `--remote-dir <dir>`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Remote {
    pub alias: String,
    pub dir: String,
}

impl Remote {
    pub fn parse(alias: String, dir: Option<String>) -> Result<Remote, String> {
        if alias.is_empty() || alias.starts_with('-') || alias.chars().any(char::is_whitespace) {
            return Err(format!("loadgen: --remote {alias:?} is not an ssh host alias"));
        }
        let dir = dir.unwrap_or_else(|| DEFAULT_DIR.to_string());
        if !dir.starts_with('/') {
            return Err(format!("loadgen: --remote-dir {dir:?} must be an absolute path on the host"));
        }
        let dir = dir.trim_end_matches('/').to_string();
        if dir.is_empty() {
            return Err("loadgen: --remote-dir / is not a checkout directory".to_string());
        }
        if dir == OPERATOR_DIR || dir.starts_with(&format!("{OPERATOR_DIR}/")) {
            return Err(format!("loadgen: --remote-dir {dir} is inside {OPERATOR_DIR}, which the run never touches"));
        }
        Ok(Remote { alias, dir })
    }

    pub fn host(&self) -> Host {
        Host::Ssh { alias: self.alias.clone(), dir: self.dir.clone() }
    }

    fn script(&self, script: &str) -> Command {
        ssh_script(&self.alias, &format!("cd -- {} && {script}", quote(&self.dir)))
    }
}

/// What the host's checkout holds once a run has prepared it.
pub struct Prepared {
    pub commit: String,
    pub server_host: String,
    pub lock: RemoteLock,
}

/// Refuses a dirty local tree, takes the host's lock, checks out the local `HEAD` there and copies the local CA in.
pub fn prepare(remote: &Remote, root: &Path, out_root: &Path) -> Result<Prepared, String> {
    let porcelain = run(git(root, &["status", "--porcelain", "--untracked-files=no"]), None)?;
    let dirty = dirty_paths(&porcelain);
    if !dirty.is_empty() {
        return Err(format!("loadgen run: --remote runs the committed HEAD, and these tracked files have changes: {}", dirty.join(", ")));
    }
    let commit = run(git(root, &["rev-parse", "--verify", "HEAD^{commit}"]), None)?.trim().to_string();
    let mut resolve = Command::new("ssh");
    resolve.args(["-G", &remote.alias]);
    let server_host = server_host(&ssh_config_hostname(&run(resolve, None)?)?)?;
    let lock = RemoteLock::acquire(remote)?;
    sync(remote, root, out_root, &commit)?;
    let ca = root.join("run").join("loadgen-ca");
    for name in CA_FILES {
        let file = open(&ca.join(name))?;
        run(remote.script(&format!("mkdir -p run/loadgen-ca && cat > run/loadgen-ca/{}", quote(name))), Some(file))?;
    }
    Ok(Prepared { commit, server_host, lock })
}

fn sync(remote: &Remote, root: &Path, out_root: &Path, commit: &str) -> Result<(), String> {
    let remote_head = parse_remote_head(&run(remote.script("{ git rev-parse -q --verify 'HEAD^{commit}' || true; }"), None)?)?;
    let known = match &remote_head {
        Some(old) => git(root, &["cat-file", "-e", &format!("{old}^{{commit}}")]).output().is_ok_and(|output| output.status.success()),
        None => false,
    };
    let Some(range) = bundle_range(remote_head.as_deref(), commit, known) else {
        run(remote.script(&checkout_script(commit, false)), None)?;
        return Ok(());
    };
    let bundle = out_root.join("remote.bundle");
    let path = bundle.to_str().ok_or_else(|| format!("loadgen run: {} is not UTF-8", bundle.display()))?;
    run(git(root, &["bundle", "create", path, &range]), None)?;
    let synced = open(&bundle).and_then(|file| run(remote.script(&checkout_script(commit, true)), Some(file)));
    let _ = std::fs::remove_file(&bundle);
    synced.map(|_| ())
}

/// The remote script that checks out `commit` detached, first fetching it from the bundle on stdin when `bundled`.
pub fn checkout_script(commit: &str, bundled: bool) -> String {
    let checkout = format!("git -c advice.detachedHead=false checkout -q -f --detach {}", quote(commit));
    if bundled {
        format!("cat > {BUNDLE} && git fetch -q --no-tags {BUNDLE} HEAD && rm -f {BUNDLE} && {checkout}")
    } else {
        checkout
    }
}

/// The `git bundle create` range that brings a checkout at `remote_head` to `head`: none when it is there already, only
/// the new commits when this repo knows `remote_head`, else all of `HEAD`.
pub fn bundle_range(remote_head: Option<&str>, head: &str, remote_head_known_locally: bool) -> Option<String> {
    match remote_head {
        Some(old) if old == head => None,
        Some(old) if remote_head_known_locally => Some(format!("{old}..HEAD")),
        _ => Some("HEAD".to_string()),
    }
}

/// The host checkout's commit from `git rev-parse -q --verify`: none while the repo has no commit.
pub fn parse_remote_head(stdout: &str) -> Result<Option<String>, String> {
    let head = stdout.trim();
    if head.is_empty() {
        Ok(None)
    } else if matches!(head.len(), 40 | 64) && head.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(Some(head.to_string()))
    } else {
        Err(format!("loadgen run: the remote checkout's HEAD is not a commit id: {head:?}"))
    }
}

/// The tracked paths `git status --porcelain` lists as changed; untracked files do not count.
pub fn dirty_paths(porcelain: &str) -> Vec<String> {
    porcelain.lines().filter(|line| line.len() > 3 && !line.starts_with("??") && !line.starts_with("!!")).map(|line| line[3..].to_string()).collect()
}

/// The `hostname` line of `ssh -G <alias>`.
pub fn ssh_config_hostname(text: &str) -> Result<String, String> {
    text.lines()
        .find_map(|line| line.strip_prefix("hostname "))
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .ok_or_else(|| "loadgen run: ssh -G printed no hostname".to_string())
}

/// `hostname` as the host part of the generators' `host:port` and URL: an IPv6 address in brackets.
pub fn server_host(hostname: &str) -> Result<String, String> {
    if !hostname.contains(':') {
        return Ok(hostname.to_string());
    }
    let bare = hostname.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')).unwrap_or(hostname);
    match bare.parse::<Ipv6Addr>() {
        Ok(_) => Ok(format!("[{bare}]")),
        Err(_) => Err(format!("loadgen run: the ssh HostName {hostname:?} is neither a host name nor an IP address without a zone")),
    }
}

/// The run's lock in the host's checkout, removed when dropped.
pub struct RemoteLock {
    alias: String,
    path: String,
}

impl RemoteLock {
    fn acquire(remote: &Remote) -> Result<RemoteLock, String> {
        let dir = quote(&remote.dir);
        let script = format!(
            "mkdir -p -- {dir} && cd -- {dir} && {{ [ -d .git ] || git init -q; }} && if [ -e {LOCK} ]; then echo held; else mkdir {LOCK} && echo locked; fi"
        );
        let reply = run(ssh_script(&remote.alias, &script), None)?;
        lock_reply(remote, &reply)?;
        Ok(RemoteLock { alias: remote.alias.clone(), path: lock_path(remote) })
    }
}

impl Drop for RemoteLock {
    fn drop(&mut self) {
        if let Err(err) = run(ssh_script(&self.alias, &format!("rmdir -- {}", quote(&self.path))), None) {
            eprintln!("{err}\nloadgen run: remove it with: {}", unlock_command(&self.alias, &self.path));
        }
    }
}

pub fn lock_path(remote: &Remote) -> String {
    format!("{}/{LOCK}", remote.dir)
}

fn unlock_command(alias: &str, path: &str) -> String {
    format!("ssh {alias} rmdir -- {}", quote(path))
}

/// The lock script's reply: `locked` when this run took the lock, `held` when another run holds it.
pub fn lock_reply(remote: &Remote, reply: &str) -> Result<(), String> {
    let path = lock_path(remote);
    match reply.trim() {
        "locked" => Ok(()),
        "held" => Err(format!(
            "loadgen run: {path} exists on {}, so another run holds it; when no loadgen run is live, remove it with: {}",
            remote.alias,
            unlock_command(&remote.alias, &path)
        )),
        other => Err(format!("loadgen run: the lock script on {} replied {other:?}", remote.alias)),
    }
}

fn git(root: &Path, args: &[&str]) -> Command {
    let mut command = Command::new("git");
    command.arg("-C").arg(root).args(args);
    command
}

fn open(path: &Path) -> Result<std::fs::File, String> {
    std::fs::File::open(path).map_err(|err| format!("loadgen run: open {}: {err}", path.display()))
}

/// Runs `command` with `stdin` (else nothing) and returns its stdout; a failure names the command and its stderr.
fn run(mut command: Command, stdin: Option<std::fs::File>) -> Result<String, String> {
    let shown = std::iter::once(command.get_program()).chain(command.get_args()).map(|word| word.to_string_lossy()).collect::<Vec<_>>().join(" ");
    if let Some(file) = stdin {
        command.stdin(file);
    }
    let output = command.output().map_err(|err| format!("loadgen run: start {shown}: {err}"))?;
    if !output.status.success() {
        return Err(format!("loadgen run: {shown} exited with {}: {}", output.status, String::from_utf8_lossy(&output.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
#[path = "remote_tests.rs"]
mod tests;
