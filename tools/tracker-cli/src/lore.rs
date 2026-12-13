//! `tracker lore -- <lore args...>`: runs the Lore CLI as the profile's agent. The Lore session's
//! access token goes to the child only in its `LORE_IDENTITY_TOKEN` environment variable, never in
//! its arguments; the child inherits stdio and the rest of the environment except `LORE_ACCESS_TOKEN`,
//! which the Lore CLI would send as the caller's credential and is removed. The child's exit code is
//! tracker's own exit code (a signal-killed child exits 1), so codes 2 and 3 are the Lore CLI's.

use std::process::{Command, Stdio};

use crate::args::Args;
use crate::auth::{self, Slot};
use crate::config::{require_own_key, select, Store};
use crate::{http, Ctx, Fail, EXIT_FAILED};

/// The variable the Lore CLI reads its identity token from.
pub const TOKEN_VAR: &str = "LORE_IDENTITY_TOKEN";
/// Names the Lore binary; `lore` on PATH when unset.
pub const BIN_VAR: &str = "LORE_BIN";
/// Variables removed from the child environment: the Lore CLI sends this one as the caller's
/// credential, which would override the agent.
pub const REMOVED_VARS: &[&str] = &["LORE_ACCESS_TOKEN"];

/// Starts a child process: the inherited environment, minus `remove`, plus `env`.
pub trait Runner {
    /// Runs with inherited stdio; the child's exit code.
    fn run(&self, program: &str, args: &[String], env: &[(&str, &str)], remove: &[&str]) -> Result<i32, Fail>;
    /// Runs with stdout captured and stderr inherited; the exit code and stdout.
    // Called by plan step 12.
    #[allow(dead_code)]
    fn capture(&self, program: &str, args: &[String], env: &[(&str, &str)], remove: &[&str]) -> Result<(i32, String), Fail>;
}

/// The real process runner.
pub struct Process;

fn spawn_failure(program: &str, err: std::io::Error) -> Fail {
    Fail::failed(format!("cannot run `{program}`: {err}; set {BIN_VAR} or put lore on PATH"))
}

/// A child killed by a signal has no code; it counts as a failure.
fn code(status: std::process::ExitStatus) -> i32 {
    status.code().unwrap_or(EXIT_FAILED)
}

fn command(program: &str, args: &[String], env: &[(&str, &str)], remove: &[&str]) -> Command {
    let mut command = Command::new(program);
    command.args(args).envs(env.iter().copied());
    for name in remove {
        command.env_remove(name);
    }
    command
}

impl Runner for Process {
    fn run(&self, program: &str, args: &[String], env: &[(&str, &str)], remove: &[&str]) -> Result<i32, Fail> {
        let status = command(program, args, env, remove).status().map_err(|err| spawn_failure(program, err))?;
        Ok(code(status))
    }

    fn capture(&self, program: &str, args: &[String], env: &[(&str, &str)], remove: &[&str]) -> Result<(i32, String), Fail> {
        let output = command(program, args, env, remove)
            .stdin(Stdio::inherit())
            .stderr(Stdio::inherit())
            .output()
            .map_err(|err| spawn_failure(program, err))?;
        Ok((code(output.status), String::from_utf8_lossy(&output.stdout).into_owned()))
    }
}

/// The Lore binary: `LORE_BIN`, else `lore`.
pub fn program(ctx: &Ctx) -> String {
    ctx.env.get(BIN_VAR).unwrap_or("lore").to_string()
}

/// A fresh access token from the selected profile's Lore slot, refused for an inherited key.
pub fn token(ctx: &Ctx) -> Result<String, Fail> {
    let store = Store::open(ctx.env)?;
    let (name, profile) = select(ctx, &store)?;
    require_own_key(&profile)?;
    auth::bearer(&store, &name, Slot::Lore, &profile, &http::client()?)
}

/// `lore`: `tracker lore [--profile p] -- <lore args...>`; the words after `--` go to the Lore binary
/// verbatim. Without `--` right after the `lore` word tracker's own flags would swallow Lore's.
pub fn lore(ctx: &Ctx, args: &Args, rest: &[&str], runner: &dyn Runner) -> Result<i32, Fail> {
    args.only(&[])?;
    if args.separator != Some(1) {
        return Err(Fail::usage("usage: tracker lore [--profile <name>] -- <lore args...>"));
    }
    if args.has("json") {
        return Err(Fail::usage("`--json` before `--` is tracker's flag; put it after `--` to give it to lore"));
    }
    let token = token(ctx)?;
    let lore_args: Vec<String> = rest.iter().map(|arg| arg.to_string()).collect();
    runner.run(&program(ctx), &lore_args, &[(TOKEN_VAR, &token)], REMOVED_VARS)
}

#[cfg(test)]
#[path = "lore_tests.rs"]
mod lore_tests;
