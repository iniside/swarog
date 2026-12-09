//! Minimal factual probes consumed by `tools/conformance`: each answers "does the lore op itself
//! reject this input at this many bytes (or this many candidates)?".
//!
//! Every id probe runs the `loreapi::Revisions` op on a `LoreRevisions` that has no loreserver
//! configured. Only the field under test varies and every other input is valid, so within the
//! cap the op passes its checks and answers Unavailable from the missing loreserver; past it
//! `Invalid` can come only from that field's own check. Deleting the check sends the long value
//! on to the loreserver call too, and the case goes red.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;

use async_trait::async_trait;
use accountsapi::{ClientDirectory, ClientSummary, Directory, PlayerSummary};
use authzapi::{Actions, AuthzQuery, AuthzWrite, HoldersPage, Principal, ResourceAccess, Resources, RoleInfo};
use controlplane::{InvokeCall, Provider as _};
use loreapi::Revisions;
use opsapi::Error;

use crate::admin::{AccessDeps, LoreAdmin, REPOS_CREATE};
use crate::revisions::LoreRevisions;

/// A repository or branch id: 16 bytes in lowercase hex.
#[doc(hidden)]
pub const ID_HEX_BYTES: usize = 32;
/// A revision signature: 32 bytes in lowercase hex.
#[doc(hidden)]
pub const REVISION_HEX_BYTES: usize = 64;
/// The most candidates one `merged_heads` call takes.
#[doc(hidden)]
pub const MAX_CANDIDATES: usize = loreapi::MAX_CANDIDATES;

/// The cap every `cp.invoke` input value meets before `LoreAdmin::invoke` reads anything.
#[doc(hidden)]
pub const CP_INVOKE_INPUT_VALUE_BYTES: usize = controlplane::MAX_INPUT_VALUE_BYTES;

/// `len` hex digits.
fn hex(len: usize) -> String {
    "a".repeat(len)
}

fn id() -> String {
    hex(ID_HEX_BYTES)
}

fn revision() -> String {
    hex(REVISION_HEX_BYTES)
}

#[doc(hidden)]
pub fn conformance_branch_head_repository_rejected(len: usize) -> bool {
    rejected(|r| async move { r.branch_head(hex(len), id()).await })
}

#[doc(hidden)]
pub fn conformance_branch_head_branch_rejected(len: usize) -> bool {
    rejected(|r| async move { r.branch_head(id(), hex(len)).await })
}

#[doc(hidden)]
pub fn conformance_merged_heads_repository_rejected(len: usize) -> bool {
    rejected(|r| async move { r.merged_heads(hex(len), revision(), revision(), vec![revision()]).await })
}

#[doc(hidden)]
pub fn conformance_merged_heads_head_rejected(len: usize) -> bool {
    rejected(|r| async move { r.merged_heads(id(), hex(len), revision(), vec![revision()]).await })
}

#[doc(hidden)]
pub fn conformance_merged_heads_stop_at_rejected(len: usize) -> bool {
    rejected(|r| async move { r.merged_heads(id(), revision(), hex(len), vec![revision()]).await })
}

/// One candidate of `len` digits.
#[doc(hidden)]
pub fn conformance_merged_heads_candidate_rejected(len: usize) -> bool {
    rejected(|r| async move { r.merged_heads(id(), revision(), revision(), vec![hex(len)]).await })
}

/// `count` valid candidates.
#[doc(hidden)]
pub fn conformance_merged_heads_candidate_count_rejected(count: usize) -> bool {
    rejected(|r| async move { r.merged_heads(id(), revision(), revision(), vec![revision(); count]).await })
}

/// An authz the invoke probe never reaches.
struct NoAuthz;

/// The Access tab's writes and name lookups, none of which the conformance run makes.
#[async_trait]
impl AuthzWrite for NoAuthz {
    async fn grant(&self, _: String, _: String, _: Principal, _: String) -> Result<(), Error> {
        Err(Error::unavailable("no authz in the conformance run"))
    }

    async fn revoke(&self, _: String, _: String, _: Principal) -> Result<(), Error> {
        Err(Error::unavailable("no authz in the conformance run"))
    }

    async fn grant_checked(&self, _: String, _: String, _: Principal, _: Option<String>, _: String) -> Result<(), Error> {
        Err(Error::unavailable("no authz in the conformance run"))
    }

    async fn revoke_checked(&self, _: String, _: String, _: Principal, _: String) -> Result<(), Error> {
        Err(Error::unavailable("no authz in the conformance run"))
    }

    async fn grant_global_checked(&self, _: String, _: Principal, _: Option<String>, _: String) -> Result<(), Error> {
        Err(Error::unavailable("no authz in the conformance run"))
    }

