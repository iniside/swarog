//! Minimal factual probes consumed by `tools/conformance`: each answers "does the authz op
//! itself reject this field at this many bytes (or this many actions or roles)?".
//!
//! Every probe runs the trait op on [`Service`] against a pool that cannot connect, with
//! directories that know every user and every client. Only the field under test varies, and every other input
//! is valid, so within the cap the op passes its checks and answers `Internal` off the pool;
//! past it `Invalid` can come only from that field's own check. Deleting the check sends the
//! long value to the pool too, and the case goes red. The cursor probes are the exception, see
//! `cursor_rejected`.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;

use async_trait::async_trait;
use authzapi::{
    AuthzCatalog, AuthzQuery, AuthzWrite, Principal, PrincipalKind, ResourceAccess, ResourceServer, RoleDecl,
    MAX_NAME_BYTES, RESOURCE_ID_PLACEHOLDER,
};
use controlplane::{EntityRef, InvokeCall, Provider};
use opsapi::Error;
use sqlx::PgPool;

use crate::admin::{AuthzAdmin, KIND, ROLE_DELETE};
use crate::service::MALFORMED_CURSOR;
use crate::Service;

/// The cap every `cp.invoke` input value meets before `AuthzAdmin::invoke` reads anything.
pub const CP_INVOKE_INPUT_VALUE_BYTES: usize = controlplane::MAX_INPUT_VALUE_BYTES;

const PROBE_KIND: &str = "conformance";
const PROBE_OWNER: &str = "conformance";
const PROBE_RESOURCE: &str = "conformance";
const PROBE_ROLE: &str = "conformance";
const PROBE_ACTION: &str = "read";
/// A canonical uuid the stand-in directory answers as an existing user.
const PROBE_USER: &str = "00000000-0000-4000-8000-000000000001";

fn long(len: usize) -> String {
    "a".repeat(len)
}

fn user() -> Principal {
    Principal {
        kind: PrincipalKind::User,
        id: PROBE_USER.to_string(),
    }
}

/// A principal whose id is `len` bytes: a `Client`, whose id a write and a query take as
/// given and the stand-in client directory knows, so only the byte cap can refuse it (a `User`
/// id of any length but a uuid's is malformed).
fn client_of(len: usize) -> Principal {
    Principal {
        kind: PrincipalKind::Client,
        id: long(len),
    }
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
    rejected(|s| async move {
        s.declare_kind(PROBE_KIND.into(), PROBE_OWNER.into(), vec![long(len)])
            .await
    })
}

/// `count` distinct valid actions.
#[doc(hidden)]
pub fn conformance_declare_kind_action_count_rejected(count: usize) -> bool {
    let actions: Vec<String> = (0..count).map(|i| format!("a{i}")).collect();
    rejected(|s| async move { s.declare_kind(PROBE_KIND.into(), PROBE_OWNER.into(), actions).await })
}

fn probe_role(name: String, actions: Vec<String>) -> Vec<RoleDecl> {
    vec![RoleDecl { name, actions }]
}

#[doc(hidden)]
pub fn conformance_declare_roles_kind_rejected(len: usize) -> bool {
    let roles = probe_role(PROBE_ROLE.into(), probe_actions());
    rejected(|s| async move { s.declare_roles(long(len), PROBE_OWNER.into(), roles).await })
}

#[doc(hidden)]
pub fn conformance_declare_roles_owner_rejected(len: usize) -> bool {
    let roles = probe_role(PROBE_ROLE.into(), probe_actions());
    rejected(|s| async move { s.declare_roles(PROBE_KIND.into(), long(len), roles).await })
}

#[doc(hidden)]
pub fn conformance_declare_roles_name_rejected(len: usize) -> bool {
    let roles = probe_role(long(len), probe_actions());
    rejected(|s| async move { s.declare_roles(PROBE_KIND.into(), PROBE_OWNER.into(), roles).await })
}

#[doc(hidden)]
pub fn conformance_declare_roles_action_rejected(len: usize) -> bool {
    let roles = probe_role(PROBE_ROLE.into(), vec![long(len)]);
    rejected(|s| async move { s.declare_roles(PROBE_KIND.into(), PROBE_OWNER.into(), roles).await })
}

