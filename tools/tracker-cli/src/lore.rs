//! `tracker lore -- <lore args...>`: runs the Lore CLI as the profile's agent. The Lore session's
//! access token goes to the child only in its `LORE_IDENTITY_TOKEN` environment variable, never in
//! its arguments; the child inherits stdio and the rest of the environment except `LORE_ACCESS_TOKEN`,
//! which the Lore CLI would send as the caller's credential and is removed. The child's exit code is
//! tracker's own exit code (a signal-killed child exits 1), so codes 2 and 3 are the Lore CLI's.

use std::path::{Path, PathBuf};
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

/// Starts a child process: the inherited environment, minus `remove`, plus `env`; `dir` is the
/// process cwd for Lore (None: inherit).
pub trait Runner {
    /// Runs with inherited stdio; the child's exit code.
    fn run(
        &self,
        program: &str,
        args: &[String],
        env: &[(&str, &str)],
        remove: &[&str],
        dir: Option<&Path>,
    ) -> Result<i32, Fail>;
    /// Runs with stdout captured and stderr inherited; the exit code and stdout.
    fn capture(
        &self,
        program: &str,
        args: &[String],
        env: &[(&str, &str)],
        remove: &[&str],
        dir: Option<&Path>,
    ) -> Result<(i32, String), Fail>;
    /// Runs with stdout and stderr both captured; the exit code, stdout and stderr.
    fn capture_all(
        &self,
        program: &str,
        args: &[String],
        env: &[(&str, &str)],
        remove: &[&str],
        dir: Option<&Path>,
    ) -> Result<(i32, String, String), Fail> {
        let (code, stdout) = self.capture(program, args, env, remove, dir)?;
        Ok((code, stdout, String::new()))
    }
}

/// The real process runner.
pub struct Process;

fn spawn_failure(program: &str, err: std::io::Error) -> Fail {
    Fail::failed(format!(
        "cannot run `{program}`: {err}; set {BIN_VAR} or put lore on PATH"
    ))
}

/// A child killed by a signal has no code; it counts as a failure.
fn code(status: std::process::ExitStatus) -> i32 {
    status.code().unwrap_or(EXIT_FAILED)
}

fn command(program: &str, args: &[String], env: &[(&str, &str)], remove: &[&str], dir: Option<&Path>) -> Command {
    let mut command = Command::new(program);
    command.args(args).envs(env.iter().copied());
    for name in remove {
        command.env_remove(name);
    }
    if let Some(dir) = dir {
        command.current_dir(dir);
    }
    command
}

impl Runner for Process {
    fn run(
        &self,
        program: &str,
        args: &[String],
        env: &[(&str, &str)],
        remove: &[&str],
        dir: Option<&Path>,
    ) -> Result<i32, Fail> {
        let status = command(program, args, env, remove, dir)
            .status()
            .map_err(|err| spawn_failure(program, err))?;
        Ok(code(status))
    }

    fn capture(
        &self,
        program: &str,
        args: &[String],
        env: &[(&str, &str)],
        remove: &[&str],
        dir: Option<&Path>,
    ) -> Result<(i32, String), Fail> {
        let output = command(program, args, env, remove, dir)
            .stdin(Stdio::inherit())
            .stderr(Stdio::inherit())
            .output()
            .map_err(|err| spawn_failure(program, err))?;
        Ok((
            code(output.status),
            String::from_utf8_lossy(&output.stdout).into_owned(),
        ))
    }

