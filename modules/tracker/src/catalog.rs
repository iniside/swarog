//! The `tracker` resource kind, its project roles and the global `project-creator`, declared
//! with authz from `start`, the kind first, retried until authz accepts both.

use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use authzapi::{AuthzCatalog, RoleDecl};
use opsapi::Status;
use trackerapi::{ACTIONS, AUTHZ_KIND, CREATE_PROJECT, DEFAULT_ROLES, PROJECT_CREATOR_ROLE};

pub(crate) const OWNER: &str = "tracker";

/// The `/readyz` check that is red until the kind and its roles are declared.
pub(crate) const READY_CHECK: &str = "tracker-catalog";
pub(crate) const FIRST_BACKOFF: Duration = Duration::from_secs(1);
pub(crate) const MAX_BACKOFF: Duration = Duration::from_secs(30);

/// [`DEFAULT_ROLES`] and [`PROJECT_CREATOR_ROLE`].
pub(crate) fn role_decls() -> Vec<RoleDecl> {
    let role = |name: &str, actions: &[&str]| RoleDecl {
        name: name.to_string(),
        actions: actions.iter().map(|action| action.to_string()).collect(),
    };
    let mut roles: Vec<RoleDecl> = DEFAULT_ROLES
        .iter()
        .map(|(name, actions)| role(name, actions))
        .collect();
    roles.push(role(PROJECT_CREATOR_ROLE, &[CREATE_PROJECT]));
    roles
}

/// `Ok` once the declaration has landed; until then the reason it has not.
pub(crate) struct CatalogState(Mutex<Result<(), String>>);

impl CatalogState {
    pub(crate) fn new() -> CatalogState {
        CatalogState(Mutex::new(Err(
            "tracker resource kind and roles not declared yet".into()
        )))
    }

    pub(crate) fn get(&self) -> Result<(), String> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn set(&self, verdict: Result<(), String>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = verdict;
    }
}

pub(crate) fn readiness_check(state: Arc<CatalogState>) -> httpmw::ReadyCheck {
    httpmw::ReadyCheck::new(READY_CHECK, move || {
        let state = state.clone();
        async move { state.get() }
    })
}

/// Declares the kind and then its roles until authz accepts both, waiting `sleep(backoff)` after
/// each failure; the backoff doubles from [`FIRST_BACKOFF`] up to [`MAX_BACKOFF`]. Every failure
/// is retried: an outage ends on its own, a Conflict (another owner holds the kind) when an
/// operator clears it.
pub(crate) async fn declare_until_done<S, F>(catalog: &dyn AuthzCatalog, state: &CatalogState, mut sleep: S)
where
    S: FnMut(Duration) -> F,
    F: Future<Output = ()>,
{
    let actions: Vec<String> = ACTIONS.iter().map(|action| action.to_string()).collect();
    let roles = role_decls();
    let mut backoff = FIRST_BACKOFF;
    loop {
        let declared = match catalog
            .declare_kind(AUTHZ_KIND.into(), OWNER.into(), actions.clone())
            .await
        {
            Ok(()) => {
                catalog
                    .declare_roles(AUTHZ_KIND.into(), OWNER.into(), roles.clone())
                    .await
            }
            Err(e) => Err(e),
        };
        match declared {
            Ok(()) => {
                state.set(Ok(()));
                tracing::info!(
                    kind = AUTHZ_KIND,
                    "tracker: resource kind and roles declared with authz"
                );
                return;
            }
            Err(e) => {
                if e.status == Status::Conflict {
                    tracing::error!(kind = AUTHZ_KIND, error = %e, retry_in = ?backoff, "tracker: authz refuses the resource kind or roles");
                } else {
                    tracing::warn!(kind = AUTHZ_KIND, error = %e, retry_in = ?backoff, "tracker: declaring the resource kind and roles failed");
                }
                state.set(Err(format!("tracker resource kind and roles not declared: {e}")));
            }
        }
        sleep(backoff).await;
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
}