/// `count` distinct valid actions on one declared role.
#[doc(hidden)]
pub fn conformance_declare_roles_action_count_rejected(count: usize) -> bool {
    let roles = probe_role(PROBE_ROLE.into(), (0..count).map(|i| format!("a{i}")).collect());
    rejected(|s| async move { s.declare_roles(PROBE_KIND.into(), PROBE_OWNER.into(), roles).await })
}

#[doc(hidden)]
pub fn conformance_declare_roles_count_rejected(count: usize) -> bool {
    let roles: Vec<RoleDecl> = (0..count)
        .map(|i| RoleDecl {
            name: format!("r{i}"),
            actions: probe_actions(),
        })
        .collect();
    rejected(|s| async move { s.declare_roles(PROBE_KIND.into(), PROBE_OWNER.into(), roles).await })
}

#[doc(hidden)]
pub fn conformance_grant_kind_rejected(len: usize) -> bool {
    rejected(|s| async move {
        s.grant(long(len), PROBE_RESOURCE.into(), user(), PROBE_ROLE.into())
            .await
    })
}

#[doc(hidden)]
pub fn conformance_grant_resource_rejected(len: usize) -> bool {
    rejected(|s| async move { s.grant(PROBE_KIND.into(), long(len), user(), PROBE_ROLE.into()).await })
}

#[doc(hidden)]
pub fn conformance_grant_role_rejected(len: usize) -> bool {
    rejected(|s| async move {
        s.grant(PROBE_KIND.into(), PROBE_RESOURCE.into(), user(), long(len))
            .await
    })
}

#[doc(hidden)]
pub fn conformance_grant_creator_kind_rejected(len: usize) -> bool {
    rejected(|s| async move { s.grant_creator(long(len), PROBE_RESOURCE.into(), user()).await })
}

#[doc(hidden)]
pub fn conformance_grant_creator_resource_rejected(len: usize) -> bool {
    rejected(|s| async move { s.grant_creator(PROBE_KIND.into(), long(len), user()).await })
}

#[doc(hidden)]
pub fn conformance_revoke_kind_rejected(len: usize) -> bool {
    rejected(|s| async move { s.revoke(long(len), PROBE_RESOURCE.into(), user()).await })
}

#[doc(hidden)]
pub fn conformance_revoke_resource_rejected(len: usize) -> bool {
    rejected(|s| async move { s.revoke(PROBE_KIND.into(), long(len), user()).await })
}

#[doc(hidden)]
pub fn conformance_grant_principal_id_rejected(len: usize) -> bool {
    rejected(|s| async move {
        s.grant(
            PROBE_KIND.into(),
            PROBE_RESOURCE.into(),
            client_of(len),
            PROBE_ROLE.into(),
        )
        .await
    })
}

#[doc(hidden)]
pub fn conformance_grant_creator_principal_id_rejected(len: usize) -> bool {
    rejected(|s| async move {
        s.grant_creator(PROBE_KIND.into(), PROBE_RESOURCE.into(), client_of(len))
            .await
    })
}

#[doc(hidden)]
pub fn conformance_revoke_principal_id_rejected(len: usize) -> bool {
    rejected(|s| async move { s.revoke(PROBE_KIND.into(), PROBE_RESOURCE.into(), client_of(len)).await })
}

#[doc(hidden)]
pub fn conformance_grant_checked_kind_rejected(len: usize) -> bool {
    rejected(|s| async move {
        s.grant_checked(
            long(len),
            PROBE_RESOURCE.into(),
            user(),
            Some(PROBE_ROLE.into()),
            PROBE_ROLE.into(),
            None,
        )
        .await
    })
}

#[doc(hidden)]
pub fn conformance_grant_checked_resource_rejected(len: usize) -> bool {
    rejected(|s| async move {
        s.grant_checked(
            PROBE_KIND.into(),
            long(len),
            user(),
            Some(PROBE_ROLE.into()),
            PROBE_ROLE.into(),
            None,
        )
        .await
    })
}

#[doc(hidden)]
pub fn conformance_grant_checked_principal_id_rejected(len: usize) -> bool {
    rejected(|s| async move {
        s.grant_checked(
            PROBE_KIND.into(),
            PROBE_RESOURCE.into(),
            client_of(len),
            None,
            PROBE_ROLE.into(),
            None,
        )
        .await
    })
}

#[doc(hidden)]
pub fn conformance_grant_checked_expected_rejected(len: usize) -> bool {
    rejected(|s| async move {
        s.grant_checked(
            PROBE_KIND.into(),
            PROBE_RESOURCE.into(),
            user(),
            Some(long(len)),
            PROBE_ROLE.into(),
            None,
        )
        .await
    })
}

