use sealing::Kek;
use sqlx::PgPool;

use crate::SECRETS_KEK_ENV;

pub(crate) const FAKE_WEBHOOK_SECRET: &str = "fake_webhook_secret";

pub(crate) const STRIPE_SECRET_KEY: &str = "stripe_secret_key";

pub(crate) const STRIPE_WEBHOOK_SECRET: &str = "stripe_webhook_secret";

fn aad(name: &str) -> Vec<u8> {
    format!("store.secrets/{name}").into_bytes()
}

/// Seals `value` under `kek` as the secret `name`, replacing the one stored before.
pub(crate) async fn store_secret(pool: &PgPool, kek: &Kek, name: &str, value: &str) -> anyhow::Result<()> {
    let (nonce, sealed) = sealing::seal(kek, &aad(name), value.as_bytes())?;
    sqlx::query(
        "INSERT INTO store.secrets (name, nonce, sealed) VALUES ($1, $2, $3) \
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
    let row: Option<(Vec<u8>, Vec<u8>)> = sqlx::query_as("SELECT nonce, sealed FROM store.secrets WHERE name = $1")
        .bind(name)
        .fetch_optional(pool)
        .await?;
    let Some((nonce, sealed)) = row else {
        return Ok(None);
    };
    let plain = sealing::open(kek, &aad(name), &nonce, &sealed).ok_or_else(|| {
        anyhow::anyhow!(
            "store: the stored {name} does not open under {SECRETS_KEK_ENV}; enter it again on the store admin page"
        )
    })?;
    String::from_utf8(plain)
        .map(Some)
        .map_err(|_| anyhow::anyhow!("store: the stored {name} is not UTF-8"))
}
