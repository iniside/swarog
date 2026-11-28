//! Minimal factual probes consumed by `tools/conformance`: each answers "does the authz op
//! itself reject this field at this many bytes (or this many actions)?".
//!
//! Every probe runs the trait op on [`Service`] against a pool that cannot connect, with a
//! directory that knows every player. Only the field under test varies, and every other input
//! is valid, so within the cap the op reaches the pool and answers `Internal`; past it
//! `Invalid` can come only from that field's own check. Deleting the check sends the long
//! value to the pool too, and the case goes red.

use std::future::Future;
use std::sync::Arc;

use async_trait::async_trait;
use authzapi::{AuthzCatalog, AuthzWrite, Principal, PrincipalKind};
use opsapi::Error;
use sqlx::PgPool;

use crate::Service;

const PROBE_KIND: &str = "conformance";
const PROBE_OWNER: &str = "conformance";
const PROBE_RESOURCE: &str = "conformance";
const PROBE_ROLE: &str = "conformance";
/// A canonical uuid the stand-in directory answers as an existing player.
const PROBE_PLAYER: &str = "00000000-0000-4000-8000-000000000001";

fn long(len: usize) -> String {
    "a".repeat(len)
}

fn player() -> Principal {
    Principal { kind: PrincipalKind::User, id: PROBE_PLAYER.to_string() }
}

fn probe_actions() -> Vec<String> {
    vec!["read".to_string()]
}

#[doc(hidden)]
pub fn conformance_declare_kind_kind_rejected(len: usize) -> bool {
    rejected(|s| async move { s.declare_kind(long(len), PROBE_OWNER.into(), probe_actions()).await })
}

#[doc(hidden)]
pub fn conformance_declare_kind_owner_rejected(len: usize) -> bool {
    rejected(|s| async move { s.declare_kind(PROBE_KIND.into(), long(len), probe_actions()).await })
}

#[doc(hidden)]
pub fn conformance_declare_kind_action_rejected(len: usize) -> bool {
    rejected(|s| async move { s.declare_kind(PROBE_KIND.into(), PROBE_OWNER.into(), vec![long(len)]).await })
}

/// `count` distinct valid actions.
#[doc(hidden)]
pub fn conformance_declare_kind_action_count_rejected(count: usize) -> bool {
    let actions: Vec<String> = (0..count).map(|i| format!("a{i}")).collect();
    rejected(|s| async move { s.declare_kind(PROBE_KIND.into(), PROBE_OWNER.into(), actions).await })
}

#[doc(hidden)]
pub fn conformance_grant_kind_rejected(len: usize) -> bool {
    rejected(|s| async move { s.grant(long(len), PROBE_RESOURCE.into(), player(), PROBE_ROLE.into()).await })
}

#[doc(hidden)]
pub fn conformance_grant_resource_rejected(len: usize) -> bool {
    rejected(|s| async move { s.grant(PROBE_KIND.into(), long(len), player(), PROBE_ROLE.into()).await })
}

#[doc(hidden)]
pub fn conformance_grant_role_rejected(len: usize) -> bool {
    rejected(|s| async move { s.grant(PROBE_KIND.into(), PROBE_RESOURCE.into(), player(), long(len)).await })
}

#[doc(hidden)]
pub fn conformance_grant_creator_kind_rejected(len: usize) -> bool {
    rejected(|s| async move { s.grant_creator(long(len), PROBE_RESOURCE.into(), player()).await })
}

#[doc(hidden)]
pub fn conformance_grant_creator_resource_rejected(len: usize) -> bool {
    rejected(|s| async move { s.grant_creator(PROBE_KIND.into(), long(len), player()).await })
}

#[doc(hidden)]
pub fn conformance_revoke_kind_rejected(len: usize) -> bool {
    rejected(|s| async move { s.revoke(long(len), PROBE_RESOURCE.into(), player()).await })
}

#[doc(hidden)]
pub fn conformance_revoke_resource_rejected(len: usize) -> bool {
    rejected(|s| async move { s.revoke(PROBE_KIND.into(), long(len), player()).await })
}

#[doc(hidden)]
pub fn conformance_drop_resource_kind_rejected(len: usize) -> bool {
    rejected(|s| async move { s.drop_resource(long(len), PROBE_RESOURCE.into()).await })
}

#[doc(hidden)]
pub fn conformance_drop_resource_resource_rejected(len: usize) -> bool {
    rejected(|s| async move { s.drop_resource(PROBE_KIND.into(), long(len)).await })
}

/// The accounts `Directory` stand-in: every id names a player, so the directory check never
/// decides a probe.
struct EveryPlayer;

#[async_trait]
impl accountsapi::Directory for EveryPlayer {
    async fn players_by_id(&self, ids: Vec<String>) -> Result<Vec<accountsapi::PlayerSummary>, Error> {
        Ok(ids
            .into_iter()
            .map(|player_id| accountsapi::PlayerSummary { player_id, ..Default::default() })
            .collect())
    }

    async fn find_by_handle(&self, _handle: String) -> Result<Option<accountsapi::PlayerSummary>, Error> {
        Ok(None)
    }
}

/// Runs `op` on a fresh service; true iff it answers `Invalid`.
fn rejected<F, Fut>(op: F) -> bool
where
    F: FnOnce(Arc<Service>) -> Fut,
    Fut: Future<Output = Result<(), Error>>,
{
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let svc = {
        let _guard = rt.enter();
        let svc = Service::new(dead_pool());
        svc.directory
            .set(Arc::new(EveryPlayer) as Arc<dyn accountsapi::Directory>)
            .unwrap_or_else(|_| panic!("a fresh service has no directory"));
        Arc::new(svc)
    };
    matches!(rt.block_on(op(svc)), Err(e) if e.status == opsapi::Status::Invalid)
}

/// A pool pointed at a port nothing listens on, with the acquire wait bounded so a probe
/// that reaches the store fails fast instead of sitting out sqlx's 30-second default.
fn dead_pool() -> PgPool {
    sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(250))
        .connect_lazy(DEAD_DSN)
        .expect("lazy pool from a well-formed DSN")
}

const DEAD_DSN: &str = "postgres://gamebackend:gamebackend@127.0.0.1:1/gamebackend?sslmode=disable";
