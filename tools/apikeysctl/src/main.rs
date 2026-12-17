//! `apikeysctl` — the apikeys operator CLI.
//!
//!   apikeysctl create-role --name <r> --policy <p>
//!   apikeysctl set-policy --name <r> --from <shown> --policy <p>
//!   apikeysctl create-key --name <k> --role <r> [--out <file>]

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use apikeys::{RoleEnsured, Service, WriteError};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;

const USAGE: &str = "\
apikeysctl — apikeys operator CLI

USAGE:
  apikeysctl create-role --name <r> --policy <p>
      create the role <r> with the policy <p> (`full` or a comma-separated list of wire
      methods); a role <r> that exists keeps its stored policy, printed as the line
      stored_policy=<p>
  apikeysctl set-policy --name <r> --from <shown> --policy <p>
      set the policy of the role <r> to <p> while its stored policy is still <shown> (the
      stored_policy=<p> create-role printed); a role holding another policy, or gone, is
      refused and keeps what it holds
  apikeysctl create-key --name <k> --role <r> [--out <file>]
      create the key <k> under the role <r>; its secret is printed to stdout, or written to
      <file> when --out is given (a new file: an existing one is refused before the key is
      created). The secret is shown only here; a lost secret means a new key.

With DATABASE_URL, after the server's first boot.

Exit codes: 0 done, 2 a usage, connection or --out file error, 1 any other refusal (an
invalid name or policy, a key name taken, a missing role, a stored policy other than --from).";

/// Exit code: a usage, connection or `--out` file error.
const USAGE_ERROR: u8 = 2;
/// Exit code: any other refusal.
const REFUSED: u8 = 1;
/// The `created_by` recorded on a key this tool creates.
const CREATOR: &str = "apikeysctl";

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["create-role", flags @ ..] => match role_args(flags) {
            Ok(role) => match connect().await {
                Ok(pool) => create_role(&pool, &role).await,
                Err(e) => usage_error(&e),
            },
            Err(e) => usage_error(&format!("{e}\n\n{USAGE}")),
        },
        ["set-policy", flags @ ..] => match policy_args(flags) {
            Ok(set) => match connect().await {
                Ok(pool) => set_policy(&pool, &set).await,
                Err(e) => usage_error(&e),
            },
            Err(e) => usage_error(&format!("{e}\n\n{USAGE}")),
        },
        ["create-key", flags @ ..] => match key_args(flags) {
            Ok(key) => match connect().await {
                Ok(pool) => create_key(&pool, &key).await,
                Err(e) => usage_error(&e),
            },
            Err(e) => usage_error(&format!("{e}\n\n{USAGE}")),
        },
        ["help" | "-h" | "--help"] => {
            println!("{USAGE}");
            0
        }
        _ => usage_error(USAGE),
    };
    ExitCode::from(code)
}

fn usage_error(msg: &str) -> u8 {
    eprintln!("apikeysctl: {msg}");
    USAGE_ERROR
}

/// The arguments of `create-role`.
#[derive(Debug, PartialEq)]
struct Role {
    name: String,
    policy: String,
}

/// The arguments of `set-policy`.
#[derive(Debug, PartialEq)]
struct PolicySet {
    name: String,
    from: String,
    policy: String,
}

/// The arguments of `create-key`. No field holds a secret: the module generates it.
#[derive(Debug, PartialEq)]
struct Key {
    name: String,
    role: String,
    out: Option<PathBuf>,
}

/// Parses `flags` as `--flag <value>` pairs, each of `allowed` at most once and not empty.
fn parse_flags(flags: &[&str], allowed: &[&str]) -> Result<Vec<Option<String>>, String> {
    let mut values = vec![None; allowed.len()];
    let mut it = flags.iter();
    while let Some(flag) = it.next() {
        let slot = allowed
            .iter()
            .position(|a| a == flag)
            .ok_or_else(|| format!("unknown argument {flag}"))?;
        let value = it
            .next()
            .filter(|v| !v.is_empty())
            .ok_or_else(|| format!("{flag} needs a value"))?;
        if values[slot].replace(value.to_string()).is_some() {
            return Err(format!("{flag} given twice"));
        }
    }
    Ok(values)
}

fn required(value: Option<String>, flag: &str) -> Result<String, String> {
    value.ok_or_else(|| format!("{flag} is required"))
}

/// The flags `create-role` accepts.
const ROLE_FLAGS: [&str; 2] = ["--name", "--policy"];
/// The flags `set-policy` accepts.
const POLICY_FLAGS: [&str; 3] = ["--name", "--from", "--policy"];
/// The flags `create-key` accepts; none takes a secret.
const KEY_FLAGS: [&str; 3] = ["--name", "--role", "--out"];