    fn capture_all(
        &self,
        program: &str,
        args: &[String],
        env: &[(&str, &str)],
        remove: &[&str],
        dir: Option<&Path>,
    ) -> Result<(i32, String, String), Fail> {
        let output = command(program, args, env, remove, dir)
            .stdin(Stdio::inherit())
            .output()
            .map_err(|err| spawn_failure(program, err))?;
        Ok((
            code(output.status),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ))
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
        return Err(Fail::usage(
            "`--json` before `--` is tracker's flag; put it after `--` to give it to lore",
        ));
    }
    let mut lore_args: Vec<String> = rest.iter().map(|arg| arg.to_string()).collect();
    let signs = message_index(&lore_args);
    if signs.is_none() {
        for flag in ["task", "agent", "model"] {
            if args.value(flag)?.is_some() {
                return Err(Fail::usage(format!(
                    "`--{flag}` only applies to lore commit, revision commit and revision amend"
                )));
            }
        }
    }
    let token = token(ctx)?;
    if let Some(at) = signs {
        lore_args[at] = sign(ctx, args, &lore_args[at])?;
    }
    let dir = repository_dir(&mut lore_args)?;
    runner.run(
        &program(ctx),
        &lore_args,
        &[(TOKEN_VAR, &token)],
        REMOVED_VARS,
        dir.as_deref(),
    )
}

/// The directory of the first `--repository` before a bare `--`, made absolute in the words too so
/// Lore does not resolve it again from that directory (it resolves `stage` paths against its cwd).
fn repository_dir(words: &mut [String]) -> Result<Option<PathBuf>, Fail> {
    let mut at = 0;
    while at < words.len() && words[at] != "--" {
        let (value, prefix) = match words[at].strip_prefix("--repository=") {
            Some(value) => (value.to_string(), "--repository="),
            None if words[at] == "--repository" && at + 1 < words.len() => {
                at += 1;
                (words[at].clone(), "")
            }
            None => {
                at += 1 + flag_width(&words[at], &[]);
                continue;
            }
        };
        let cwd =
            std::env::current_dir().map_err(|err| Fail::failed(format!("cannot read the working directory: {err}")))?;
        let dir = cwd.join(value);
        words[at] = format!("{prefix}{}", dir.display());
        return Ok(Some(dir));
    }
    Ok(None)
}

/// Lore's global flags that take a value, and how many words each takes: they are legal before and
/// after the subcommand (lore-client/src/cli/cli.rs: `--repository` :34, `--log-level` :38,
/// `--identity` :87, `--identity-token` :94, `--access-token` :101, `--auth-mode` :107,
/// `--max-connections` :116, `--file-count-limit` :120, `--file-size-limit` :124,
/// `--compress-limit` :128, `--max-threads` :132, `--search-limit` :139, `--event-interval` :195).
/// `--stats` takes its value only as `--stats=N`, so it is a plain flag here.
const GLOBAL_VALUE_FLAGS: &[(&str, usize)] = &[
    ("--repository", 1),
    ("--log-level", 1),
    ("--identity", 1),
    ("--identity-token", 1),
    ("--access-token", 1),
    ("--auth-mode", 1),
    ("--max-connections", 1),
    ("--file-count-limit", 1),
    ("--file-size-limit", 1),
    ("--compress-limit", 1),
    ("--max-threads", 1),
    ("--search-limit", 1),
    ("--event-interval", 1),
];

/// `commit` and `revision commit` flags that take values (RevisionCommitArgs, lore-client/src/cli/
/// commands/revision.rs:166-180; `commit` is cli.rs:353).
const COMMIT_VALUE_FLAGS: &[(&str, usize)] = &[
    ("--link", 1),
    ("--layer", 1),
    ("--link-message", 2),
    ("--layer-message", 2),
];

/// `revision amend` takes only its message (RevisionAmendArgs, revision.rs:184-188).
const AMEND_VALUE_FLAGS: &[(&str, usize)] = &[];

/// How many words the flag at `word` takes with it, beyond itself, given the command's own flags.
fn flag_width(word: &str, own: &[(&str, usize)]) -> usize {
    if word.contains('=') {
        return 0;
    }
    own.iter()
        .chain(GLOBAL_VALUE_FLAGS)
        .find(|(flag, _)| *flag == word)
        .map_or(0, |(_, count)| *count)
}

