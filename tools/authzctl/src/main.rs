//! `authzctl` — the authz operator CLI.
//!
//!   authzctl grant-global --kind <k> --client <id> --role <r>

use std::process::ExitCode;
use std::time::Duration;

use authz::{OperatorGrantError, Service};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;

const USAGE: &str = "\
authzctl — authz operator CLI

USAGE:
  authzctl grant-global --kind <k> --client <id> --role <r>
      give the OIDC client <id> the role <r> on the whole kind <k>, replacing its global
      role; giving the role it already holds is a no-op

With DATABASE_URL, after the server's first boot. The client is not looked up in accounts:
name one that exists (accountsctl create-client prints its id). A deleted client is refused.

Exit codes: 0 done, 3 the kind or the role is not declared yet (the module that declares it
has not started; retry), 2 a usage or connection error, 1 any other refusal.";

/// Exit code: the kind or the role is not declared yet.
const NOT_DECLARED: u8 = 3;
/// Exit code: a usage or connection error.
const USAGE_ERROR: u8 = 2;
/// Exit code: any other refusal.
const REFUSED: u8 = 1;

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["grant-global", flags @ ..] => match grant_args(flags) {
            Ok(grant) => match connect().await {
                Ok(pool) => ExitCode::from(grant_global(&pool, &grant).await),
                Err(e) => {
                    eprintln!("authzctl: {e}");
                    ExitCode::from(USAGE_ERROR)
                }
            },
            Err(e) => {
                eprintln!("authzctl: {e}\n\n{USAGE}");
                ExitCode::from(USAGE_ERROR)
            }
        },
        ["help" | "-h" | "--help"] => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(USAGE_ERROR)
        }
    }
}

/// The arguments of `grant-global`.
#[derive(Debug, PartialEq)]
struct Grant {
    kind: String,
    client: String,
    role: String,
}

/// Parses `--kind <k> --client <id> --role <r>` in any order, each exactly once and not empty.
fn grant_args(flags: &[&str]) -> Result<Grant, String> {
    let (mut kind, mut client, mut role) = (None, None, None);
    let mut it = flags.iter();
    while let Some(flag) = it.next() {
        let slot = match *flag {
            "--kind" => &mut kind,
            "--client" => &mut client,
            "--role" => &mut role,
            other => return Err(format!("unknown argument {other}")),
        };
        let value = it
            .next()
            .filter(|v| !v.is_empty())
            .ok_or_else(|| format!("{flag} needs a value"))?;
        if slot.replace(value.to_string()).is_some() {
            return Err(format!("{flag} given twice"));
        }
    }
    let need = |v: Option<String>, flag: &str| v.ok_or_else(|| format!("{flag} is required"));
    Ok(Grant {
        kind: need(kind, "--kind")?,
        client: need(client, "--client")?,
        role: need(role, "--role")?,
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

/// Sets the global role through authz's own checks; the exit code, with the refusal on stderr.
async fn grant_global(pool: &PgPool, grant: &Grant) -> u8 {
    let svc = Service::new(pool.clone());
    match svc
        .set_client_global_role_unchecked(&grant.kind, &grant.client, &grant.role)
        .await
    {
        Ok(()) => {
            println!(
                "client {} holds role {} on kind {}",
                grant.client, grant.role, grant.kind
            );
            0
        }
        Err(OperatorGrantError::NotDeclared(e)) => {
            eprintln!("authzctl: not declared yet: {}", e.msg);
            NOT_DECLARED
        }
        Err(OperatorGrantError::Refused(e)) => {
            eprintln!("authzctl: refused: {}", e.msg);
            REFUSED
        }
    }
}

#[cfg(test)]
mod tests;
