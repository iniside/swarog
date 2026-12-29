//! The secrets of the providers, sealed under `PAYMENTS_SECRETS_KEK`: those of one provider are read and written as
//! one set.

use std::collections::BTreeMap;

use sealing::Kek;
use sqlx::PgPool;

/// The secrets of a provider as they are stored. `version` is what a change of them names.
pub(crate) struct StoredSecrets {
    /// By name; `None` when they do not open under the key, so they have to be entered again.
    pub values: Option<BTreeMap<String, String>>,
    pub version: i64,
}

fn aad(provider: &str) -> Vec<u8> {
    format!("payments.secrets/{provider}").into_bytes()
}

/// All secrets of `provider`; `None` when none were ever stored.
pub(crate) async fn load_secrets(pool: &PgPool, kek: &Kek, provider: &str) -> anyhow::Result<Option<StoredSecrets>> {
    let row: Option<(Vec<u8>, Vec<u8>, i64)> =
        sqlx::query_as("SELECT nonce, sealed, version FROM payments.secrets WHERE provider = $1")
            .bind(provider)
            .fetch_optional(pool)
            .await?;
    let Some((nonce, sealed, version)) = row else {
        return Ok(None);
    };
    let values = match sealing::open(kek, &aad(provider), &nonce, &sealed) {
        // The error of serde could repeat a part of a secret.
        Some(plain) => Some(
            serde_json::from_slice(&plain)
                .map_err(|_| anyhow::anyhow!("payments: the stored secrets of {provider} are malformed"))?,
        ),
        None => None,
    };
    Ok(Some(StoredSecrets { values, version }))
}

/// Replaces all secrets of `provider` when they are still at `seen_version`, `None` for a provider that has none.
/// `false` when somebody else changed them since; nothing is written then.
pub(crate) async fn save_secrets(
    pool: &PgPool,
    kek: &Kek,
    provider: &str,
    values: &BTreeMap<String, String>,
    seen_version: Option<i64>,
    by: &str,
) -> anyhow::Result<bool> {
    let (nonce, sealed) = sealing::seal(kek, &aad(provider), &serde_json::to_vec(values)?)?;
    let statement = match seen_version {
        None => {
            "INSERT INTO payments.secrets (provider, nonce, sealed, updated_by) \
             SELECT $1, $2, $3, $4 WHERE $5::bigint IS NULL ON CONFLICT (provider) DO NOTHING"
        }
        Some(_) => {
            "UPDATE payments.secrets SET nonce = $2, sealed = $3, updated_by = $4, version = version + 1, \
             updated_at = now() WHERE provider = $1 AND version = $5"
        }
    };
    let written = sqlx::query(statement)
        .bind(provider)
        .bind(nonce)
        .bind(sealed)
        .bind(by)
        .bind(seen_version)
        .execute(pool)
        .await?;
    Ok(written.rows_affected() == 1)
}

#[cfg(test)]
#[path = "secrets_tests.rs"]
mod tests;