#[doc(hidden)]
pub fn conformance_grant_checked_role_rejected(len: usize) -> bool {
    rejected(|s| async move {
        s.grant_checked(
            PROBE_KIND.into(),
            PROBE_RESOURCE.into(),
            user(),
            Some(PROBE_ROLE.into()),
            long(len),
            None,
        )
        .await
    })
}

#[doc(hidden)]
pub fn conformance_grant_checked_keep_rejected(len: usize) -> bool {
    rejected(|s| async move {
        s.grant_checked(
            PROBE_KIND.into(),
            PROBE_RESOURCE.into(),
            user(),
            None,
            PROBE_ROLE.into(),
            Some(long(len)),
        )
        .await
    })
}

#[doc(hidden)]
pub fn conformance_revoke_checked_kind_rejected(len: usize) -> bool {
    rejected(|s| async move {
        s.revoke_checked(long(len), PROBE_RESOURCE.into(), user(), PROBE_ROLE.into(), None)
            .await
    })
}

#[doc(hidden)]
pub fn conformance_revoke_checked_resource_rejected(len: usize) -> bool {
    rejected(|s| async move {
        s.revoke_checked(PROBE_KIND.into(), long(len), user(), PROBE_ROLE.into(), None)
            .await
    })
}

#[doc(hidden)]
pub fn conformance_revoke_checked_principal_id_rejected(len: usize) -> bool {
    rejected(|s| async move {
        s.revoke_checked(
            PROBE_KIND.into(),
            PROBE_RESOURCE.into(),
            client_of(len),
            PROBE_ROLE.into(),
            None,
        )
        .await
    })
}

#[doc(hidden)]
pub fn conformance_revoke_checked_shown_rejected(len: usize) -> bool {
    rejected(|s| async move {
        s.revoke_checked(PROBE_KIND.into(), PROBE_RESOURCE.into(), user(), long(len), None)
            .await
    })
}

#[doc(hidden)]
pub fn conformance_revoke_checked_keep_rejected(len: usize) -> bool {
    rejected(|s| async move {
        s.revoke_checked(
            PROBE_KIND.into(),
            PROBE_RESOURCE.into(),
            user(),
            PROBE_ROLE.into(),
            Some(long(len)),
        )
        .await
    })
}

#[doc(hidden)]
pub fn conformance_grant_global_checked_kind_rejected(len: usize) -> bool {
    rejected(|s| async move {
        s.grant_global_checked(long(len), user(), Some(PROBE_ROLE.into()), PROBE_ROLE.into())
            .await
    })
}

#[doc(hidden)]
pub fn conformance_grant_global_checked_principal_id_rejected(len: usize) -> bool {
    rejected(|s| async move {
        s.grant_global_checked(PROBE_KIND.into(), client_of(len), None, PROBE_ROLE.into())
            .await
    })
}

#[doc(hidden)]
pub fn conformance_grant_global_checked_expected_rejected(len: usize) -> bool {
    rejected(|s| async move {
        s.grant_global_checked(PROBE_KIND.into(), user(), Some(long(len)), PROBE_ROLE.into())
            .await
    })
}

#[doc(hidden)]
pub fn conformance_grant_global_checked_role_rejected(len: usize) -> bool {
    rejected(|s| async move {
        s.grant_global_checked(PROBE_KIND.into(), user(), Some(PROBE_ROLE.into()), long(len))
            .await
    })
}

#[doc(hidden)]
pub fn conformance_revoke_global_checked_kind_rejected(len: usize) -> bool {
    rejected(|s| async move { s.revoke_global_checked(long(len), user(), PROBE_ROLE.into()).await })
}

#[doc(hidden)]
pub fn conformance_revoke_global_checked_principal_id_rejected(len: usize) -> bool {
    rejected(|s| async move {
        s.revoke_global_checked(PROBE_KIND.into(), client_of(len), PROBE_ROLE.into())
            .await
    })
}

#[doc(hidden)]
pub fn conformance_revoke_global_checked_shown_rejected(len: usize) -> bool {
    rejected(|s| async move { s.revoke_global_checked(PROBE_KIND.into(), user(), long(len)).await })
}

#[doc(hidden)]
pub fn conformance_drop_resource_kind_rejected(len: usize) -> bool {
    rejected(|s| async move { s.drop_resource(long(len), PROBE_RESOURCE.into()).await })
}

