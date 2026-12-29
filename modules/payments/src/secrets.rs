//! The secrets of the providers, sealed under `PAYMENTS_SECRETS_KEK`: those of one provider are read and written as
//! one set, together with the account and the mode they are of.

use std::collections::BTreeMap;

use sealing::Kek;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::border::ProviderAccount;
use crate::savings_schema::may_have_lost_a_customer;

/// What is sealed as one value.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SealedSet {
    pub account: ProviderAccount,
    /// By the name of the secret.
    pub secrets: BTreeMap<String, String>,
}

impl std::fmt::Debug for SealedSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SealedSet({:?}, ..)", self.account)
    }
}

/// Why a stored set cannot be used, so that all its secrets have to be entered again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unopened {
    /// It does not open under the key.
    OtherKey,
    /// It opens, and this version cannot read it.
    Unreadable,
}

/// The secrets of a provider as they are stored. `version` is what a change of them names.
pub(crate) struct StoredSecrets {
    pub set: Result<SealedSet, Unopened>,
    pub version: i64,
    /// Who changed it last, and when, in UTC.
    pub updated_by: String,
    pub updated_at: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Saved {
    Done,
    /// Somebody else changed them since; nothing is written.
    Changed,
    /// This is still open under another account of the provider; nothing is written.
    StillOpen(String),
}

/// What is still open at the provider `$1` under another account than `$2` in the mode `$3`, in words for the
/// operator; no row when nothing is. A key of another account replaces the old one, and what is open under the old
/// one could never be looked up again.
///
/// Every table with savings, payment pages, charges, refunds or removals that wait for the provider is asked here. A writer of such a row
/// holds the provider's row of `payments.secrets` `FOR SHARE`, at the version it read the account from: then either
/// this question sees the row or the writer sees the new version. A payout that is being read is no such row: nothing
/// of ours is under way with it, and it is read on when a key of its account is back. A page counts until three days after
/// its time, so that one the provider never ends does not hold the account for good.
pub(crate) const OPEN_ELSEWHERE_SQL: &str = concat!(
    "\
SELECT what FROM ( \
  SELECT 'a page to save a payment method on', provider, account, mode FROM payments.savings \
   WHERE state IN ('starting', 'open') \
  UNION ALL \
  SELECT 'the removal of a payment method', provider, account, mode FROM payments.methods WHERE state = 'removing' \
  UNION ALL \
  SELECT 'a charge that has not ended', provider, account, mode FROM payments.charges \
   WHERE state IN ('waiting', 'needs_customer') \
  UNION ALL \
  SELECT 'a payment page that has not ended', provider, account, mode FROM payments.pages \
   WHERE state IN ('opening', 'open') AND expires_at > now() - interval '3 days' \
  UNION ALL \
  SELECT 'a refund that has not ended', c.provider, c.account, c.mode \
    FROM payments.refunds r JOIN payments.charges c ON c.id = r.charge_id WHERE r.state = 'waiting' \
  UNION ALL \
  SELECT 'the removal of a deleted account', provider, account, mode FROM payments.customers WHERE state = 'removing' \
  UNION ALL \
  SELECT 'a search for a customer nobody answered about', provider, account, mode FROM payments.savings s \
   WHERE ",
    may_have_lost_a_customer!(),
    ") AS open (what, provider, account, mode) \
 WHERE provider = $1 AND (account, mode) <> ($2, $3) LIMIT 1"
);

const LOAD_SQL: &str = "\
SELECT provider, nonce, sealed, version, updated_by, to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') \
  FROM payments.secrets WHERE provider = $1";

const LOAD_CURRENT_SQL: &str = "\
SELECT provider, nonce, sealed, version, updated_by, to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') \
  FROM payments.secrets WHERE provider = (SELECT value #>> '{}' FROM payments.settings WHERE name = $1)";

type SecretsRow = (String, Vec<u8>, Vec<u8>, i64, String, String);

fn aad(provider: &str) -> Vec<u8> {
    format!("payments.secrets/{provider}").into_bytes()
}

fn opened(
    kek: &Kek,
    (provider, nonce, sealed, version, updated_by, updated_at): SecretsRow,
) -> (String, StoredSecrets) {
    let set = match sealing::open(kek, &aad(&provider), &nonce, &sealed) {
        // The error of serde could repeat a part of a secret.
        Some(plain) => serde_json::from_slice(&plain).map_err(|_| Unopened::Unreadable),
        None => Err(Unopened::OtherKey),
    };
    let stored = StoredSecrets {
        set,
        version,
        updated_by,
        updated_at,
    };
    (provider, stored)
}

/// All secrets of `provider`; `None` when none were ever stored.
pub(crate) async fn load_secrets(pool: &PgPool, kek: &Kek, provider: &str) -> anyhow::Result<Option<StoredSecrets>> {
    let row: Option<SecretsRow> = sqlx::query_as(LOAD_SQL).bind(provider).fetch_optional(pool).await?;
    Ok(row.map(|row| opened(kek, row).1))
}

/// The provider the setting `setting` names, with its secrets; `None` when it names none or none are stored.
pub(crate) async fn load_current(
    pool: &PgPool,
    kek: &Kek,
    setting: &str,
) -> anyhow::Result<Option<(String, StoredSecrets)>> {
    let row: Option<SecretsRow> = sqlx::query_as(LOAD_CURRENT_SQL)
        .bind(setting)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(|row| opened(kek, row)))
}

/// Replaces all secrets of `provider` when they are still at `seen_version`, `None` for a provider that has none,
/// and nothing is open under another account than the one of `set`, by the statement `open_elsewhere`
/// ([`OPEN_ELSEWHERE_SQL`]). Secrets of the same account replace none, so nothing is asked then: a removal can wait
/// under an account that was replaced before.
pub(crate) async fn save_secrets(
    pool: &PgPool,
    kek: &Kek,
    provider: &str,
    set: &SealedSet,
    seen_version: Option<i64>,
    by: &str,
    open_elsewhere: &'static str,
) -> anyhow::Result<Saved> {
    let stored = load_secrets(pool, kek, provider).await?;
    let replaced = stored
        .filter(|s| Some(s.version) == seen_version)
        .and_then(|s| s.set.ok());
    let same_account = replaced.is_some_and(|old| old.account == set.account);
    let (nonce, sealed) = sealing::seal(kek, &aad(provider), &serde_json::to_vec(set)?)?;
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
    let mut tx = pool.begin().await?;
    let written = sqlx::query(statement)
        .bind(provider)
        .bind(nonce)
        .bind(sealed)
        .bind(by)
        .bind(seen_version)
        .execute(&mut *tx)
        .await?;
    if written.rows_affected() != 1 {
        return Ok(Saved::Changed);
    }
    if same_account {
        tx.commit().await?;
        return Ok(Saved::Done);
    }
    // Asked after the write: its lock on the row has waited for every writer of something open.
    let open: Option<String> = sqlx::query_scalar(open_elsewhere)
        .bind(provider)
        .bind(&set.account.id)
        .bind(set.account.mode.word())
        .fetch_optional(&mut *tx)
        .await?;
    if let Some(what) = open {
        return Ok(Saved::StillOpen(what));
    }
    tx.commit().await?;
    Ok(Saved::Done)
}

#[cfg(test)]
#[path = "secrets_tests.rs"]
mod tests;
