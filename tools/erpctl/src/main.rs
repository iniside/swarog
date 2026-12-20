//! `erpctl` — the erp operator CLI.
//!
//!   erpctl set-odoo-key < key-file

use std::io::Read;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use erp::SECRETS_KEK_ENV;
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;

const USAGE: &str = "\
erpctl — erp operator CLI

USAGE:
  erpctl set-odoo-key   read the Odoo API key from stdin and store it sealed in erp.secrets

set-odoo-key, before the first start with ERP_PROVIDER=odoo or to replace the key, with the env
erp runs with:
  ERP_SECRETS_KEK  the KEK the key is sealed under
  DATABASE_URL     the DSN erp runs with
One trailing newline is dropped; an empty key is refused. The key is never printed.
A running erp keeps the key it loaded until its next start; the erp admin page replaces it at once.";

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["set-odoo-key"] => report(set_odoo_key().await),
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
            eprintln!("erpctl: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn pool() -> Result<PgPool> {
    let dsn = std::env::var("DATABASE_URL").map_err(|_| anyhow!("DATABASE_URL is required: the DSN erp runs with"))?;
    PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(10))
        .connect_lazy(&dsn)
        .context("parse DATABASE_URL")
}

fn key_from(input: &str) -> Result<&str> {
    let key = input
        .strip_suffix("\r\n")
        .or_else(|| input.strip_suffix('\n'))
        .unwrap_or(input);
    if key.trim().is_empty() {
        bail!("no Odoo API key on stdin");
    }
    Ok(key)
}

async fn set_odoo_key() -> Result<()> {
    let mut input = String::new();
    std::io::stdin()
        .read_to_string(&mut input)
        .context("read the key from stdin")?;
    let key = key_from(&input)?;
    let kek = std::env::var_os(SECRETS_KEK_ENV);
    if kek.is_none() {
        bail!("{SECRETS_KEK_ENV} is required: the KEK erp runs with");
    }
    erp::set_odoo_key(&pool()?, kek, key).await?;
    println!("stored the Odoo API key sealed under {SECRETS_KEK_ENV}");
    Ok(())
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