#[doc(hidden)]
pub fn conformance_drop_resource_resource_rejected(len: usize) -> bool {
    rejected(|s| async move { s.drop_resource(PROBE_KIND.into(), long(len)).await })
}

#[doc(hidden)]
pub fn conformance_actions_kind_rejected(len: usize) -> bool {
    rejected(|s| async move { s.actions(user(), long(len), Some(PROBE_RESOURCE.into())).await })
}

#[doc(hidden)]
pub fn conformance_actions_resource_rejected(len: usize) -> bool {
    rejected(|s| async move { s.actions(user(), PROBE_KIND.into(), Some(long(len))).await })
}

#[doc(hidden)]
pub fn conformance_actions_principal_id_rejected(len: usize) -> bool {
    rejected(|s| async move { s.actions(client_of(len), PROBE_KIND.into(), None).await })
}

#[doc(hidden)]
pub fn conformance_resources_for_kind_rejected(len: usize) -> bool {
    rejected(|s| async move { s.resources_for(user(), long(len), PROBE_ACTION.into(), None, 1).await })
}

#[doc(hidden)]
pub fn conformance_resources_for_action_rejected(len: usize) -> bool {
    rejected(|s| async move { s.resources_for(user(), PROBE_KIND.into(), long(len), None, 1).await })
}

#[doc(hidden)]
pub fn conformance_resources_for_principal_id_rejected(len: usize) -> bool {
    rejected(|s| async move {
        s.resources_for(client_of(len), PROBE_KIND.into(), PROBE_ACTION.into(), None, 1)
            .await
    })
}

#[doc(hidden)]
pub fn conformance_resources_for_cursor_rejected(len: usize) -> bool {
    cursor_rejected(|s| async move {
        s.resources_for(user(), PROBE_KIND.into(), PROBE_ACTION.into(), Some(long(len)), 1)
            .await
    })
}

#[doc(hidden)]
pub fn conformance_grants_of_kind_rejected(len: usize) -> bool {
    rejected(|s| async move { s.grants_of(user(), long(len), None, 1).await })
}

#[doc(hidden)]
pub fn conformance_grants_of_principal_id_rejected(len: usize) -> bool {
    rejected(|s| async move { s.grants_of(client_of(len), PROBE_KIND.into(), None, 1).await })
}

#[doc(hidden)]
pub fn conformance_grants_of_cursor_rejected(len: usize) -> bool {
    cursor_rejected(|s| async move { s.grants_of(user(), PROBE_KIND.into(), Some(long(len)), 1).await })
}

#[doc(hidden)]
pub fn conformance_global_role_kind_rejected(len: usize) -> bool {
    rejected(|s| async move { s.global_role(user(), long(len)).await })
}

#[doc(hidden)]
pub fn conformance_global_role_principal_id_rejected(len: usize) -> bool {
    rejected(|s| async move { s.global_role(client_of(len), PROBE_KIND.into()).await })
}

#[doc(hidden)]
pub fn conformance_holders_kind_rejected(len: usize) -> bool {
    rejected(|s| async move { s.holders(long(len), PROBE_RESOURCE.into(), None, 1).await })
}

#[doc(hidden)]
pub fn conformance_holders_resource_rejected(len: usize) -> bool {
    rejected(|s| async move { s.holders(PROBE_KIND.into(), long(len), None, 1).await })
}

#[doc(hidden)]
pub fn conformance_holders_cursor_rejected(len: usize) -> bool {
    cursor_rejected(|s| async move {
        s.holders(PROBE_KIND.into(), PROBE_RESOURCE.into(), Some(long(len)), 1)
            .await
    })
}

#[doc(hidden)]
pub fn conformance_holders_of_kind_kind_rejected(len: usize) -> bool {
    rejected(|s| async move { s.holders_of_kind(long(len), None, 1).await })
}

#[doc(hidden)]
pub fn conformance_holders_of_kind_cursor_rejected(len: usize) -> bool {
    cursor_rejected(|s| async move { s.holders_of_kind(PROBE_KIND.into(), Some(long(len)), 1).await })
}

#[doc(hidden)]
pub fn conformance_roles_kind_rejected(len: usize) -> bool {
    rejected(|s| async move { s.roles(long(len)).await })
}

