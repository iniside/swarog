//! The place of the pretended provider among the providers; `pretended` is the provider itself.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use sqlx::PgPool;

use crate::border::{Mode, PaymentProvider, ProviderAccount};
use crate::pretended::Pretended;
use crate::registry::{Kind, NoAccount, SecretField};
use crate::secrets::SealedSet;

pub(crate) const FAKE: &str = "fake";

pub(crate) const WEBHOOK_SECRET: &str = "webhook_secret";

const MIN_SECRET_BYTES: usize = 16;

pub(crate) struct Fake {
    pub(crate) pool: PgPool,
}

impl Fake {
    pub(crate) fn speaking(&self, set: &SealedSet) -> Option<Pretended> {
        let secret = set.secrets.get(WEBHOOK_SECRET)?;
        Some(Pretended::new(self.pool.clone(), secret))
    }
}

#[async_trait]
impl Kind for Fake {
    fn name(&self) -> &'static str {
        FAKE
    }

    fn label(&self) -> &'static str {
        "Pretended provider"
    }

    fn pretended(&self) -> bool {
        true
    }

    fn secrets(&self) -> &'static [SecretField] {
        &[SecretField {
            name: WEBHOOK_SECRET,
            label: "Webhook secret",
            help: "Any text of at least 16 characters; it signs the webhooks this provider sends to itself.",
        }]
    }

    async fn account_of(&self, secrets: &BTreeMap<String, String>) -> Result<ProviderAccount, NoAccount> {
        if secrets.get(WEBHOOK_SECRET).map_or(0, String::len) < MIN_SECRET_BYTES {
            return Err(NoAccount::Refused {
                field: WEBHOOK_SECRET,
                why: format!("Enter at least {MIN_SECRET_BYTES} characters"),
            });
        }
        Ok(ProviderAccount {
            id: "pretended".to_owned(),
            mode: Mode::Test,
        })
    }

    fn connect(&self, set: &SealedSet) -> Option<Arc<dyn PaymentProvider>> {
        Some(Arc::new(self.speaking(set)?))
    }
}
