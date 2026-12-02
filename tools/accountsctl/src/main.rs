//! `accountsctl` — the accounts operator CLI.
//!
//!   accountsctl rotate-kek

use std::process::ExitCode;

use accounts::{reseal_signing_keys, KEK_ENV, NEW_KEK_ENV};
use anyhow::{anyhow, Context, Result};
use sqlx::postgres::PgPoolOptions;

const USAGE: &str = "\
accountsctl — accounts operator CLI

USAGE:
  accountsctl rotate-kek   re-seal every OIDC signing key from ACCOUNTS_SIGNING_KEK to
                           ACCOUNTS_SIGNING_KEK_NEW in one transaction

rotate-kek, with accounts stopped:
  ACCOUNTS_SIGNING_KEK      the KEK the keys are sealed under now
  ACCOUNTS_SIGNING_KEK_NEW  the KEK to seal them under (openssl rand -base64 32)
  DATABASE_URL              the DSN accounts runs with
Nothing is written when the two KEKs are the same or any key opens under neither.
A key already sealed under ACCOUNTS_SIGNING_KEK_NEW is left as it is, so a re-run
after a partial or mixed table is safe and finishes it.
Then restart accounts with ACCOUNTS_SIGNING_KEK set to the new KEK.";

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["rotate-kek"] => match rotate_kek().await {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("accountsctl: {e:#}");
                ExitCode::FAILURE
            }
        },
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

async fn rotate_kek() -> Result<()> {
    let dsn = std::env::var("DATABASE_URL")
        .map_err(|_| anyhow!("DATABASE_URL is required: the DSN accounts runs with"))?;
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(&dsn)
        .await
        .context("connect to DATABASE_URL")?;
    let old = std::env::var_os(KEK_ENV);
    let new = std::env::var_os(NEW_KEK_ENV);
    let resealed = reseal_signing_keys(&pool, old, new).await?;
    println!("re-sealed {} signing keys under {NEW_KEK_ENV}", resealed.kids.len());
    for kid in &resealed.kids {
        println!("  {kid}");
    }
    if !resealed.already.is_empty() {
        println!("{} signing keys were already under {NEW_KEK_ENV}", resealed.already.len());
        for kid in &resealed.already {
            println!("  {kid}");
        }
    }
    println!("restart accounts with {KEK_ENV} set to the value of {NEW_KEK_ENV}");
    Ok(())
}
