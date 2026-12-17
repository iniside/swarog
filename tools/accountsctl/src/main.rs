//! `accountsctl` — the accounts operator CLI.
//!
//!   accountsctl rotate-kek
//!   accountsctl create-client --name <n> --confidential|--public --grant <g>... [flags]
//!   accountsctl client-exists <client-id>
//!   accountsctl check-db

use std::process::ExitCode;
use std::time::Duration;

use accounts::{
    client_audience, create_client, reseal_signing_keys, ClientField, ClientRefusal, NewClientSpec, TokenSigner,
    ISSUER_ENV, KEK_ENV, NEW_KEK_ENV,
};
use anyhow::{anyhow, Context, Result};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;

const USAGE: &str = "\
accountsctl — accounts operator CLI

USAGE:
  accountsctl rotate-kek       re-seal every OIDC signing key from ACCOUNTS_SIGNING_KEK to
                               ACCOUNTS_SIGNING_KEK_NEW in one transaction
  accountsctl create-client    create an OIDC client, as the portal's Create client does
  accountsctl client-exists ID exit 0 printing audience=<its tokens' audience> when the client
                               exists, 1 when it does not, 2 on an error
  accountsctl check-db         connect to DATABASE_URL and print postgres_major=<major version>

rotate-kek, with accounts stopped:
  ACCOUNTS_SIGNING_KEK      the KEK the keys are sealed under now
  ACCOUNTS_SIGNING_KEK_NEW  the KEK to seal them under (openssl rand -base64 32)
  DATABASE_URL              the DSN accounts runs with
Nothing is written when the two KEKs are the same or any key opens under neither.
A key already sealed under ACCOUNTS_SIGNING_KEK_NEW is left as it is, so a re-run
after a partial or mixed table is safe and finishes it.
Then restart accounts with ACCOUNTS_SIGNING_KEK set to the new KEK.

create-client, after the server's first boot, with the env accounts runs with
(DATABASE_URL, ACCOUNTS_SIGNING_KEK, ACCOUNTS_OIDC_ISSUER):
  --name <n>                 the display name
  --confidential | --public  a confidential client gets a secret
  --grant <g>                a grant type; repeat for each
  --audience <a>             the audience of its tokens (default swarog)
  --default-audience <a>     the client_credentials audience when a request names none
  --redirect-uri <u>         repeat for each
  --root-domain <d>          repeat for each
  --scope <s>                repeat for each
Prints client_id=<id> and, for a confidential client, client_secret=<secret> on stdout.
The secret is shown only here; only its digest is stored.";

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["rotate-kek"] => report(rotate_kek().await),
        ["create-client", flags @ ..] => match create_client_spec(flags) {
            Ok(spec) => create(spec).await,
            Err(e) => {
                eprintln!("accountsctl: {e}\n\n{USAGE}");
                ExitCode::from(2)
            }
        },
        ["client-exists", id] => {
            let found = audience(id).await;
            match &found {
                Ok(Some(audience)) => println!("audience={audience}"),
                Ok(None) => {}
                Err(e) => eprintln!("accountsctl: {e:#}"),
            }
            ExitCode::from(exists_code(&found))
        }
        ["check-db"] => report(check_db().await),
        [] | ["help" | "-h" | "--help"] => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn report(done: Result<()>) -> ExitCode {
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("accountsctl: {e:#}");
            ExitCode::FAILURE
        }
    }
}

/// A pool on `DATABASE_URL` that connects on first use.
fn pool() -> Result<PgPool> {
    let dsn =
        std::env::var("DATABASE_URL").map_err(|_| anyhow!("DATABASE_URL is required: the DSN accounts runs with"))?;
    PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(10))
        .connect_lazy(&dsn)
        .context("parse DATABASE_URL")
}

async fn rotate_kek() -> Result<()> {
    let pool = pool()?;
    let old = std::env::var_os(KEK_ENV);
    let new = std::env::var_os(NEW_KEK_ENV);
    let resealed = reseal_signing_keys(&pool, old, new).await?;
    println!("re-sealed {} signing keys under {NEW_KEK_ENV}", resealed.kids.len());
    for kid in &resealed.kids {
        println!("  {kid}");
    }
    if !resealed.already.is_empty() {
        println!(
            "{} signing keys were already under {NEW_KEK_ENV}",
            resealed.already.len()
        );
        for kid in &resealed.already {
            println!("  {kid}");
        }
    }
    println!("restart accounts with {KEK_ENV} set to the value of {NEW_KEK_ENV}");
    Ok(())
}