/// The first index at or after `at` that is not a global flag with its value.
fn skip_globals(words: &[String], mut at: usize) -> usize {
    while at < words.len() && words[at].starts_with('-') && words[at] != "--" && words[at] != "-" {
        at += 1 + flag_width(&words[at], &[]);
    }
    at
}

/// The index of the commit message in the Lore words, for `commit <message>`, `revision commit
/// <message>` and `revision amend <message>`: global value flags may precede or follow the
/// command words; the message is the first positional after them, skipping the command's value
/// flags with their counts, or the word after a bare `--`. `None` for any other command or a
/// commit without a message.
fn message_index(words: &[String]) -> Option<usize> {
    let at = skip_globals(words, 0);
    let (start, own) = match words.get(at).map(String::as_str)? {
        "commit" => (at + 1, COMMIT_VALUE_FLAGS),
        "revision" => {
            let next = skip_globals(words, at + 1);
            match words.get(next).map(String::as_str)? {
                "commit" => (next + 1, COMMIT_VALUE_FLAGS),
                "amend" => (next + 1, AMEND_VALUE_FLAGS),
                _ => return None,
            }
        }
        _ => return None,
    };
    let mut at = start;
    while at < words.len() {
        let word = words[at].as_str();
        if word == "--" {
            return (at + 1 < words.len()).then_some(at + 1);
        }
        if !word.starts_with('-') || word == "-" {
            return Some(at);
        }
        at += 1 + flag_width(word, own);
    }
    None
}

/// A trailer line: a token, a colon, a space and a value.
fn trailer_name(line: &str) -> Option<&str> {
    let (name, value) = line.split_once(": ")?;
    let token = !name.is_empty()
        && name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    (token && !value.trim().is_empty()).then_some(name)
}

/// The message's last paragraph when it holds only trailers (the test the server's `trailers_of`
/// applies, modules/tracker/src/trailers.rs:87); a subject or body line is never a trailer.
fn trailer_paragraph(body: &str) -> Option<&str> {
    let (_, tail) = body.trim_end().rsplit_once("\n\n")?;
    tail.lines().all(|line| trailer_name(line).is_some()).then_some(tail)
}

/// The message's own value for a trailer, case-insensitively by name, from its trailer paragraph.
pub(crate) fn trailer_value<'a>(message: &'a str, name: &str) -> Option<&'a str> {
    trailer_paragraph(message)?
        .lines()
        .filter_map(|line| line.split_once(": "))
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.trim())
}

fn one_line(name: &str, value: &str) -> Result<(), Fail> {
    if value.trim().is_empty() || value.contains(['\n', '\r']) {
        return Err(Fail::usage(format!("`--{name}` must be one non-empty line")));
    }
    Ok(())
}

/// `--task`, `--agent` and `--model`, in that order.
pub type SigningFlags<'a> = (Option<&'a str>, Option<&'a str>, Option<&'a str>);

/// The `--task`, `--agent` and `--model` values, each refused unless it is one non-empty line, and trimmed:
/// `tracker lore` and `tracker mr merge` both sign with these trimmed values.
pub fn signing_flags(args: &Args) -> Result<SigningFlags<'_>, Fail> {
    Ok((
        signing_flag(args, "task")?,
        signing_flag(args, "agent")?,
        signing_flag(args, "model")?,
    ))
}

fn signing_flag<'a>(args: &'a Args, name: &str) -> Result<Option<&'a str>, Fail> {
    let Some(value) = args.value(name)? else {
        return Ok(None);
    };
    one_line(name, value)?;
    Ok(Some(value.trim()))
}

pub(crate) fn my_claims(session: &crate::http::Session) -> Result<serde_json::Value, Fail> {
    session.call(
        crate::routes::route("tracker.myClaims"),
        &[],
        Some(&serde_json::json!({ "cursor": "", "limit": 0 })),
    )
}

