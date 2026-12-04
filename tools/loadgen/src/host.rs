//! Where a command of the stack half of `loadgen run` runs: on this machine, or on the stack host over ssh.

use std::path::Path;
use std::process::Command;

/// Every ssh call fails fast instead of prompting, and gives up on an unreachable or silent host.
const SSH_OPTIONS: [&str; 8] = ["-o", "BatchMode=yes", "-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=5", "-o", "ServerAliveCountMax=3"];

/// The machine a stack command runs on.
#[derive(Clone, Debug, PartialEq)]
pub enum Host {
    /// This machine, as the child of `loadgen run`.
    Local,
    /// `ssh <alias>`, in `dir` on that host.
    Ssh { alias: String, dir: String },
}

impl Host {
    /// `program args` with `env` set and the variables in `unset` removed. Locally it inherits the rest of this
    /// process's environment and runs in `local_dir` when given; over ssh each word is quoted for the remote POSIX shell,
    /// the variables pass through `env -u K K=V` before `program`, and it runs in the host's `dir`.
    pub fn command(&self, program: &str, args: &[&str], env: &[(String, String)], unset: &[&str], local_dir: Option<&Path>) -> Command {
        match self {
            Host::Local => {
                let mut command = Command::new(program);
                command.args(args);
                if let Some(dir) = local_dir {
                    command.current_dir(dir);
                }
                for key in unset {
                    command.env_remove(key);
                }
                for (key, value) in env {
                    command.env(key, value);
                }
                command
            }
            Host::Ssh { alias, dir } => {
                let mut command = Command::new("ssh");
                command.args(SSH_OPTIONS).arg(alias);
                command.args(["cd".to_string(), "--".to_string(), quote(dir), "&&".to_string(), "exec".to_string(), "env".to_string()]);
                for key in unset {
                    command.args(["-u".to_string(), quote(key)]);
                }
                for (key, value) in env {
                    command.arg(quote(&format!("{key}={value}")));
                }
                command.arg(quote(program)).args(args.iter().map(|arg| quote(arg)));
                command
            }
        }
    }

    /// The suffix an error message names the host with: empty locally.
    pub fn on(&self) -> String {
        match self {
            Host::Local => String::new(),
            Host::Ssh { alias, .. } => format!(" on {alias}"),
        }
    }
}

/// `ssh <alias> <script>`: `script` is one command line for the host's POSIX shell.
pub fn ssh_script(alias: &str, script: &str) -> Command {
    ssh_script_with(alias, &[], script)
}

/// `ssh_script` with `options` (`-o Key=Value` words) after the bounding ones.
pub fn ssh_script_with(alias: &str, options: &[&str], script: &str) -> Command {
    let mut command = Command::new("ssh");
    command.args(SSH_OPTIONS).args(options).arg(alias).arg(script);
    command
}

/// `word` as one argument of a POSIX shell command line: single-quoted, each `'` closed, escaped and reopened.
pub fn quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', "'\\''"))
}

#[cfg(test)]
#[path = "host_tests.rs"]
pub(crate) mod tests;
