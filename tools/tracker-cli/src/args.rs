//! Hand-rolled argument parsing: command words, `--flag value` / `--flag=value`, bool flags,
//! `--help`/`-h`, `-m <message>` for `--message`, and `--` ending the flags.

use crate::Fail;

const VALUE_FLAGS: &[&str] = &[
    "profile",
    "session",
    "config-dir",
    "gateway",
    "api-key-file",
    "client-id",
    "lore-client",
    "project",
    "from",
    "claim",
    "ttl",
    "for",
    "model",
    "limit",
    "cursor",
    "type",
    "priority",
    "flag",
    "area",
    "milestone",
    "roadmap",
    "name",
    "owner",
    "delegate",
    "distinct-because",
    "body",
    "body-file",
    "due",
    "on-behalf-of",
    "query",
    "fields",
    "expected-version",
    "what",
    "quote",
    "by",
    "subject",
    "title",
    "clear",
    "item",
    "repo",
    "state",
    "review",
    "round-limit",
    "approvals",
    "override",
    "source",
    "target",
    "description-file",
    "reviewer",
    "file",
    "line",
    "side",
    "head",
    "agent",
    "task",
    "kind",
    "plan",
    "message",
    "include",
    "extend",
    "extend-area",
    "why",
    "message-file",
    "paths-file",
    "desc",
    "co-author",
    "tag",
    "after",
    "out",
    "format",
    "root",
    "store",
    "remote",
    "sweep",
    "delete",
];
const BOOL_FLAGS: &[&str] = &[
    "json",
    "no-claim",
    "current",
    "replace",
    "draft",
    "force",
    "take-over",
    "none",
    "with-drafts",
];
/// Flags every command accepts.
const GLOBAL_FLAGS: &[&str] = &["profile", "session", "config-dir", "json"];

#[derive(Debug, Default)]
pub struct Args {
    pub words: Vec<String>,
    pub json: bool,
    pub profile: Option<String>,
    pub session: Option<String>,
    pub config_dir: Option<String>,
    /// `--help` or `-h` came before any `--`.
    pub help: bool,
    /// How many command words came before the first `--`; `None` when there was no `--`.
    pub separator: Option<usize>,
    flags: Vec<(String, Option<String>)>,
}

pub fn parse(argv: &[String]) -> Result<Args, Fail> {
    let mut args = Args::default();
    let mut rest = argv.iter();
    let mut words_only = false;
    while let Some(arg) = rest.next() {
        if words_only {
            args.words.push(arg.clone());
            continue;
        }
        if arg == "--" {
            words_only = true;
            args.separator = Some(args.words.len());
            continue;
        }
        if arg == "--help" || arg == "-h" {
            args.help = true;
            continue;
        }
        if arg == "-m" {
            match rest.next() {
                Some(value) if !value.starts_with("--") => {
                    args.flags.push(("message".to_string(), Some(value.clone())))
                }
                _ => return Err(Fail::usage("`-m` needs a value")),
            }
            continue;
        }
        let Some(flag) = arg.strip_prefix("--") else {
            args.words.push(arg.clone());
            continue;
        };
        let (name, inline) = match flag.split_once('=') {
            Some((name, value)) => (name, Some(value.to_string())),
            None => (flag, None),
        };
        if BOOL_FLAGS.contains(&name) {
            if inline.is_some() {
                return Err(Fail::usage(format!("`--{name}` takes no value")));
            }
            args.flags.push((name.to_string(), None));
        } else if VALUE_FLAGS.contains(&name) {
            let value = match inline {
                Some(value) => value,
                None => match rest.next() {
                    Some(value) if !value.starts_with("--") => value.clone(),
                    _ => return Err(Fail::usage(format!("`--{name}` needs a value"))),
                },
            };
            args.flags.push((name.to_string(), Some(value)));
        } else {
            return Err(Fail::usage(format!("unknown flag `--{name}`")));
        }
    }
    args.json = args.flags.iter().any(|(name, _)| name == "json");
    args.profile = args.value("profile")?.map(str::to_string);
    args.session = match args.value("session")? {
        None => None,
        Some(value) if value.trim().is_empty() || value.contains(['\n', '\r']) => {
            return Err(Fail::usage("`--session` must be one non-empty line"));
        }
        Some(value) => Some(value.trim().to_string()),
    };
    args.config_dir = match args.value("config-dir")? {
        None => None,
        Some(value) if value.trim().is_empty() => {
            return Err(Fail::usage("`--config-dir` must not be empty"));
        }
        Some(value) => Some(value.trim().to_string()),
    };
    Ok(args)
}

impl Args {
    /// The flag's value; a value flag given twice is a usage error.
    pub fn value(&self, name: &str) -> Result<Option<&str>, Fail> {
        let mut given = self.flags.iter().filter(|(flag, _)| flag == name);
        let first = given.next();
        if given.next().is_some() {
            return Err(Fail::usage(format!("`--{name}` given twice")));
        }
        Ok(first.and_then(|(_, value)| value.as_deref()))
    }

    /// Every value of a flag that may repeat, in the order given.
    pub fn values(&self, name: &str) -> Vec<&str> {
        self.flags
            .iter()
            .filter(|(flag, _)| flag == name)
            .filter_map(|(_, value)| value.as_deref())
            .collect()
    }

    /// Whether a bool flag was given.
    pub fn has(&self, name: &str) -> bool {
        self.flags.iter().any(|(flag, _)| flag == name)
    }

    pub fn require(&self, name: &str) -> Result<&str, Fail> {
        self.value(name)?
            .ok_or_else(|| Fail::usage(format!("`--{name}` is required")))
    }

    /// Refuses any flag outside `allowed` and the global ones.
    pub fn only(&self, allowed: &[&str]) -> Result<(), Fail> {
        match self
            .flags
            .iter()
            .find(|(name, _)| !GLOBAL_FLAGS.contains(&name.as_str()) && !allowed.contains(&name.as_str()))
        {
            Some((name, _)) => Err(Fail::usage(format!("`--{name}` does not apply to this command"))),
            None => Ok(()),
        }
    }
}

/// The flag's value as an integer.
pub fn int(args: &Args, name: &str) -> Result<Option<i64>, Fail> {
    args.value(name)?
        .map(|value| {
            value
                .parse()
                .map_err(|_| Fail::usage(format!("`--{name} {value}`: expected an integer")))
        })
        .transpose()
}

/// The one remaining command word, named `what` in the error.
pub fn one_word<'a>(rest: &[&'a str], what: &str) -> Result<&'a str, Fail> {
    match rest {
        [word] => Ok(word),
        [] => Err(Fail::usage(format!("expected {what}"))),
        [_, extra, ..] => Err(Fail::usage(format!("unexpected `{extra}`"))),
    }
}

pub fn no_words(rest: &[&str]) -> Result<(), Fail> {
    match rest.first() {
        Some(extra) => Err(Fail::usage(format!("unexpected `{extra}`"))),
        None => Ok(()),
    }
}

#[cfg(test)]
#[path = "args_tests.rs"]
mod args_tests;
