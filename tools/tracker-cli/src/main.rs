//! `tracker`: the agent tracker's command-line client. It speaks plain JSON over HTTP to the
//! gateway and depends on no workspace crate.

mod agent;
mod args;
mod auth;
mod config;
mod http;
mod login;
mod routes;

#[cfg(test)]
mod test_support;

use std::io::Write;

use serde_json::Value;

pub const EXIT_FAILED: i32 = 1;
pub const EXIT_USAGE: i32 = 2;

/// Why a command did not succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fail {
    /// Bad arguments: exit 2.
    Usage(String),
    /// Refused by the server or failed locally: exit 1. `status` is the HTTP status when a
    /// server answered; `message` is its body text as sent.
    Failed { status: Option<u16>, message: String },
}

impl Fail {
    pub fn usage(message: impl Into<String>) -> Self {
        Fail::Usage(message.into())
    }

    pub fn failed(message: impl Into<String>) -> Self {
        Fail::Failed { status: None, message: message.into() }
    }
}

pub struct Ctx<'a> {
    pub env: &'a config::Env,
    pub json: bool,
    /// `--profile`, when given.
    pub profile: Option<String>,
}

const USAGE: &str = "\
usage: tracker [--profile <name>] [--json] <command>

commands:
  profile add <name> --gateway <origin> --api-key-file <path> [--client-id <id>] [--project <key>]
  profile list
  profile use <name>
  login
  logout
  agent create <role>
  agent list
  agent session <agent> --profile <target> [--from <caller>] [--client-id <id>]
  agent disable|enable|delete <agent>

<agent> is an agent's id or its Name#1234 handle.
";

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let env = config::Env::from_process();
    let code = run(&argv, &env, &mut std::io::stdout(), &mut std::io::stderr());
    std::process::exit(code);
}

pub fn run(argv: &[String], env: &config::Env, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let args = match args::parse(argv) {
        Ok(args) => args,
        Err(fail) => return report(&fail, false, out, err),
    };
    let ctx = Ctx { env, json: args.json, profile: args.profile.clone() };
    match dispatch(&ctx, &args, out, err) {
        Ok(()) => 0,
        Err(fail) => report(&fail, ctx.json, out, err),
    }
}

fn dispatch(ctx: &Ctx, args: &args::Args, out: &mut dyn Write, err: &mut dyn Write) -> Result<(), Fail> {
    let words: Vec<&str> = args.words.iter().map(String::as_str).collect();
    match words.as_slice() {
        [] | ["help"] => {
            args.only(&[])?;
            out.write_all(USAGE.as_bytes()).map_err(|err| Fail::failed(format!("stdout: {err}")))
        }
        ["profile", "add", rest @ ..] => config::profile_add(ctx, args, rest, out),
        ["profile", "list", rest @ ..] => config::profile_list(ctx, args, rest, out),
        ["profile", "use", rest @ ..] => config::profile_use(ctx, args, rest, out),
        ["login", rest @ ..] => login::login(ctx, args, rest, out, err),
        ["logout", rest @ ..] => login::logout(ctx, args, rest, out),
        ["agent", "create", rest @ ..] => agent::create(ctx, args, rest, out),
        ["agent", "list", rest @ ..] => agent::list(ctx, args, rest, out),
        ["agent", "session", rest @ ..] => agent::session(ctx, args, rest, out),
        ["agent", verb @ ("disable" | "enable" | "delete"), rest @ ..] => agent::change(ctx, args, verb, rest, out),
        _ => Err(Fail::usage(format!("unknown command `{}`", words.join(" ")))),
    }
}

/// Writes a command's result: `json` with `--json`, else `text`.
pub fn emit(ctx: &Ctx, out: &mut dyn Write, text: &str, json: &Value) -> Result<(), Fail> {
    let written = if ctx.json { writeln!(out, "{json}") } else { writeln!(out, "{text}") };
    written.map_err(|err| Fail::failed(format!("stdout: {err}")))
}

/// Prints a failure and returns its exit code: a usage error to stderr (exit 2); a refusal as
/// the server's text on stderr, or with `--json` as `{"error":{"status","message"}}` on stdout (exit 1).
pub fn report(fail: &Fail, json: bool, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    match fail {
        Fail::Usage(message) => {
            let _ = writeln!(err, "tracker: {message} (see `tracker help`)");
            EXIT_USAGE
        }
        Fail::Failed { status, message } => {
            if json {
                let _ = writeln!(out, "{}", http::error_json(*status, message));
            } else {
                let _ = writeln!(err, "{message}");
            }
            EXIT_FAILED
        }
    }
}