    async fn revoke_global_checked(&self, _: String, _: Principal, _: String) -> Result<(), Error> {
        Err(Error::unavailable("no authz in the conformance run"))
    }

    async fn grant_creator(&self, _: String, _: String, _: Principal) -> Result<(), Error> {
        Err(Error::unavailable("no authz in the conformance run"))
    }

    async fn drop_resource(&self, _: String, _: String) -> Result<(), Error> {
        Err(Error::unavailable("no authz in the conformance run"))
    }
}

#[async_trait]
impl Directory for NoAuthz {
    async fn players_by_id(&self, _: Vec<String>) -> Result<Vec<PlayerSummary>, Error> {
        Err(Error::unavailable("no accounts in the conformance run"))
    }

    async fn find_by_handle(&self, _: String) -> Result<Option<PlayerSummary>, Error> {
        Err(Error::unavailable("no accounts in the conformance run"))
    }
}

#[async_trait]
impl ClientDirectory for NoAuthz {
    async fn find_client(&self, _: String) -> Result<Option<ClientSummary>, Error> {
        Err(Error::unavailable("no accounts in the conformance run"))
    }
}

#[async_trait]
impl AuthzQuery for NoAuthz {
    async fn actions(&self, _: Principal, _: String, _: Option<String>) -> Result<Actions, Error> {
        Err(Error::unavailable("conformance: no authz"))
    }

    async fn resources_for(&self, _: Principal, _: String, _: String, _: Option<String>, _: u32) -> Result<Resources, Error> {
        Err(Error::unavailable("conformance: no authz"))
    }

    async fn holders(&self, _: String, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        Err(Error::unavailable("conformance: no authz"))
    }

    async fn roles(&self, _: String) -> Result<Vec<RoleInfo>, Error> {
        Err(Error::unavailable("conformance: no authz"))
    }

    async fn holders_of_kind(&self, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        Err(Error::unavailable("conformance: no authz"))
    }

    async fn global_role(&self, _: Principal, _: String) -> Result<Option<String>, Error> {
        Err(Error::unavailable("conformance: no authz"))
    }

    async fn grants_of(
        &self,
        _: Principal,
        _: String,
        _: Option<String>,
        _: u32,
    ) -> Result<authzapi::GrantsPage, Error> {
        Err(Error::unavailable("conformance: no authz"))
    }

    async fn resource_access(&self, _: Principal, _: String) -> Result<ResourceAccess, Error> {
        Err(Error::unavailable("conformance: no authz"))
    }

    async fn audience_access(&self, _: Principal, _: String) -> Result<ResourceAccess, Error> {
        Err(Error::unavailable("conformance: no authz"))
    }
}

/// [`CP_INVOKE_INPUT_VALUE_BYTES`], executed through `LoreAdmin::invoke` on a provider with no
/// loreserver: an at-cap value reaches the loreserver check and answers `Unavailable`; one byte
/// over, the cap's `Invalid` is the only refusal it can meet.
#[doc(hidden)]
pub fn conformance_cp_invoke_input_rejected(len: usize) -> bool {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let admin = {
        let _guard = rt.enter();
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(250))
            .connect_lazy("postgres://gamebackend:gamebackend@127.0.0.1:1/gamebackend?sslmode=disable")
            .expect("lazy pool from a well-formed DSN");
        let access = AccessDeps {
            query: Arc::new(NoAuthz),
            write: Arc::new(NoAuthz),
            players: Arc::new(NoAuthz),
            clients: Arc::new(NoAuthz),
        };
        LoreAdmin::new(pool, access, None, None, None)
    };
    let call = InvokeCall {
        module: "lore".to_string(),
        action: REPOS_CREATE.to_string(),
        entity: None,
        input: BTreeMap::from([("value".to_string(), "a".repeat(len))]),
        expected_revision: None,
        reason: None,
        operator: "conformance".to_string(),
        item: None,
        items: Vec::new(),
        request_id: None,
    };
    matches!(rt.block_on(admin.invoke(call)), Err(e) if e.status == opsapi::Status::Invalid)
}

/// Runs `op` on a service with no loreserver; true iff it answers `Invalid`.
fn rejected<T, F, Fut>(op: F) -> bool
where
    F: FnOnce(LoreRevisions) -> Fut,
    Fut: Future<Output = Result<T, Error>>,
{
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    matches!(rt.block_on(op(LoreRevisions::default())), Err(e) if e.status == opsapi::Status::Invalid)
}

#[cfg(test)]
#[path = "conformance_tests.rs"]
mod tests;