/// A declaration [`ResourceServer::validate`] accepts, which each resource server probe changes
/// one field of.
fn probe_server() -> ResourceServer {
    ResourceServer {
        audience: "https://probe.example".into(),
        resource_template: "https://probe.example/r/{id}".into(),
        resource_id_template: "r-{id}".into(),
        resource_wildcard: "r-*".into(),
        required_action: PROBE_ACTION.into(),
        actions: probe_actions(),
        root_domains: Vec::new(),
    }
}

/// Exactly `len` bytes: `head`, `a`s, then `tail`.
fn padded(head: &str, len: usize, tail: &str) -> String {
    let pad = len
        .checked_sub(head.len() + tail.len())
        .expect("a probed length is at least its fixed text");
    format!("{head}{}{tail}", "a".repeat(pad))
}

/// Declares `probe_server` with `set` applied to it.
fn server_rejected(set: impl FnOnce(&mut ResourceServer)) -> bool {
    let mut server = probe_server();
    set(&mut server);
    rejected(|s| async move {
        s.declare_resource_server(PROBE_KIND.into(), PROBE_OWNER.into(), server)
            .await
    })
}

#[doc(hidden)]
pub fn conformance_declare_resource_server_kind_rejected(len: usize) -> bool {
    rejected(|s| async move {
        s.declare_resource_server(long(len), PROBE_OWNER.into(), probe_server())
            .await
    })
}

#[doc(hidden)]
pub fn conformance_declare_resource_server_owner_rejected(len: usize) -> bool {
    rejected(|s| async move {
        s.declare_resource_server(PROBE_KIND.into(), long(len), probe_server())
            .await
    })
}

#[doc(hidden)]
pub fn conformance_declare_resource_server_audience_rejected(len: usize) -> bool {
    server_rejected(|server| server.audience = padded("https://h/", len, ""))
}

#[doc(hidden)]
pub fn conformance_declare_resource_server_resource_template_rejected(len: usize) -> bool {
    server_rejected(|server| server.resource_template = padded("https://h/", len, RESOURCE_ID_PLACEHOLDER))
}

#[doc(hidden)]
pub fn conformance_declare_resource_server_resource_id_template_rejected(len: usize) -> bool {
    server_rejected(|server| server.resource_id_template = padded("", len, RESOURCE_ID_PLACEHOLDER))
}

#[doc(hidden)]
pub fn conformance_declare_resource_server_resource_wildcard_rejected(len: usize) -> bool {
    server_rejected(|server| server.resource_wildcard = long(len))
}

/// One root domain of `len` bytes: `a` labels of at most 32 bytes, so only the byte cap of
/// [`authzapi::root_domain_refusal`] refuses it, and alone it is within the list's byte cap.
#[doc(hidden)]
pub fn conformance_declare_resource_server_root_domain_rejected(len: usize) -> bool {
    let domain = (0..len)
        .map(|i| if i % 32 == 31 && i + 1 < len { '.' } else { 'a' })
        .collect();
    server_rejected(|server| server.root_domains = vec![domain])
}

/// `required_action` has no bound of its own: it must be one of `actions`, which holds a
/// [`MAX_NAME_BYTES`] action, so over the cap only that membership rule refuses it.
#[doc(hidden)]
pub fn conformance_declare_resource_server_required_action_rejected(len: usize) -> bool {
    server_rejected(|server| {
        server.actions.push(long(MAX_NAME_BYTES));
        server.required_action = long(len);
    })
}

#[doc(hidden)]
pub fn conformance_declare_resource_server_action_rejected(len: usize) -> bool {
    server_rejected(|server| server.actions.push(long(len)))
}

/// `count` distinct valid actions.
#[doc(hidden)]
pub fn conformance_declare_resource_server_action_count_rejected(count: usize) -> bool {
    server_rejected(|server| {
        server.actions = (0..count).map(|i| format!("a{i}")).collect();
        server.required_action = "a0".into();
    })
}

#[doc(hidden)]
pub fn conformance_resource_access_principal_id_rejected(len: usize) -> bool {
    rejected(|s| async move {
        s.resource_access(client_of(len), "https://probe.example/r/0".into())
            .await
    })
}

/// True iff `resource_access` answers NotAResource for a `len`-byte resource: over the cap it
/// answers before any statement, within it the resource reaches the pool.
#[doc(hidden)]
pub fn conformance_resource_access_resource_not_a_resource(len: usize) -> bool {
    matches!(
        answer(|s| async move { s.resource_access(user(), long(len)).await }),
        Ok(ResourceAccess::NotAResource)
    )
}