/// The spec `flags` name; an unknown, repeated or valueless flag is an error. The module checks
/// the values.
fn create_client_spec(flags: &[&str]) -> Result<NewClientSpec, String> {
    let mut spec = NewClientSpec {
        display_name: String::new(),
        confidential: false,
        grants: Vec::new(),
        audience: String::new(),
        default_audience: None,
        redirect_uris: Vec::new(),
        root_domains: Vec::new(),
        scopes: Vec::new(),
        device_code_ttl_secs: None,
    };
    let (mut name, mut kind, mut audience) = (None, None, None);
    let mut rest = flags.iter();
    while let Some(&flag) = rest.next() {
        if let kind_flag @ ("--confidential" | "--public") = flag {
            if kind.replace(kind_flag).is_some() {
                return Err("give one of --confidential and --public, once".to_string());
            }
            continue;
        }
        if !VALUE_FLAGS.contains(&flag) {
            return Err(format!("unknown flag {flag:?}"));
        }
        let value = rest.next().ok_or_else(|| format!("{flag} needs a value"))?.to_string();
        match flag {
            "--name" => once(&mut name, flag, value)?,
            "--audience" => once(&mut audience, flag, value)?,
            "--default-audience" => once(&mut spec.default_audience, flag, value)?,
            "--grant" => spec.grants.push(value),
            "--redirect-uri" => spec.redirect_uris.push(value),
            "--root-domain" => spec.root_domains.push(value),
            "--scope" => spec.scopes.push(value),
            _ => unreachable!("VALUE_FLAGS lists {flag}"),
        }
    }
    spec.display_name = name.ok_or("--name is required")?;
    spec.confidential = kind.ok_or("give one of --confidential and --public")? == "--confidential";
    spec.audience = audience.unwrap_or_default();
    Ok(spec)
}

const VALUE_FLAGS: [&str; 7] = [
    "--name",
    "--audience",
    "--default-audience",
    "--grant",
    "--redirect-uri",
    "--root-domain",
    "--scope",
];

fn once(slot: &mut Option<String>, flag: &str, value: String) -> Result<(), String> {
    if slot.replace(value).is_some() {
        return Err(format!("{flag} is given twice"));
    }
    Ok(())
}

/// The flag a refusal on `field` names.
fn flag_of(field: ClientField) -> &'static str {
    match field {
        ClientField::DisplayName => "--name",
        ClientField::Grants => "--grant",
        ClientField::Audience => "--audience",
        ClientField::DefaultAudience => "--default-audience",
        ClientField::RedirectUris => "--redirect-uri",
        ClientField::RootDomains => "--root-domain",
        ClientField::Scopes => "--scope",
        ClientField::DeviceCodeTtl => "device code lifetime",
    }
}

async fn create(spec: NewClientSpec) -> ExitCode {
    let created = async {
        let pool = pool()?;
        let signer = TokenSigner::new(pool.clone(), std::env::var_os(ISSUER_ENV), std::env::var_os(KEK_ENV))?;
        Ok::<_, anyhow::Error>(create_client(&pool, &signer, &spec).await)
    };
    match created.await {
        Ok(Ok(created)) => {
            for line in created_lines(&created.client_id, created.client_secret.as_deref()) {
                println!("{line}");
            }
            ExitCode::SUCCESS
        }
        Ok(Err(ClientRefusal::Invalid { field, reason })) => {
            eprintln!("accountsctl: {}: {reason}", flag_of(field));
            ExitCode::FAILURE
        }
        Ok(Err(ClientRefusal::Failed(e))) | Err(e) => {
            eprintln!("accountsctl: {e:#}");
            ExitCode::FAILURE
        }
    }
}

/// The `client-exists` exit code: 0 present, 1 absent, 2 an error.
fn exists_code(found: &Result<Option<String>>) -> u8 {
    match found {
        Ok(Some(_)) => 0,
        Ok(None) => 1,
        Err(_) => 2,
    }
}

/// The stdout lines of a created client: its id, then its secret when it is confidential.
fn created_lines(client_id: &str, secret: Option<&str>) -> Vec<String> {
    let mut lines = vec![format!("client_id={client_id}")];
    lines.extend(secret.map(|s| format!("client_secret={s}")));
    lines
}

async fn audience(id: &str) -> Result<Option<String>> {
    Ok(client_audience(&pool()?, id).await?)
}

async fn check_db() -> Result<()> {
    let num: String = sqlx::query_scalar("SELECT current_setting('server_version_num')")
        .fetch_one(&pool()?)
        .await
        .context("connect to DATABASE_URL")?;
    let num: u32 = num.parse().with_context(|| format!("server_version_num {num:?}"))?;
    println!("postgres_major={}", num / 10000);
    Ok(())
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
