//! The default global role: with `LOREHUB_DEFAULT_GLOBAL_ROLE` set, a user who registers with a
//! non-guest identity (`user.registered`) and a guest who gains one (`user.promoted`) each
//! receive that global role on kind `lorehub`, written by two durable subscriptions through authz's
//! checked global grant expecting no global role. A user who already holds a global role there,
//! any one, keeps it, so a redelivery writes nothing. Both subscriptions start `AfterRegistration`:
//! no existing account is backfilled. Unset, they still run and grant nothing.
//!
//! A configured role the kind lacks is checked in `start` (the `/readyz` check
//! `lorehub-default-role`, red while it is missing); a delivery meeting it is logged and acknowledged,
//! so one missing role never stalls the subscriptions. An unreachable authz fails the delivery and
//! the plane retries it.

use std::ffi::OsString;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use accountsevents::{UserPromoted, UserRegistered};
use authzapi::{AuthzWrite, Principal, PrincipalKind, RoleInfo};
use opsapi::{Error, Status};

use crate::catalog::{CatalogState, FIRST_BACKOFF, KIND, MAX_BACKOFF};

/// The global role every non-guest user receives on kind `lorehub`; optional, blank = unset.
pub(crate) const ROLE_VAR: &str = "LOREHUB_DEFAULT_GLOBAL_ROLE";
/// The `/readyz` check that is red while the configured role is not declared on kind `lorehub`;
/// absent when none is configured.
pub(crate) const READY_CHECK: &str = "lorehub-default-role";

/// The subscription on `user.registered`. The id and start position are a durable contract:
/// changing either is a new subscription.
pub(crate) const REGISTERED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "lorehub.user-registered.v1",
    start: bus::StartPosition::AfterRegistration,
};
/// The subscription on `user.promoted`, the guest who gains a non-guest identity.
pub(crate) const PROMOTED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "lorehub.user-promoted.v1",
    start: bus::StartPosition::AfterRegistration,
};

/// The role read from [`ROLE_VAR`] through `env`: `None` when it is unset or blank, an error when
/// it is not UTF-8 or not a role name authz accepts (`authzapi::check_name`). Only its format is
/// checked here; whether kind `lorehub` declares it is [`check_until_declared`]'s.
pub(crate) fn configured(env: &dyn Fn(&str) -> Option<OsString>) -> anyhow::Result<Option<String>> {
    let Some(raw) = env(ROLE_VAR) else {
        return Ok(None);
    };
    let role = raw
        .into_string()
        .map_err(|_| anyhow::anyhow!("invalid {ROLE_VAR}: value is not valid UTF-8"))?;
    if role.trim().is_empty() {
        return Ok(None);
    }
    authzapi::check_name(ROLE_VAR, &role).map_err(|e| anyhow::anyhow!("invalid {ROLE_VAR}: {}", e.msg))?;
    Ok(Some(role))
}

/// The grant both subscriptions run.
pub(crate) struct DefaultRole {
    role: Option<String>,
    write: Arc<dyn AuthzWrite>,
    /// lorehub's own kind and roles declaration (`lorehub-catalog`): until it lands, an unknown role may
    /// be one lorehub has not declared yet, so the delivery fails and is retried instead.
    catalog: Arc<CatalogState>,
}

impl DefaultRole {
    pub(crate) fn new(role: Option<String>, write: Arc<dyn AuthzWrite>, catalog: Arc<CatalogState>) -> DefaultRole {
        DefaultRole { role, write, catalog }
    }

    /// `user.registered`: a guest is granted at its promotion, never here.
    pub(crate) async fn registered(&self, e: &UserRegistered) -> Result<(), Error> {
        if e.provider == accountsevents::providers::GUEST {
            return Ok(());
        }
        self.grant(&e.user_id).await
    }

    /// `user.promoted`.
    pub(crate) async fn promoted(&self, e: &UserPromoted) -> Result<(), Error> {
        self.grant(&e.user_id).await
    }

    /// Grants the role to `user_id` unless it holds a global role on the kind. Ok also for a
    /// user deleted since (nothing to grant to), and for a role the kind lacks once lorehub's roles
    /// are declared (logged; the readiness check is red). Every other error fails the delivery.
    async fn grant(&self, user_id: &str) -> Result<(), Error> {
        let Some(role) = &self.role else {
            return Ok(());
        };
        let principal = Principal {
            kind: PrincipalKind::User,
            id: user_id.to_string(),
        };
        let Err(e) = self
            .write
            .grant_global_checked(KIND.into(), principal, None, role.clone())
            .await
        else {
            tracing::info!(user = %user_id, role = %role, "lorehub: granted the default global role");
            return Ok(());
        };
        let is = |status: Status, code: &str| e.status == status && e.msg == code;
        if is(Status::Conflict, authzapi::ALREADY_GRANTED) {
            return Ok(());
        }
        if is(Status::Conflict, authzapi::USER_DELETED) || is(Status::NotFound, authzapi::UNKNOWN_USER) {
            tracing::info!(user = %user_id, error = %e, "lorehub: no default global role for a deleted user");
            return Ok(());
        }
        if is(Status::NotFound, authzapi::UNKNOWN_ROLE) && self.catalog.get().is_ok() {
            tracing::error!(
                user = %user_id,
                role = %role,
                "lorehub: {ROLE_VAR} names a role kind lorehub does not declare; the user gets none"
            );
            return Ok(());
        }
        Err(e)
    }
}

/// Asks `roles` (kind `lorehub`'s roles) until they hold `role`, keeping `state` red until then and
/// waiting `sleep(backoff)` after each miss or failure; the backoff doubles from
/// [`FIRST_BACKOFF`] up to [`MAX_BACKOFF`]. An operator who adds the role turns it green.
pub(crate) async fn check_until_declared<R, RF, S, F>(role: &str, state: &CatalogState, mut roles: R, mut sleep: S)
where
    R: FnMut() -> RF,
    RF: Future<Output = Result<Vec<RoleInfo>, Error>>,
    S: FnMut(Duration) -> F,
    F: Future<Output = ()>,
{
    let mut backoff = FIRST_BACKOFF;
    loop {
        match roles().await {
            Ok(declared) if declared.iter().any(|declared| declared.name == role) => {
                state.set(Ok(()));
                tracing::info!(role = %role, "lorehub: the default global role is declared");
                return;
            }
            Ok(_) => {
                tracing::error!(role = %role, retry_in = ?backoff, "lorehub: {ROLE_VAR} names a role kind lorehub does not declare");
                state.set(Err(format!("{ROLE_VAR} role {role:?} is not declared on kind {KIND}")));
            }
            Err(e) => {
                tracing::warn!(error = %e, retry_in = ?backoff, "lorehub: reading kind lorehub's roles failed");
                state.set(Err(format!("{ROLE_VAR} role {role:?} not checked yet: {e}")));
            }
        }
        sleep(backoff).await;
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
}