#[doc(hidden)]
pub fn conformance_audience_access_principal_id_rejected(len: usize) -> bool {
    rejected(|s| async move { s.audience_access(client_of(len), "https://probe.example".into()).await })
}

#[doc(hidden)]
pub fn conformance_audience_access_audience_rejected(len: usize) -> bool {
    rejected(|s| async move { s.audience_access(user(), long(len)).await })
}

/// [`CP_INVOKE_INPUT_VALUE_BYTES`], executed through `AuthzAdmin::invoke`. The role delete reads
/// no input, so with a valid kind and role an at-cap value reaches the pool and answers
/// `Internal`; one byte over, the cap's `Invalid` is the only refusal it can meet.
pub fn conformance_cp_invoke_input_rejected(len: usize) -> bool {
    rejected(|svc| async move {
        let call = InvokeCall {
            module: "authz".to_string(),
            action: ROLE_DELETE.to_string(),
            entity: Some(EntityRef {
                kind: KIND.to_string(),
                id: PROBE_KIND.to_string(),
            }),
            input: BTreeMap::from([("value".to_string(), long(len))]),
            expected_revision: None,
            reason: None,
            operator: "conformance".to_string(),
            item: Some(PROBE_ROLE.to_string()),
            items: Vec::new(),
            request_id: None,
        };
        AuthzAdmin::new(svc).invoke(call).await
    })
}

/// The accounts `Directory` stand-in: every id names a user, so the directory check never
/// decides a probe.
struct EveryUser;

#[async_trait]
impl accountsapi::Directory for EveryUser {
    async fn users_by_id(&self, ids: Vec<String>) -> Result<Vec<accountsapi::UserSummary>, Error> {
        Ok(ids
            .into_iter()
            .map(|user_id| accountsapi::UserSummary {
                user_id,
                ..Default::default()
            })
            .collect())
    }

    async fn find_by_handle(&self, _handle: String) -> Result<Option<accountsapi::UserSummary>, Error> {
        Ok(None)
    }
}

/// The accounts `ClientDirectory` stand-in: every id names a client, so the directory check
/// never decides a probe.
struct EveryClient;

#[async_trait]
impl accountsapi::ClientDirectory for EveryClient {
    async fn find_client(&self, client_id: String) -> Result<Option<accountsapi::ClientSummary>, Error> {
        Ok(Some(accountsapi::ClientSummary {
            client_id,
            ..Default::default()
        }))
    }
}

/// Runs `op` on a fresh service; true iff it answers `Invalid`.
fn rejected<T, F, Fut>(op: F) -> bool
where
    F: FnOnce(Arc<Service>) -> Fut,
    Fut: Future<Output = Result<T, Error>>,
{
    matches!(answer(op), Err(e) if e.status == opsapi::Status::Invalid)
}

/// True iff `op` answers the cursor cap's own Invalid. A cursor of `a`s is no cursor this
/// module mints, so within the cap it is Invalid [`MALFORMED_CURSOR`] off the decode, never a
/// pool answer; past the cap only the cap check answers another Invalid first. Deleting the
/// cap sends the long cursor to the decode too, which answers `MALFORMED_CURSOR`, and the case
/// goes red.
fn cursor_rejected<T, F, Fut>(op: F) -> bool
where
    F: FnOnce(Arc<Service>) -> Fut,
    Fut: Future<Output = Result<T, Error>>,
{
    matches!(answer(op), Err(e) if e.status == opsapi::Status::Invalid && e.msg != MALFORMED_CURSOR)
}

/// Runs `op` on a fresh service against [`dead_pool`].
fn answer<T, F, Fut>(op: F) -> Result<T, Error>
where
    F: FnOnce(Arc<Service>) -> Fut,
    Fut: Future<Output = Result<T, Error>>,
{
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let svc = {
        let _guard = rt.enter();
        let svc = Service::new(dead_pool());
        svc.directory
            .set(Arc::new(EveryUser) as Arc<dyn accountsapi::Directory>)
            .unwrap_or_else(|_| panic!("a fresh service has no directory"));
        svc.client_directory
            .set(Arc::new(EveryClient) as Arc<dyn accountsapi::ClientDirectory>)
            .unwrap_or_else(|_| panic!("a fresh service has no client directory"));
        Arc::new(svc)
    };
    rt.block_on(op(svc))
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
