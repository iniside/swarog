use std::ffi::OsString;
use std::sync::Arc;

use outbound::Allowlist;
use reqwest::Url;
use sealing::Kek;
use sqlx::PgPool;

use crate::adapter::ErpAdapter;
use crate::fake::FakeErp;

pub const PROVIDER_ENV: &str = "ERP_PROVIDER";
pub const FAKE_PROVIDER: &str = "fake";
pub const ODOO_PROVIDER: &str = "odoo";
pub const KNOWN_PROVIDERS: &[&str] = &[FAKE_PROVIDER, ODOO_PROVIDER];
/// The KEK the ERP secrets (the Odoo API key) are sealed under in `erp.secrets`.
pub const SECRETS_KEK_ENV: &str = "ERP_SECRETS_KEK";
/// The Odoo base URL, `http` only to an address `ERP_OUTBOUND_ALLOWLIST` names.
pub const ODOO_URL_ENV: &str = "ERP_ODOO_URL";
pub const ODOO_DATABASE_ENV: &str = "ERP_ODOO_DATABASE";
/// The loopback, private, link-local or shared addresses and networks the ERP may resolve to.
pub const OUTBOUND_ALLOWLIST_ENV: &str = "ERP_OUTBOUND_ALLOWLIST";
/// Truthy: anonymize the ERP customer records of a deleted user. Unset is off.
pub const ANONYMIZE_ENV: &str = "ERP_ANONYMIZE_ON_DELETE";

pub(crate) type Env = fn(&str) -> Option<OsString>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProviderKind {
    Fake,
    Odoo,
}

pub(crate) fn provider_kind(raw: Option<&str>) -> anyhow::Result<ProviderKind> {
    match raw.map(str::trim) {
        None | Some("") => anyhow::bail!(
            "{PROVIDER_ENV} is required when erp is composed (one of: {})",
            KNOWN_PROVIDERS.join(", ")
        ),
        Some(FAKE_PROVIDER) => Ok(ProviderKind::Fake),
        Some(ODOO_PROVIDER) => Ok(ProviderKind::Odoo),
        Some(other) => anyhow::bail!(
            "{PROVIDER_ENV}={other:?} is not a known ERP provider (one of: {})",
            KNOWN_PROVIDERS.join(", ")
        ),
    }
}

pub(crate) fn fake_adapter(pool: &PgPool) -> Arc<dyn ErpAdapter> {
    tracing::warn!(
        "erp: {PROVIDER_ENV}={FAKE_PROVIDER}: sales orders go to the fake ERP in schema erp, not to a real ERP"
    );
    Arc::new(FakeErp::new(pool.clone()))
}

pub(crate) struct OdooSettings {
    pub(crate) base: Url,
    pub(crate) database: String,
    pub(crate) allowlist: Allowlist,
    pub(crate) kek: Kek,
}

pub(crate) fn text(env: Env, name: &str) -> anyhow::Result<Option<String>> {
    match env(name) {
        None => Ok(None),
        Some(raw) => {
            let raw = raw
                .into_string()
                .map_err(|_| anyhow::anyhow!("invalid {name}: not UTF-8"))?;
            Ok(Some(raw.trim().to_owned()).filter(|v| !v.is_empty()))
        }
    }
}

/// The Odoo settings; no error holds a value, since a mistyped one may be a secret.
pub(crate) fn odoo_settings(env: Env) -> anyhow::Result<OdooSettings> {
    let raw = text(env, ODOO_URL_ENV)?
        .ok_or_else(|| anyhow::anyhow!("{ODOO_URL_ENV} is required when {PROVIDER_ENV}={ODOO_PROVIDER}"))?;
    let mut base = Url::parse(&raw).map_err(|_| anyhow::anyhow!("invalid {ODOO_URL_ENV}: not a URL"))?;
    if !matches!(base.scheme(), "http" | "https") || base.host().is_none() {
        anyhow::bail!("invalid {ODOO_URL_ENV}: not an http or https URL with a host");
    }
    if !base.username().is_empty() || base.password().is_some() || base.query().is_some() || base.fragment().is_some() {
        anyhow::bail!("invalid {ODOO_URL_ENV}: a user, password, query or fragment is not allowed");
    }
    if !base.path().ends_with('/') {
        let path = format!("{}/", base.path());
        base.set_path(&path);
    }
    let database = text(env, ODOO_DATABASE_ENV)?
        .ok_or_else(|| anyhow::anyhow!("{ODOO_DATABASE_ENV} is required when {PROVIDER_ENV}={ODOO_PROVIDER}"))?;
    if !database.bytes().all(|b| b.is_ascii_graphic()) {
        anyhow::bail!("invalid {ODOO_DATABASE_ENV}: only visible ASCII is allowed");
    }
    let allowlist = match text(env, OUTBOUND_ALLOWLIST_ENV)? {
        None => Allowlist::default(),
        Some(raw) => Allowlist::parse(&raw).map_err(|e| anyhow::anyhow!("invalid {OUTBOUND_ALLOWLIST_ENV}: {e}"))?,
    };
    let kek = Kek::required(SECRETS_KEK_ENV, env(SECRETS_KEK_ENV))?;
    Ok(OdooSettings {
        base,
        database,
        allowlist,
        kek,
    })
}

pub(crate) fn anonymize_on_delete(env: Env) -> anyhow::Result<bool> {
    match text(env, ANONYMIZE_ENV)?.map(|v| v.to_ascii_lowercase()).as_deref() {
        None | Some("0" | "false" | "no" | "off") => Ok(false),
        Some("1" | "true" | "yes" | "on") => Ok(true),
        Some(_) => anyhow::bail!("invalid {ANONYMIZE_ENV}: one of 1, true, yes, on, 0, false, no, off"),
    }
}
