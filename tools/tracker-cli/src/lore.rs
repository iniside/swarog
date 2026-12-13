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
    args.only(&["task", "agent", "model"])?;
    if args.separator != Some(1) {
        return Err(Fail::usage("usage: tracker lore [--profile <name>] -- <lore args...>"));
    }
    if args.has("json") {
        return Err(Fail::usage("`--json` before `--` is tracker's flag; put it after `--` to give it to lore"));
    }
    let mut lore_args: Vec<String> = rest.iter().map(|arg| arg.to_string()).collect();
    let signs = message_index(&lore_args);
    if signs.is_none() {
        for flag in ["task", "agent", "model"] {
            if args.value(flag)?.is_some() {
                return Err(Fail::usage(format!("`--{flag}` only applies to lore commit, revision commit and revision amend")));
            }
        }
    }
    let token = token(ctx)?;
    if let Some(at) = signs {
        lore_args[at] = sign(ctx, args, &lore_args[at])?;
    }
    runner.run(&program(ctx), &lore_args, &[(TOKEN_VAR, &token)], REMOVED_VARS)
}

/// The Lore flags that take a value, and how many words each takes.
const LORE_VALUE_FLAGS: &[(&str, usize)] = &[("--link", 1), ("--layer", 1), ("--link-message", 2), ("--layer-message", 2)];

/// The index of the commit message in the Lore words, for `commit <message>`, `revision commit
/// <message>` and `revision amend <message>`: the first positional after the command, skipping
/// the value flags with their counts. `None` for any other command or a commit without a message.
fn message_index(words: &[String]) -> Option<usize> {
    let start = match words {
        [first, ..] if first == "commit" => 1,
        [first, second, ..] if first == "revision" && (second == "commit" || second == "amend") => 2,
        _ => return None,
    };
    let mut at = start;
    while at < words.len() {
        let word = words[at].as_str();
        if !word.starts_with('-') || word == "-" {
            return Some(at);
        }
        at += 1 + LORE_VALUE_FLAGS.iter().find(|(flag, _)| *flag == word).map_or(0, |(_, count)| *count);
    }
    None
}

/// A trailer line: a token, a colon, a space and a value.
fn trailer_name(line: &str) -> Option<&str> {
    let (name, value) = line.split_once(": ")?;
    let token = !name.is_empty() && name.starts_with(|c: char| c.is_ascii_alphabetic()) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    (token && !value.trim().is_empty()).then_some(name)
}

/// The message's own value for a trailer, case-insensitively by name.
fn trailer_value<'a>(message: &'a str, name: &str) -> Option<&'a str> {
    message.lines().filter_map(|line| line.split_once(": ")).find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.trim())
}

fn one_line(name: &str, value: &str) -> Result<(), Fail> {
    if value.trim().is_empty() || value.contains(['\n', '\r']) {
        return Err(Fail::usage(format!("`--{name}` must be one non-empty line")));
    }
    Ok(())
}

/// The message with its trailers: `Task:` (`--task`, else the profile's one claim; a key the tracker
/// does not know is refused), `Agent:` and `Model:` from their flags, each only when the message
/// lacks it (`Model:` also when it holds `Co-Authored-By`). The lines join the message's last
/// paragraph when that holds only trailers, else a new paragraph.
fn sign(ctx: &Ctx, args: &Args, message: &str) -> Result<String, Fail> {
    let (flag_task, agent, model) = (args.value("task")?, args.value("agent")?, args.value("model")?);
    for (name, value) in [("task", flag_task), ("agent", agent), ("model", model)] {
        if let Some(value) = value {
            one_line(name, value)?;
        }
    }
    let session = crate::http::Session::open(ctx)?;
    let known = |key: &str| -> Result<(), Fail> {
        session.call(crate::routes::route("tracker.getItem"), &[("key", key)], Some(&serde_json::json!({}))).map(|_| ())
    };
    let task = match (trailer_value(message, "Task"), flag_task) {
        (Some(held), Some(flag)) if !held.eq_ignore_ascii_case(flag) => {
            return Err(Fail::usage(format!("the message holds `Task: {held}` but `--task {flag}` was given")));
        }
        (Some(held), _) => {
            known(held)?;
            None
        }
        (None, Some(flag)) => {
            known(flag)?;
            Some(flag.to_string())
        }
        (None, None) => {
            let answer = session.call(crate::routes::route("tracker.myClaims"), &[], Some(&serde_json::json!({ "cursor": "", "limit": 0 })))?;
            match crate::claims::items(&answer) {
                [one] => Some(one["key"].as_str().filter(|key| !key.is_empty()).ok_or_else(|| Fail::failed("a claim without a key"))?.to_string()),
                [] => return Err(Fail::usage("no claimed item to sign the commit with: claim one or name it with --task <key>")),
                many => return Err(Fail::usage(format!("{} claimed items: name the commit's with --task <key>", many.len()))),
            }
        }
    };
    let has = |name: &str| trailer_value(message, name).is_some();
    let mut lines = Vec::new();
    if let Some(task) = task {
        lines.push(format!("Task: {task}"));
    }
    if let Some(agent) = agent.filter(|_| !has("Agent")) {
        lines.push(format!("Agent: {agent}"));
    }
    if let Some(model) = model.filter(|_| !has("Model") && !has("Co-Authored-By")) {
        lines.push(format!("Model: {model}"));
    }
    if lines.is_empty() {
        return Ok(message.to_string());
    }
    let body = message.trim_end();
    let last = body.rsplit_once("\n\n");
    Ok(match last {
        Some((_, tail)) if tail.lines().all(|line| trailer_name(line).is_some()) => format!("{body}\n{}", lines.join("\n")),
        _ => format!("{body}\n\n{}", lines.join("\n")),
    })
}

#[cfg(test)]
#[path = "lore_tests.rs"]
mod lore_tests;
