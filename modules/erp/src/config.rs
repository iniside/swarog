use std::sync::Arc;

use sqlx::PgPool;

use crate::adapter::ErpAdapter;
use crate::fake::FakeErp;

pub const PROVIDER_ENV: &str = "ERP_PROVIDER";
pub const FAKE_PROVIDER: &str = "fake";
pub const KNOWN_PROVIDERS: &[&str] = &[FAKE_PROVIDER];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProviderKind {
    Fake,
}

pub(crate) fn provider_kind(raw: Option<&str>) -> anyhow::Result<ProviderKind> {
    match raw.map(str::trim) {
        None | Some("") => anyhow::bail!(
            "{PROVIDER_ENV} is required when erp is composed (one of: {})",
            KNOWN_PROVIDERS.join(", ")
        ),
        Some(FAKE_PROVIDER) => Ok(ProviderKind::Fake),
        Some(other) => anyhow::bail!(
            "{PROVIDER_ENV}={other:?} is not a known ERP provider (one of: {})",
            KNOWN_PROVIDERS.join(", ")
        ),
    }
}

pub(crate) fn adapter(kind: ProviderKind, pool: &PgPool) -> Arc<dyn ErpAdapter> {
    match kind {
        ProviderKind::Fake => {
            tracing::warn!(
                "erp: {PROVIDER_ENV}={FAKE_PROVIDER}: sales orders go to the fake ERP in schema erp, not to a real ERP"
            );
            Arc::new(FakeErp::new(pool.clone()))
        }
    }
}
