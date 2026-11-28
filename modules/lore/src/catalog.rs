//! The `lore` resource kind: declared with authz from `start`, retried until authz accepts it.

use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use authzapi::AuthzCatalog;
use opsapi::Status;

pub(crate) const KIND: &str = "lore";
pub(crate) const OWNER: &str = "lore";
pub(crate) const ACTIONS: [&str; 9] = [
    "read",
    "write",
    "owner",
    "admin",
    "migrate",
    "push-protected",
    "obliterate",
    "presign",
    "create-repo",
];

/// The `/readyz` check that is red until the kind is declared.
pub(crate) const READY_CHECK: &str = "lore-catalog";
pub(crate) const FIRST_BACKOFF: Duration = Duration::from_secs(1);
pub(crate) const MAX_BACKOFF: Duration = Duration::from_secs(30);

/// `Ok` once the kind is declared; until then the reason it is not.
pub(crate) struct CatalogState(Mutex<Result<(), String>>);

impl CatalogState {
    pub(crate) fn new() -> CatalogState {
        CatalogState(Mutex::new(Err(format!("kind {KIND} not declared yet"))))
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

/// Declares the kind until authz accepts it, waiting `sleep(backoff)` after each failure;
/// the backoff doubles from [`FIRST_BACKOFF`] up to [`MAX_BACKOFF`]. Every failure is retried:
/// an outage ends on its own, a Conflict (another owner holds the kind) when an operator
/// clears it.
pub(crate) async fn declare_until_done<S, F>(catalog: &dyn AuthzCatalog, state: &CatalogState, mut sleep: S)
where
    S: FnMut(Duration) -> F,
    F: Future<Output = ()>,
{
    let mut backoff = FIRST_BACKOFF;
    loop {
        let actions = ACTIONS.iter().map(|action| action.to_string()).collect();
        match catalog.declare_kind(KIND.into(), OWNER.into(), actions).await {
            Ok(()) => {
                state.set(Ok(()));
                tracing::info!(kind = KIND, "lore: resource kind declared with authz");
                return;
            }
            Err(e) => {
                if e.status == Status::Conflict {
                    tracing::error!(kind = KIND, error = %e, retry_in = ?backoff, "lore: authz refuses the resource kind");
                } else {
                    tracing::warn!(kind = KIND, error = %e, retry_in = ?backoff, "lore: declaring the resource kind failed");
                }
                state.set(Err(format!("kind {KIND} not declared: {e}")));
            }
        }
        sleep(backoff).await;
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
}
