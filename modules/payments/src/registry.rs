//! Which providers this build knows and which of them can be used now.
//!
//! Nothing is cached: every question reads the stored set, so all processes agree and a changed key is used at once.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use opsapi::Error;
use sealing::Kek;
use sqlx::PgPool;

use crate::border::{PaymentProvider, ProviderAccount};
use crate::fake::Fake;
use crate::secrets::{load_current, load_secrets, SealedSet, StoredSecrets, OPEN_ELSEWHERE_SQL};
use crate::stripe::Stripe;

/// The setting with the name of the provider new methods are saved at; JSON `null` for none.
pub(crate) const CURRENT_PROVIDER: &str = "current_provider";

/// The setting with the origins a person may be sent back to, a list of `scheme://host[:port]`.
pub(crate) const RETURN_ORIGINS: &str = "return_origins";

/// The setting with the time zone the days of the schedules are of.
const SCHEDULE_ZONE: &str = "schedule_zone";

/// One of the secrets a provider needs. All of them are kept or none.
pub(crate) struct SecretField {
    pub name: &'static str,
    pub label: &'static str,
    pub help: &'static str,
}

/// Why the account of a key is not known.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum NoAccount {
    /// The secret `field` is no good.
    Refused {
        field: &'static str,
        why: String,
    },
    Unavailable(String),
}

/// A provider this build knows, whether or not it is set up.
#[async_trait]
pub(crate) trait Kind: Send + Sync {
    /// Its name in tables, settings and addresses.
    fn name(&self) -> &'static str;

    fn label(&self) -> &'static str;

    /// Whether it only pretends: no card is real and no money moves, whatever its mode says.
    fn pretended(&self) -> bool;

    fn secrets(&self) -> &'static [SecretField];

    /// Whose key this is, by the provider's own answer.
    async fn account_of(&self, secrets: &BTreeMap<String, String>) -> Result<ProviderAccount, NoAccount>;

    /// The provider speaking for the set's account; `None` when this build cannot use it yet.
    fn connect(&self, set: &SealedSet) -> Option<Arc<dyn PaymentProvider>>;
}

/// A provider that can be used, for the one account its secrets are of.
pub(crate) struct Armed {
    pub account: ProviderAccount,
    /// The version of the secrets, for the writer of a row [`OPEN_ELSEWHERE_SQL`] counts as open.
    pub version: i64,
    pub provider: Arc<dyn PaymentProvider>,
    /// [`Kind::name`].
    pub name: &'static str,
}

pub(crate) struct Registry {
    pub(crate) pool: PgPool,
    pub(crate) kek: Option<Kek>,
    pub(crate) kinds: Vec<Arc<dyn Kind>>,
    pub(crate) current_setting: String,
    pub(crate) origins_setting: String,
    pub(crate) zone_setting: String,
    pub(crate) open_elsewhere: &'static str,
}

pub(crate) fn internal(e: impl std::fmt::Display) -> Error {
    tracing::error!(error = %e, "payments: database error");
    Error::internal("payments: database error")
}

impl Registry {
    pub(crate) fn built_in(pool: PgPool, kek: Option<Kek>) -> Registry {
        Registry {
            kinds: vec![Arc::new(Fake { pool: pool.clone() }), Arc::new(Stripe::default())],
            pool,
            kek,
            current_setting: CURRENT_PROVIDER.to_owned(),
            origins_setting: RETURN_ORIGINS.to_owned(),
            zone_setting: SCHEDULE_ZONE.to_owned(),
            open_elsewhere: OPEN_ELSEWHERE_SQL,
        }
    }

    pub(crate) fn kind(&self, name: &str) -> Option<&Arc<dyn Kind>> {
        self.kinds.iter().find(|k| k.name() == name)
    }

    /// The provider `kind` with the secrets `stored`; `None` when they do not open, lack one this version needs, or
    /// this build cannot use the provider.
    pub(crate) fn arm(kind: &Arc<dyn Kind>, stored: &StoredSecrets) -> Option<Armed> {
        let set = stored.set.as_ref().ok()?;
        if !kind.secrets().iter().all(|s| set.secrets.contains_key(s.name)) {
            return None;
        }
        Some(Armed {
            account: set.account.clone(),
            version: stored.version,
            provider: kind.connect(set)?,
            name: kind.name(),
        })
    }

    /// The provider new methods are saved at; `None` when none is chosen or the chosen one is not armed.
    pub(crate) async fn current(&self) -> Result<Option<Armed>, Error> {
        let Some(kek) = &self.kek else { return Ok(None) };
        let found = load_current(&self.pool, kek, &self.current_setting).await;
        let Some((name, stored)) = found.map_err(internal)? else {
            return Ok(None);
        };
        Ok(self.kind(&name).and_then(|kind| Registry::arm(kind, &stored)))
    }

    /// The provider `provider` as it is set up now, whether or not it is the current one; `None` when it is not armed.
    pub(crate) async fn armed(&self, provider: &str) -> Result<Option<Armed>, Error> {
        let (Some(kek), Some(kind)) = (&self.kek, self.kind(provider)) else {
            return Ok(None);
        };
        let stored = load_secrets(&self.pool, kek, provider).await.map_err(internal)?;
        Ok(stored.and_then(|stored| Registry::arm(kind, &stored)))
    }

    /// Every provider that is armed now.
    pub(crate) async fn all_armed(&self) -> Result<Vec<Armed>, Error> {
        let mut armed = Vec::new();
        for kind in &self.kinds {
            armed.extend(self.armed(kind.name()).await?);
        }
        Ok(armed)
    }

    /// The provider something was kept under, for that account and mode only: under a key of another account or mode
    /// it would be looked for in the wrong place and not found.
    pub(crate) async fn of(&self, provider: &str, account: &ProviderAccount) -> Result<Armed, Error> {
        let armed = self.armed(provider).await?;
        armed
            .filter(|armed| armed.account == *account)
            .ok_or_else(|| Error::unavailable(format!("payments: the provider {provider} is not available")))
    }
}

#[cfg(test)]
#[path = "registry_tests.rs"]
pub(crate) mod tests;
