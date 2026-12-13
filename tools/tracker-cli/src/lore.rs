//! `tracker lore -- <lore args...>`: runs the Lore CLI as the profile's agent. The Lore session's
//! access token goes to the child only in its `LORE_IDENTITY_TOKEN` environment variable, never in
//! its arguments; the child inherits stdio and the rest of the environment, and its exit code is
//! tracker's.

use std::process::{Command, Stdio};

use crate::args::Args;
use crate::auth::{self, Slot};
use crate::config::{require_own_key, select, Store};
use crate::{http, Ctx, Fail, EXIT_FAILED};

/// The variable the Lore CLI reads its identity token from.
pub const TOKEN_VAR: &str = "LORE_IDENTITY_TOKEN";
/// Names the Lore binary; `lore` on PATH when unset.
pub const BIN_VAR: &str = "LORE_BIN";

/// Starts a child process with extra environment variables on top of the inherited ones.
pub trait Runner {
    /// Runs with inherited stdio; the child's exit code.
    fn run(&self, program: &str, args: &[String], env: &[(&str, &str)]) -> Result<i32, Fail>;
    /// Runs with stdout captured and stderr inherited; the exit code and stdout.
    // Called by plan step 12.
    #[allow(dead_code)]
    fn capture(&self, program: &str, args: &[String], env: &[(&str, &str)]) -> Result<(i32, String), Fail>;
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

impl Runner for Process {
    fn run(&self, program: &str, args: &[String], env: &[(&str, &str)]) -> Result<i32, Fail> {
        let status = Command::new(program).args(args).envs(env.iter().copied()).status().map_err(|err| spawn_failure(program, err))?;
        Ok(code(status))
    }

    fn capture(&self, program: &str, args: &[String], env: &[(&str, &str)]) -> Result<(i32, String), Fail> {
        let output = Command::new(program)
            .args(args)
            .envs(env.iter().copied())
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

/// `lore`: the words after it go to the Lore binary verbatim.
pub fn lore(ctx: &Ctx, args: &Args, rest: &[&str], runner: &dyn Runner) -> Result<i32, Fail> {
    args.only(&[])?;
    let token = token(ctx)?;
    let lore_args: Vec<String> = rest.iter().map(|arg| arg.to_string()).collect();
    runner.run(&program(ctx), &lore_args, &[(TOKEN_VAR, &token)])
}

#[cfg(test)]
#[path = "lore_tests.rs"]
mod lore_tests;