/// The model of the caller's own claim on `key` (`tracker.myClaims` lists only the claims held by or for the caller).
pub fn claim_model(session: &crate::http::Session, key: &str) -> Result<String, Fail> {
    let answer = my_claims(session)?;
    let claim = crate::claims::items(&answer)
        .iter()
        .find(|item| item["key"].as_str().is_some_and(|held| held.eq_ignore_ascii_case(key)));
    let Some(claim) = claim else {
        return Err(Fail::usage(format!("you hold no claim on task {key}; pass --model")));
    };
    match claim["claim_model"]
        .as_str()
        .map(str::trim)
        .filter(|model| !model.is_empty())
    {
        Some(model) => Ok(model.to_string()),
        None => Err(Fail::usage(format!("task {key} has no claim model; pass --model"))),
    }
}

/// Refuses an item key the tracker does not know (its `tracker.getItem` answer, a 404 included).
pub fn known_task(session: &crate::http::Session, key: &str) -> Result<(), Fail> {
    session
        .call(
            crate::routes::route("tracker.getItem"),
            &[("key", key)],
            Some(&serde_json::json!({})),
        )
        .map(|_| ())
}

/// The message with its trailers: `Task:` (`--task`, else the profile's one claim; a key the tracker
/// does not know is refused), `Agent:` and `Model:` from their flags, each only when the message
/// lacks it (`Model:` also when it holds `Co-Authored-By`). The lines join the message's last
/// paragraph when that holds only trailers, else a new paragraph.
fn sign(ctx: &Ctx, args: &Args, message: &str) -> Result<String, Fail> {
    let normalized = message.replace("\r\n", "\n");
    let message = normalized.as_str();
    let (flag_task, agent, model) = signing_flags(args)?;
    let session = crate::http::Session::open(ctx)?;
    let known = |key: &str| known_task(&session, key);
    let task = match (trailer_value(message, "Task"), flag_task) {
        (Some(held), Some(flag)) if !held.eq_ignore_ascii_case(flag) => {
            return Err(Fail::usage(format!(
                "the message holds `Task: {held}` but `--task {flag}` was given"
            )));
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
            let answer = my_claims(&session)?;
            match crate::claims::items(&answer) {
                [one] => Some(
                    one["key"]
                        .as_str()
                        .filter(|key| !key.is_empty())
                        .ok_or_else(|| Fail::failed("a claim without a key"))?
                        .to_string(),
                ),
                [] => {
                    return Err(Fail::usage(
                        "no claimed item to sign the commit with: claim one or name it with --task <key>",
                    ))
                }
                many => {
                    return Err(Fail::usage(format!(
                        "{} claimed items: name the commit's with --task <key>",
                        many.len()
                    )))
                }
            }
        }
    };
    let mut trailers = Vec::new();
    if let Some(task) = task.as_deref() {
        trailers.push(("Task", task));
    }
    if let Some(agent) = agent {
        trailers.push(("Agent", agent));
    }
    if let Some(model) = model {
        trailers.push(("Model", model));
    }
    Ok(with_trailers(message, &trailers))
}

/// The message with each `(name, value)` trailer it lacks (`Model` also left out when it holds `Co-Authored-By`),
/// joined to its last paragraph when that holds only trailers, else in a new paragraph.
pub(crate) fn with_trailers(message: &str, trailers: &[(&str, &str)]) -> String {
    let has = |name: &str| trailer_value(message, name).is_some();
    let lines: Vec<String> = trailers
        .iter()
        .filter(|(name, _)| !has(name) && !(*name == "Model" && has("Co-Authored-By")))
        .map(|(name, value)| format!("{name}: {value}"))
        .collect();
    if lines.is_empty() {
        return message.to_string();
    }
    let body = message.trim_end();
    match trailer_paragraph(body) {
        Some(_) => format!("{body}\n{}", lines.join("\n")),
        None => format!("{body}\n\n{}", lines.join("\n")),
    }
}

#[cfg(test)]
#[path = "lore_tests.rs"]
mod lore_tests;