/// Parses `--name <r> --policy <p>` in any order.
fn role_args(flags: &[&str]) -> Result<Role, String> {
    let mut v = parse_flags(flags, &ROLE_FLAGS)?.into_iter();
    let (name, policy) = (v.next().flatten(), v.next().flatten());
    Ok(Role {
        name: required(name, "--name")?,
        policy: required(policy, "--policy")?,
    })
}

/// Parses `--name <r> --from <shown> --policy <p>` in any order.
fn policy_args(flags: &[&str]) -> Result<PolicySet, String> {
    let mut v = parse_flags(flags, &POLICY_FLAGS)?.into_iter();
    let (name, from, policy) = (v.next().flatten(), v.next().flatten(), v.next().flatten());
    Ok(PolicySet {
        name: required(name, "--name")?,
        from: required(from, "--from")?,
        policy: required(policy, "--policy")?,
    })
}

/// Parses `--name <k> --role <r> [--out <file>]` in any order.
fn key_args(flags: &[&str]) -> Result<Key, String> {
    let mut v = parse_flags(flags, &KEY_FLAGS)?.into_iter();
    let (name, role, out) = (v.next().flatten(), v.next().flatten(), v.next().flatten());
    Ok(Key {
        name: required(name, "--name")?,
        role: required(role, "--role")?,
        out: out.map(PathBuf::from),
    })
}

async fn connect() -> Result<PgPool, String> {
    let dsn = std::env::var("DATABASE_URL").map_err(|_| "DATABASE_URL is not set".to_string())?;
    PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(10))
        .connect(&dsn)
        .await
        .map_err(|e| format!("connect DATABASE_URL: {e}"))
}

/// Creates the role unless it exists, through apikeys' own checks; the exit code, with the
/// refusal on stderr.
async fn create_role(pool: &PgPool, role: &Role) -> u8 {
    match Service::new(pool.clone()).ensure_role(&role.name, &role.policy).await {
        Ok(ensured) => {
            print!("{}", role_report(role, &ensured));
            0
        }
        Err(e) => refused(&e),
    }
}

/// What create-role prints: a sentence for the operator and, for a role that exists, the
/// line `stored_policy=<p>` that scripts read (lore-install.sh compares it with its own).
fn role_report(role: &Role, ensured: &RoleEnsured) -> String {
    match ensured {
        RoleEnsured::Created => format!("role {} created with policy {}\n", role.name, role.policy),
        RoleEnsured::Present { policy } => {
            format!(
                "role {} exists; its stored policy {policy} is kept\nstored_policy={policy}\n",
                role.name
            )
        }
    }
}

/// Sets the role's policy while it still holds `--from`, through apikeys' own checks; the exit
/// code, with the refusal on stderr.
async fn set_policy(pool: &PgPool, set: &PolicySet) -> u8 {
    match Service::new(pool.clone())
        .replace_policy(&set.name, &set.from, &set.policy)
        .await
    {
        Ok(()) => {
            println!(
                "role {} now holds the policy {} (was {})",
                set.name, set.policy, set.from
            );
            0
        }
        Err(e) => refused(&e),
    }
}

fn refused(e: &WriteError) -> u8 {
    eprintln!("apikeysctl: refused: {e}");
    REFUSED
}

/// Creates the key through apikeys' own writer and hands its secret to stdout or the `--out`
/// file, never to stderr or a log; the exit code. The `--out` file is created before the key,
/// so a file that cannot be created never strands a key whose secret nobody saw.
async fn create_key(pool: &PgPool, key: &Key) -> u8 {
    let mut out = match &key.out {
        Some(path) => match new_secret_file(path) {
            Ok(file) => Some((path.as_path(), file)),
            Err(e) => return usage_error(&format!("--out {}: {e}", path.display())),
        },
        None => None,
    };
    let secret = match Service::new(pool.clone())
        .create_key(&key.name, &key.role, CREATOR)
        .await
    {
        Ok((secret, _prefix)) => secret,
        Err(e) => {
            if let Some((path, file)) = out.take() {
                drop(file);
                let _ = std::fs::remove_file(path);
            }
            return refused(&e);
        }
    };
    match out {
        None => {
            println!("{secret}");
            0
        }
        Some((path, mut file)) => match writeln!(file, "{secret}").and_then(|()| file.sync_all()) {
            Ok(()) => {
                println!(
                    "key {} created under role {}; its secret is in {}",
                    key.name,
                    key.role,
                    path.display()
                );
                0
            }
            Err(e) => {
                drop(file);
                let _ = std::fs::remove_file(path);
                eprintln!(
                    "apikeysctl: key {} was created but its secret could not be written to {}: {e}; \
                     revoke it on the API keys admin page and create a new one",
                    key.name,
                    path.display()
                );
                REFUSED
            }
        },
    }
}

/// Creates `path` as a new file readable only by its owner where the OS has modes; an
/// existing file is refused, so a rerun never overwrites a secret already handed out.
fn new_secret_file(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

#[cfg(test)]
mod tests;
