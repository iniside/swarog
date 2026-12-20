use sealing::Kek;
use sqlx::PgPool;

use crate::config::SECRETS_KEK_ENV;

pub(crate) const ODOO_API_KEY: &str = "odoo_api_key";

fn aad(name: &str) -> Vec<u8> {
    format!("erp.secrets/{name}").into_bytes()
}

/// Seals `value` under `kek` as the secret `name`, replacing the one stored before.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "no caller outside the tests until the erp admin page of step 10b"
    )
)]
pub(crate) async fn store_secret(pool: &PgPool, kek: &Kek, name: &str, value: &str) -> anyhow::Result<()> {
    let (nonce, sealed) = sealing::seal(kek, &aad(name), value.as_bytes())?;
    sqlx::query(
        "INSERT INTO erp.secrets (name, nonce, sealed) VALUES ($1, $2, $3) \
         ON CONFLICT (name) DO UPDATE SET nonce = EXCLUDED.nonce, sealed = EXCLUDED.sealed, updated_at = now()",
    )
    .bind(name)
    .bind(nonce)
    .bind(sealed)
    .execute(pool)
    .await?;
    Ok(())
}

/// The secret `name` opened under `kek`; `None` when none is stored.
pub(crate) async fn load_secret(pool: &PgPool, kek: &Kek, name: &str) -> anyhow::Result<Option<String>> {
    let row: Option<(Vec<u8>, Vec<u8>)> = sqlx::query_as("SELECT nonce, sealed FROM erp.secrets WHERE name = $1")
        .bind(name)
        .fetch_optional(pool)
        .await?;
    let Some((nonce, sealed)) = row else {
        return Ok(None);
    };
    let plain = sealing::open(kek, &aad(name), &nonce, &sealed).ok_or_else(|| {
        anyhow::anyhow!(
            "erp: the stored {name} does not open under {SECRETS_KEK_ENV}; enter it again on the erp admin page"
        )
    })?;
    String::from_utf8(plain)
        .map(Some)
        .map_err(|_| anyhow::anyhow!("erp: the stored {name} is not UTF-8"))
}
