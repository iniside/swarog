//! Minimal factual probes consumed by `tools/conformance`.
//!
//! Policy and expected outcomes live in the tool. Each probe runs a `trackerapi::User` or `Items` op itself,
//! never a re-stated length check: every cap below is checked BEFORE the op's first pool, authz or
//! directory call, so an at-cap value gets past the guard and reaches the unreachable capabilities
//! (answering Unavailable, or NotFound for a project id that is no uuid or an item key that is none), and only an over-cap value
//! answers Invalid. The probes discriminate on that status and need no database.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use accountsapi::{AgentParent, Agents, Directory, UserSummary};
use async_trait::async_trait;
use authzapi::{
    Actions, AuthzQuery, AuthzWrite, GrantsPage, HoldersPage, Principal, ResourceAccess, Resources, RoleInfo,
};
use controlplane::{InvokeCall, Provider as _};
use opsapi::{Error, Identity, Status};
use pgpipe::{Config, Pipe};
use trackerapi::{Items as _, User as _};

use crate::admin::{action_id, TrackerAdmin, Verb, FIELD_DESCRIPTION, FIELD_NAME, FIELD_POSITION};
use crate::decisions::{DocumentDecision, RecordDecision};
use crate::documents::SyncDocument;
use crate::item_writes::{SetFields, SetState};
use crate::items::CreateItem;
use crate::links::LinkWrite;
use crate::service::Projects;
use crate::vocabulary_store::Kind;

/// A well-formed user id for the directory to look up.
const A_USER: &str = "00000000-0000-4000-8000-0000000000ff";

const DEAD_DSN: &str = "postgres://gamebackend:gamebackend@127.0.0.1:1/gamebackend?sslmode=disable";

/// A project id that is no uuid: an op past its guards answers NotFound without a statement.
const NO_PROJECT: &str = "not-a-project";

/// A Lore repository id (its authz resource) has exactly this many lowercase hex bytes; tracker
/// keeps its own copy, since it may not import lorehub.
#[doc(hidden)]
pub const ID_HEX_BYTES: usize = 32;

fn down() -> Error {
    Error::unavailable("conformance: capability unreachable")
}

/// Authz and the directory, every call unreachable.
struct Unreachable;

#[async_trait]
impl AuthzWrite for Unreachable {
    async fn grant(&self, _: String, _: String, _: Principal, _: String) -> Result<(), Error> {
        Err(down())
    }
    async fn revoke(&self, _: String, _: String, _: Principal) -> Result<(), Error> {
        Err(down())
    }
    async fn grant_checked(
        &self,
        _: String,
        _: String,
        _: Principal,
        _: Option<String>,
        _: String,
        _: Option<String>,
    ) -> Result<(), Error> {
        Err(down())
    }
    async fn revoke_checked(&self, _: String, _: String, _: Principal, _: String, _: Option<String>) -> Result<(), Error> {
        Err(down())
    }
    async fn grant_global_checked(&self, _: String, _: Principal, _: Option<String>, _: String) -> Result<(), Error> {
        Err(down())
    }
    async fn revoke_global_checked(&self, _: String, _: Principal, _: String) -> Result<(), Error> {
        Err(down())
    }
    async fn grant_creator(&self, _: String, _: String, _: Principal) -> Result<(), Error> {
        Err(down())
    }
    async fn drop_resource(&self, _: String, _: String) -> Result<(), Error> {
        Err(down())
    }
}

#[async_trait]
impl AuthzQuery for Unreachable {
    async fn actions(&self, _: Principal, _: String, _: Option<String>) -> Result<Actions, Error> {
        Err(down())
    }
    async fn resources_for(&self, _: Principal, _: String, _: String, _: Option<String>, _: u32) -> Result<Resources, Error> {
        Err(down())
    }
    async fn roles(&self, _: String) -> Result<Vec<RoleInfo>, Error> {
        Err(down())
    }
    async fn holders(&self, _: String, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        Err(down())
    }
    async fn holders_of_kind(&self, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        Err(down())
    }
    async fn global_role(&self, _: Principal, _: String) -> Result<Option<String>, Error> {
        Err(down())
    }
    async fn grants_of(&self, _: Principal, _: String, _: Option<String>, _: u32) -> Result<GrantsPage, Error> {
        Err(down())
    }
    async fn resource_access(&self, _: Principal, _: String) -> Result<ResourceAccess, Error> {
        Err(down())
    }
    async fn audience_access(&self, _: Principal, _: String) -> Result<ResourceAccess, Error> {
        Err(down())
    }
}

#[async_trait]
impl Agents for Unreachable {
    async fn parents_of(&self, _: Vec<String>) -> Result<Vec<AgentParent>, Error> {
        Err(down())
    }
}

#[async_trait]
impl Directory for Unreachable {
    async fn users_by_id(&self, _: Vec<String>) -> Result<Vec<UserSummary>, Error> {
        Err(down())
    }
    async fn find_by_handle(&self, _: String) -> Result<Option<UserSummary>, Error> {
        Err(down())
    }
}

fn projects() -> Projects {
    let config = Config {
        clients: 1,
        tx_connections: 1,
        connect_timeout: Duration::from_millis(250),
        tx_wait_timeout: Duration::from_millis(250),
        lock_timeout: Duration::from_secs(1),
        statement_timeout: Duration::from_secs(1),
    };
    let unreachable = Arc::new(Unreachable);
    Projects {
        pipe: Pipe::new(DEAD_DSN, config).expect("a handle from a well-formed DSN"),
        query: unreachable.clone(),
        write: unreachable.clone(),
        users: unreachable.clone(),
        agents: unreachable,
    }
}

fn identity() -> Identity {
    Identity::user(A_USER)
}

/// Runs one op of a fresh `Projects` and reports whether it answered Invalid.
fn invalid<F, T>(op: impl FnOnce(Projects, Identity) -> F) -> bool
where
    F: std::future::Future<Output = Result<T, Error>>,
{
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let svc = {
        let _guard = rt.enter();
        projects()
    };
    matches!(rt.block_on(op(svc, identity())), Err(e) if e.status == Status::Invalid)
}

fn filler(len: usize) -> String {
    "a".repeat(len)
}

/// A claim token of `len` bytes: a canonical uuid at its one admitted length
/// (`trackerapi::MAX_CLAIM_TOKEN_BYTES`), else no uuid, which `claims::check_token` refuses.
fn token_filler(len: usize) -> String {
    if len == trackerapi::MAX_CLAIM_TOKEN_BYTES {
        A_USER.into()
    } else {
        filler(len)
    }
}

/// `User::create` with authz unreachable: its first capability call answers Unavailable (nothing is
/// allowed while authz is down).
#[doc(hidden)]
pub async fn conformance_authz_outage() -> Result<(), Error> {
    projects().create(identity(), "AB".into(), "name".into(), String::new(), false).await.map(|_| ())
}

/// The member ops' hydrate (`Projects::handles`) with the accounts directory unreachable: its
/// `users_by_id` error must answer Unavailable, never an empty map that renders blank handles. Every
/// member op asks authz first, so this calls the hydrate itself.
#[doc(hidden)]
pub async fn conformance_directory_outage() -> Result<(), Error> {
    projects().handles(vec![A_USER.into()]).await.map(|_| ())
}

/// `trackerapi::MAX_KEY_LEN`, through `User::create`.
#[doc(hidden)]
pub fn conformance_create_key_rejected(len: usize) -> bool {
    invalid(|svc, id| async move { svc.create(id, "A".repeat(len), "name".into(), String::new(), false).await })
}

/// `trackerapi::MAX_NAME_BYTES`, through `User::create`.
#[doc(hidden)]
pub fn conformance_create_name_rejected(len: usize) -> bool {
    invalid(|svc, id| async move { svc.create(id, "AB".into(), filler(len), String::new(), false).await })
}

/// `trackerapi::MAX_DESCRIPTION_BYTES`, through `User::create`.
#[doc(hidden)]
pub fn conformance_create_description_rejected(len: usize) -> bool {
    invalid(|svc, id| async move { svc.create(id, "AB".into(), "name".into(), filler(len), false).await })
}

/// A `User::list` cursor is a project key, so the bound it meets is `trackerapi::MAX_KEY_LEN`.
#[doc(hidden)]
pub fn conformance_list_cursor_rejected(len: usize) -> bool {
    invalid(|svc, id| async move { svc.list(id, "A".repeat(len), 0).await })
}

/// `User::public_projects` takes the cursor of `User::list`, so it meets `trackerapi::MAX_KEY_LEN`.
#[doc(hidden)]
pub fn conformance_public_projects_cursor_rejected(len: usize) -> bool {
    invalid(|svc, _| async move { svc.public_projects("A".repeat(len), 0).await })
}

/// `trackerapi::MAX_QUERY_BYTES`, through `Items::public_items`: it takes the query of `Items::list_items`.
#[doc(hidden)]
pub fn conformance_public_items_query_rejected(len: usize) -> bool {
    invalid(|svc, _| async move { svc.public_items(NO_PROJECT.into(), filler(len), Vec::new(), String::new(), 0).await })
}

/// `trackerapi::MAX_CURSOR_BYTES`, through `Items::public_items`: it takes the cursor of `Items::list_items`.
#[doc(hidden)]
pub fn conformance_public_items_cursor_rejected(len: usize) -> bool {
    invalid(|svc, _| async move { svc.public_items(NO_PROJECT.into(), String::new(), Vec::new(), filler(len), 0).await })
}

/// `trackerapi::MAX_QUERY_BYTES`, through `Items::list_items`: one word that long is a valid query.
#[doc(hidden)]
pub fn conformance_list_items_query_rejected(len: usize) -> bool {
    invalid(|svc, id| async move { svc.list_items(id, NO_PROJECT.into(), filler(len), Vec::new(), String::new(), 0).await })
}

/// `trackerapi::MAX_CURSOR_BYTES`, through `Items::list_items`: only the cap is checked before the
/// project is read, so an at-cap filler reaches `visible` and answers NotFound.
#[doc(hidden)]
pub fn conformance_list_items_cursor_rejected(len: usize) -> bool {
    invalid(|svc, id| async move { svc.list_items(id, NO_PROJECT.into(), String::new(), Vec::new(), filler(len), 0).await })
}

/// `trackerapi::MAX_HANDLE_BYTES`, through `User::add_member`.
#[doc(hidden)]
pub fn conformance_add_member_handle_rejected(len: usize) -> bool {
    invalid(|svc, id| async move { svc.add_member(id, NO_PROJECT.into(), filler(len), "viewer".into()).await })
}

/// `trackerapi::MAX_ROLE_BYTES`, through `User::add_member`.
#[doc(hidden)]
pub fn conformance_add_member_role_rejected(len: usize) -> bool {
    invalid(|svc, id| async move { svc.add_member(id, NO_PROJECT.into(), "Name#1234".into(), filler(len)).await })
}

/// `trackerapi::MAX_ROLE_BYTES` on `role`, through `User::change_member`.
#[doc(hidden)]
pub fn conformance_change_member_role_rejected(len: usize) -> bool {
    invalid(|svc, id| async move {
        svc.change_member(id, NO_PROJECT.into(), "member".into(), filler(len), "viewer".into()).await
    })
}

/// `trackerapi::MAX_ROLE_BYTES` on `shown_role`, through `User::change_member`.
#[doc(hidden)]
pub fn conformance_change_member_shown_role_rejected(len: usize) -> bool {
    invalid(|svc, id| async move {
        svc.change_member(id, NO_PROJECT.into(), "member".into(), "viewer".into(), filler(len)).await
    })
}

/// `trackerapi::MAX_USER_ID_BYTES`, through `User::change_member`.
#[doc(hidden)]
pub fn conformance_change_member_user_rejected(len: usize) -> bool {
    invalid(|svc, id| async move {
        svc.change_member(id, NO_PROJECT.into(), filler(len), "viewer".into(), "viewer".into()).await
    })
}

/// `trackerapi::MAX_ROLE_BYTES` on `shown_role`, through `User::remove_member`.
#[doc(hidden)]
pub fn conformance_remove_member_shown_role_rejected(len: usize) -> bool {
    invalid(|svc, id| async move { svc.remove_member(id, NO_PROJECT.into(), "member".into(), filler(len)).await })
}

/// `trackerapi::MAX_USER_ID_BYTES`, through `User::remove_member`.
#[doc(hidden)]
pub fn conformance_remove_member_user_rejected(len: usize) -> bool {
    invalid(|svc, id| async move { svc.remove_member(id, NO_PROJECT.into(), filler(len), "viewer".into()).await })
}

/// `trackerapi::MAX_AREA_NAME_BYTES`, through `User::add_area`.
#[doc(hidden)]
pub fn conformance_add_area_name_rejected(len: usize) -> bool {
    invalid(|svc, id| async move { svc.add_area(id, NO_PROJECT.into(), filler(len)).await })
}

/// `trackerapi::MAX_AREA_NAME_BYTES`, through `User::rename_area`.
#[doc(hidden)]
pub fn conformance_rename_area_name_rejected(len: usize) -> bool {
    invalid(|svc, id| async move { svc.rename_area(id, NO_PROJECT.into(), NO_PROJECT.into(), filler(len)).await })
}

/// `ID_HEX_BYTES`, through `User::set_repository`'s `repository` (the filler is lowercase hex) with
/// `shown_repository` empty: at the one admitted length it passes the format check and answers NotFound.
#[doc(hidden)]
pub fn conformance_set_repository_repository_rejected(len: usize) -> bool {
    invalid(|svc, id| async move { svc.set_repository(id, NO_PROJECT.into(), filler(len), String::new()).await })
}

/// `ID_HEX_BYTES`, through `User::set_repository`'s `shown_repository` with `repository` empty.
#[doc(hidden)]
pub fn conformance_set_repository_shown_repository_rejected(len: usize) -> bool {
    invalid(|svc, id| async move { svc.set_repository(id, NO_PROJECT.into(), String::new(), filler(len)).await })
}

/// `Items::create_item` in `NO_PROJECT` with one field set by `set`; every other field passes its cap.
fn create_item_rejected(set: impl FnOnce(&mut CreateItem)) -> bool {
    let mut new = CreateItem {
        project: NO_PROJECT.into(),
        title: "title".into(),
        body: String::new(),
        item_type: "bug".into(),
        priority: String::new(),
        flags: Vec::new(),
        area: String::new(),
        owner: String::new(),
        delegate: String::new(),
        on_behalf_of: String::new(),
        model: String::new(),
        distinct_because: String::new(),
        claim_token: String::new(),
    };
    set(&mut new);
    invalid(|svc, id| async move {
        let CreateItem { project, title, body, item_type, priority, flags, area, owner, delegate, on_behalf_of, model, distinct_because, claim_token } =
            new;
        svc.create_item(id, project, title, body, item_type, priority, flags, area, owner, delegate, on_behalf_of, model, distinct_because, claim_token)
            .await
    })
}

/// `trackerapi::MAX_TITLE_BYTES`, through `Items::create_item`.
#[doc(hidden)]
pub fn conformance_create_item_title_rejected(len: usize) -> bool {
    create_item_rejected(|new| new.title = filler(len))
}

/// `trackerapi::MAX_BODY_BYTES`, through `Items::create_item`.
#[doc(hidden)]
pub fn conformance_create_item_body_rejected(len: usize) -> bool {
    create_item_rejected(|new| new.body = filler(len))
}

/// `trackerapi::MAX_MODEL_BYTES`, through `Items::create_item`.
#[doc(hidden)]
pub fn conformance_create_item_model_rejected(len: usize) -> bool {
    create_item_rejected(|new| new.model = filler(len))
}

/// `trackerapi::MAX_FLAGS`, through `Items::create_item`: `len` distinct flags.
#[doc(hidden)]
pub fn conformance_create_item_flags_rejected(len: usize) -> bool {
    create_item_rejected(|new| new.flags = (0..len).map(|i| format!("flag-{i}")).collect())
}

/// `trackerapi::MAX_HANDLE_BYTES` on `owner`, through `Items::create_item`.
#[doc(hidden)]
pub fn conformance_create_item_owner_rejected(len: usize) -> bool {
    create_item_rejected(|new| new.owner = filler(len))
}

/// `trackerapi::MAX_HANDLE_BYTES` on `delegate`, through `Items::create_item`.
#[doc(hidden)]
pub fn conformance_create_item_delegate_rejected(len: usize) -> bool {
    create_item_rejected(|new| new.delegate = filler(len))
}

/// `trackerapi::MAX_HANDLE_BYTES` on `on_behalf_of`, through `Items::create_item`.
#[doc(hidden)]
pub fn conformance_create_item_on_behalf_of_rejected(len: usize) -> bool {
    create_item_rejected(|new| new.on_behalf_of = filler(len))
}

/// `trackerapi::MAX_REASON_BYTES` on `distinct_because`, through `Items::create_item`.
#[doc(hidden)]
pub fn conformance_create_item_distinct_because_rejected(len: usize) -> bool {
    create_item_rejected(|new| new.distinct_because = filler(len))
}


/// An item key no item has: an op past its guards answers NotFound without a statement.
const NO_ITEM: &str = "not-an-item";

/// `Items::set_fields` on `NO_ITEM` with one field set by `set`; every other field passes its cap.
fn set_fields_rejected(set: impl FnOnce(&mut SetFields)) -> bool {
    let mut write = SetFields {
        key: NO_ITEM.into(),
        expected_version: 1,
        title: String::new(),
        body: String::new(),
        item_type: String::new(),
        priority: String::new(),
        flags: Vec::new(),
        area: String::new(),
        owner: String::new(),
        delegate: String::new(),
        clear: Vec::new(),
        on_behalf_of: String::new(),
        model: String::new(),
    };
    set(&mut write);
    invalid(|svc, id| async move {
        let SetFields {
            key, expected_version, title, body, item_type, priority, flags, area, owner, delegate, clear, on_behalf_of, model,
        } = write;
        svc.set_fields(id, key, expected_version, title, body, item_type, priority, flags, area, owner, delegate, clear, on_behalf_of, model)
            .await
    })
}

/// `trackerapi::MAX_TITLE_BYTES`, through `Items::set_fields`.
#[doc(hidden)]
pub fn conformance_set_fields_title_rejected(len: usize) -> bool {
    set_fields_rejected(|write| write.title = filler(len))
}

/// `trackerapi::MAX_BODY_BYTES`, through `Items::set_fields`.
#[doc(hidden)]
pub fn conformance_set_fields_body_rejected(len: usize) -> bool {
    set_fields_rejected(|write| write.body = filler(len))
}

/// `trackerapi::MAX_MODEL_BYTES`, through `Items::set_fields`.
#[doc(hidden)]
pub fn conformance_set_fields_model_rejected(len: usize) -> bool {
    set_fields_rejected(|write| write.model = filler(len))
}

/// `trackerapi::MAX_FLAGS`, through `Items::set_fields`: `len` distinct flags.
#[doc(hidden)]
pub fn conformance_set_fields_flags_rejected(len: usize) -> bool {
    set_fields_rejected(|write| write.flags = (0..len).map(|i| format!("flag-{i}")).collect())
}

/// `trackerapi::MAX_HANDLE_BYTES` on `owner`, through `Items::set_fields`.
#[doc(hidden)]
pub fn conformance_set_fields_owner_rejected(len: usize) -> bool {
    set_fields_rejected(|write| write.owner = filler(len))
}

/// `trackerapi::MAX_HANDLE_BYTES` on `delegate`, through `Items::set_fields`.
#[doc(hidden)]
pub fn conformance_set_fields_delegate_rejected(len: usize) -> bool {
    set_fields_rejected(|write| write.delegate = filler(len))
}

/// `trackerapi::MAX_HANDLE_BYTES` on `on_behalf_of`, through `Items::set_fields`.
#[doc(hidden)]
pub fn conformance_set_fields_on_behalf_of_rejected(len: usize) -> bool {
    set_fields_rejected(|write| write.on_behalf_of = filler(len))
}

/// `Items::set_state` to needs-decision on `NO_ITEM` with one field set by `set`; every other
/// field passes its cap.
fn set_state_rejected(set: impl FnOnce(&mut SetState)) -> bool {
    let mut write = SetState {
        key: NO_ITEM.into(),
        expected_version: 1,
        state: trackerapi::STATE_NEEDS_DECISION.into(),
        subject: "subject".into(),
        decided_by: String::new(),
        what: String::new(),
        quote: String::new(),
        on_behalf_of: String::new(),
        model: String::new(),
    };
    set(&mut write);
    invalid(|svc, id| async move {
        let SetState { key, expected_version, state, subject, decided_by, what, quote, on_behalf_of, model } = write;
        svc.set_state(id, key, expected_version, state, subject, decided_by, what, quote, on_behalf_of, model).await
    })
}

/// `trackerapi::MAX_SUBJECT_BYTES`, through `Items::set_state`.
#[doc(hidden)]
pub fn conformance_set_state_subject_rejected(len: usize) -> bool {
    set_state_rejected(|write| write.subject = filler(len))
}

/// `trackerapi::MAX_MODEL_BYTES`, through `Items::set_state`.
#[doc(hidden)]
pub fn conformance_set_state_model_rejected(len: usize) -> bool {
    set_state_rejected(|write| write.model = filler(len))
}

/// `trackerapi::MAX_HANDLE_BYTES` on `on_behalf_of`, through `Items::set_state`.
#[doc(hidden)]
pub fn conformance_set_state_on_behalf_of_rejected(len: usize) -> bool {
    set_state_rejected(|write| write.on_behalf_of = filler(len))
}


/// `Items::comment` on `NO_ITEM` with one field set by `set`; every other field passes its cap.
fn comment_rejected(set: impl FnOnce(&mut (String, String, String))) -> bool {
    let mut write = ("body".to_string(), String::new(), String::new());
    set(&mut write);
    invalid(|svc, id| async move {
        let (body, on_behalf_of, model) = write;
        svc.comment(id, NO_ITEM.into(), body, on_behalf_of, model).await
    })
}

/// `trackerapi::MAX_COMMENT_BYTES`, through `Items::comment`.
#[doc(hidden)]
pub fn conformance_comment_body_rejected(len: usize) -> bool {
    comment_rejected(|write| write.0 = filler(len))
}

/// `trackerapi::MAX_MODEL_BYTES`, through `Items::comment`.
#[doc(hidden)]
pub fn conformance_comment_model_rejected(len: usize) -> bool {
    comment_rejected(|write| write.2 = filler(len))
}

/// `trackerapi::MAX_HANDLE_BYTES` on `on_behalf_of`, through `Items::comment`.
#[doc(hidden)]
pub fn conformance_comment_on_behalf_of_rejected(len: usize) -> bool {
    comment_rejected(|write| write.1 = filler(len))
}

/// `Items::link` (or `Items::unlink` when `unlink`) of `NO_ITEM` by `blocks` to an item, with one
/// field set by `set`; every other field passes its cap.
fn link_rejected(unlink: bool, set: impl FnOnce(&mut LinkWrite)) -> bool {
    let mut write = LinkWrite {
        key: NO_ITEM.into(),
        kind: trackerapi::LINK_BLOCKS.into(),
        to_kind: String::new(),
        to: NO_ITEM.into(),
        on_behalf_of: String::new(),
        model: String::new(),
    };
    set(&mut write);
    invalid(|svc, id| async move {
        let LinkWrite { key, kind, to_kind, to, on_behalf_of, model } = write;
        if unlink {
            svc.unlink(id, key, kind, to_kind, to, on_behalf_of, model).await
        } else {
            svc.link(id, key, kind, to_kind, to, on_behalf_of, model).await.map(|_| ())
        }
    })
}

/// `trackerapi::MAX_REF_BYTES` on `to`, through `Items::link`.
#[doc(hidden)]
pub fn conformance_link_to_rejected(len: usize) -> bool {
    link_rejected(false, |write| write.to = filler(len))
}

/// `trackerapi::MAX_MODEL_BYTES`, through `Items::link`.
#[doc(hidden)]
pub fn conformance_link_model_rejected(len: usize) -> bool {
    link_rejected(false, |write| write.model = filler(len))
}

/// `trackerapi::MAX_HANDLE_BYTES` on `on_behalf_of`, through `Items::link`.
#[doc(hidden)]
pub fn conformance_link_on_behalf_of_rejected(len: usize) -> bool {
    link_rejected(false, |write| write.on_behalf_of = filler(len))
}

/// `trackerapi::MAX_REF_BYTES` on `to`, through `Items::unlink`.
#[doc(hidden)]
pub fn conformance_unlink_to_rejected(len: usize) -> bool {
    link_rejected(true, |write| write.to = filler(len))
}

/// `trackerapi::MAX_MODEL_BYTES`, through `Items::unlink`.
#[doc(hidden)]
pub fn conformance_unlink_model_rejected(len: usize) -> bool {
    link_rejected(true, |write| write.model = filler(len))
}

/// `trackerapi::MAX_HANDLE_BYTES` on `on_behalf_of`, through `Items::unlink`.
#[doc(hidden)]
pub fn conformance_unlink_on_behalf_of_rejected(len: usize) -> bool {
    link_rejected(true, |write| write.on_behalf_of = filler(len))
}

/// `trackerapi::MAX_CLAIM_TOKEN_BYTES` on `claim_token`, through `Items::create_item`: a non-empty
/// token is a canonical uuid, so only a uuid at the cap passes the guard.
#[doc(hidden)]
pub fn conformance_create_item_claim_token_rejected(len: usize) -> bool {
    create_item_rejected(|new| new.claim_token = token_filler(len))
}

/// `trackerapi::MAX_HANDLE_BYTES` on `claimed_for`, through `Items::claim`.
#[doc(hidden)]
pub fn conformance_claim_claimed_for_rejected(len: usize) -> bool {
    invalid(|svc, id| async move { svc.claim(id, NO_ITEM.into(), filler(len), String::new(), 0).await })
}

/// `trackerapi::MAX_MODEL_BYTES`, through `Items::claim`.
#[doc(hidden)]
pub fn conformance_claim_model_rejected(len: usize) -> bool {
    invalid(|svc, id| async move { svc.claim(id, NO_ITEM.into(), String::new(), filler(len), 0).await })
}

/// `trackerapi::MAX_CLAIM_TOKEN_BYTES` on `token`, through `Items::renew`: a uuid at the cap only.
#[doc(hidden)]
pub fn conformance_renew_token_rejected(len: usize) -> bool {
    invalid(|svc, id| async move { svc.renew(id, NO_ITEM.into(), token_filler(len), 0).await })
}

/// `trackerapi::MAX_CLAIM_TOKEN_BYTES` on `token`, through `Items::unclaim`: a uuid at the cap only.
#[doc(hidden)]
pub fn conformance_unclaim_token_rejected(len: usize) -> bool {
    invalid(|svc, id| async move { svc.unclaim(id, NO_ITEM.into(), token_filler(len)).await })
}

/// `trackerapi::MAX_CURSOR_BYTES`, through `Items::my_claims`: only the cap is checked before the
/// caller's read grants are asked for, so an at-cap filler reaches authz and answers Unavailable.
#[doc(hidden)]
pub fn conformance_my_claims_cursor_rejected(len: usize) -> bool {
    invalid(|svc, id| async move { svc.my_claims(id, filler(len), 0).await })
}

/// `Items::commits` of `NO_PROJECT` with the `model`, `agent_type`, `kind` and `cursor` given; every
/// other filter is empty. Past its guards the op answers NotFound for the project.
fn commits_rejected(model: String, agent_type: String, kind: String, cursor: String) -> bool {
    commits_plan_rejected(model, agent_type, kind, String::new(), cursor)
}

fn commits_plan_rejected(model: String, agent_type: String, kind: String, plan: String, cursor: String) -> bool {
    invalid(|svc, id| async move {
        svc.commits(id, NO_PROJECT.into(), String::new(), model, agent_type, kind, String::new(), String::new(), String::new(), plan, cursor, 0)
            .await
    })
}

/// `trackerapi::MAX_SLUG_BYTES` on `plan`, through `Items::commits`.
#[doc(hidden)]
pub fn conformance_commits_plan_rejected(len: usize) -> bool {
    commits_plan_rejected(String::new(), String::new(), String::new(), filler(len), String::new())
}

/// `trackerapi::MAX_SLUG_BYTES`, through `Items::get_document`.
#[doc(hidden)]
pub fn conformance_get_document_slug_rejected(len: usize) -> bool {
    invalid(|svc, id| async move { svc.get_document(id, NO_PROJECT.into(), filler(len)).await })
}

/// `Items::list_documents` of `NO_PROJECT` with the `doc_type`, `query` and `cursor` given.
fn list_documents_rejected(doc_type: String, query: String, cursor: String) -> bool {
    invalid(|svc, id| async move { svc.list_documents(id, NO_PROJECT.into(), doc_type, query, cursor, 0).await })
}

/// `trackerapi::MAX_DOC_TYPE_BYTES`, through `Items::list_documents`.
#[doc(hidden)]
pub fn conformance_list_documents_doc_type_rejected(len: usize) -> bool {
    list_documents_rejected(filler(len), String::new(), String::new())
}

/// `trackerapi::MAX_QUERY_BYTES`, through `Items::list_documents` (one word).
#[doc(hidden)]
pub fn conformance_list_documents_query_rejected(len: usize) -> bool {
    list_documents_rejected(String::new(), filler(len), String::new())
}

/// `trackerapi::MAX_CURSOR_BYTES`, through `Items::list_documents`: only the cap is checked before the
/// project is read.
#[doc(hidden)]
pub fn conformance_list_documents_cursor_rejected(len: usize) -> bool {
    list_documents_rejected(String::new(), String::new(), filler(len))
}

/// `Items::document_revisions` of `NO_PROJECT` with the `slug` and `cursor` given.
fn document_revisions_rejected(slug: String, cursor: String) -> bool {
    invalid(|svc, id| async move { svc.document_revisions(id, NO_PROJECT.into(), slug, cursor, 0).await })
}

/// `trackerapi::MAX_SLUG_BYTES`, through `Items::document_revisions`.
#[doc(hidden)]
pub fn conformance_document_revisions_slug_rejected(len: usize) -> bool {
    document_revisions_rejected(filler(len), String::new())
}

/// `trackerapi::MAX_CURSOR_BYTES`, through `Items::document_revisions`: only the cap is checked before the
/// project is read.
#[doc(hidden)]
pub fn conformance_document_revisions_cursor_rejected(len: usize) -> bool {
    document_revisions_rejected("a-plan".into(), filler(len))
}

/// `trackerapi::MAX_MODEL_BYTES`, through `Items::commits`.
#[doc(hidden)]
pub fn conformance_commits_model_rejected(len: usize) -> bool {
    commits_rejected(filler(len), String::new(), String::new(), String::new())
}

/// `trackerapi::MAX_TRAILER_VALUE_BYTES` on `agent_type`, through `Items::commits`.
#[doc(hidden)]
pub fn conformance_commits_agent_type_rejected(len: usize) -> bool {
    commits_rejected(String::new(), filler(len), String::new(), String::new())
}

/// `trackerapi::MAX_TRAILER_VALUE_BYTES` on `kind`, through `Items::commits`.
#[doc(hidden)]
pub fn conformance_commits_kind_rejected(len: usize) -> bool {
    commits_rejected(String::new(), String::new(), filler(len), String::new())
}

/// `trackerapi::MAX_CURSOR_BYTES`, through `Items::commits`: only the cap is checked before the
/// project is read, so an at-cap filler reaches the project read and answers NotFound.
#[doc(hidden)]
pub fn conformance_commits_cursor_rejected(len: usize) -> bool {
    commits_rejected(String::new(), String::new(), String::new(), filler(len))
}

/// `Items::sync_document` in `NO_PROJECT` with one field set by `set`; every other field passes its check.
fn sync_document_rejected(set: impl FnOnce(&mut SyncDocument)) -> bool {
    let mut d = SyncDocument {
        project: NO_PROJECT.into(),
        slug: "a-plan".into(),
        doc_type: "plan".into(),
        status: "draft".into(),
        title: "title".into(),
        body: String::new(),
        steps: Vec::new(),
        expected_version: 0,
        on_behalf_of: String::new(),
        model: String::new(),
    };
    set(&mut d);
    invalid(|svc, id| async move {
        let SyncDocument { project, slug, doc_type, status, title, body, steps, expected_version, on_behalf_of, model } = d;
        svc.sync_document(id, project, slug, doc_type, status, title, body, steps, expected_version, on_behalf_of, model).await
    })
}

/// `trackerapi::MAX_SLUG_BYTES`, through `Items::sync_document`.
#[doc(hidden)]
pub fn conformance_sync_document_slug_rejected(len: usize) -> bool {
    sync_document_rejected(|d| d.slug = filler(len))
}

/// `trackerapi::MAX_TITLE_BYTES`, through `Items::sync_document`.
#[doc(hidden)]
pub fn conformance_sync_document_title_rejected(len: usize) -> bool {
    sync_document_rejected(|d| d.title = filler(len))
}

/// `trackerapi::MAX_DOC_BODY_BYTES`, through `Items::sync_document` with no steps.
#[doc(hidden)]
pub fn conformance_sync_document_body_rejected(len: usize) -> bool {
    sync_document_rejected(|d| d.body = filler(len))
}

/// `trackerapi::MAX_MODEL_BYTES`, through `Items::sync_document`.
#[doc(hidden)]
pub fn conformance_sync_document_model_rejected(len: usize) -> bool {
    sync_document_rejected(|d| d.model = filler(len))
}

/// `trackerapi::MAX_HANDLE_BYTES`, through `Items::sync_document`'s `on_behalf_of`.
#[doc(hidden)]
pub fn conformance_sync_document_on_behalf_of_rejected(len: usize) -> bool {
    sync_document_rejected(|d| d.on_behalf_of = filler(len))
}

/// `trackerapi::MAX_TITLE_BYTES` less the `1: ` prefix, through `Items::sync_document` with one step `1`, an
/// empty text at the start of the body.
#[doc(hidden)]
pub fn conformance_sync_document_step_title_rejected(len: usize) -> bool {
    sync_document_rejected(|d| {
        d.steps = vec![trackerapi::DocStep { id: "1".into(), key: String::new(), title: filler(len), start: 0, end: 0 }]
    })
}

/// `trackerapi::MAX_DOC_STEPS`, through `Items::sync_document` with `len` steps `1`, `2`…, each an empty text at the
/// start of the body.
#[doc(hidden)]
pub fn conformance_sync_document_steps_rejected(len: usize) -> bool {
    sync_document_rejected(|d| {
        d.steps = (1..=len)
            .map(|n| trackerapi::DocStep { id: n.to_string(), key: String::new(), title: "t".into(), start: 0, end: 0 })
            .collect()
    })
}

/// `Items::document_decision` on `NO_PROJECT` with one field set by `set`; every other field passes its cap.
fn document_decision_rejected(set: impl FnOnce(&mut DocumentDecision)) -> bool {
    let mut write = DocumentDecision {
        project: NO_PROJECT.into(),
        slug: "a-plan".into(),
        decided_by: String::new(),
        what: "what".into(),
        quote: String::new(),
        on_behalf_of: String::new(),
        model: String::new(),
    };
    set(&mut write);
    invalid(|svc, id| async move {
        let DocumentDecision { project, slug, decided_by, what, quote, on_behalf_of, model } = write;
        svc.document_decision(id, project, slug, decided_by, what, quote, on_behalf_of, model).await
    })
}

/// `trackerapi::MAX_DECISION_BYTES` on `what`, through `Items::document_decision`.
#[doc(hidden)]
pub fn conformance_document_decision_what_rejected(len: usize) -> bool {
    document_decision_rejected(|write| write.what = filler(len))
}

/// `trackerapi::MAX_DECISION_BYTES` on `quote`, through `Items::document_decision`.
#[doc(hidden)]
pub fn conformance_document_decision_quote_rejected(len: usize) -> bool {
    document_decision_rejected(|write| write.quote = filler(len))
}

/// `trackerapi::MAX_HANDLE_BYTES` on `decided_by`, through `Items::document_decision`.
#[doc(hidden)]
pub fn conformance_document_decision_decided_by_rejected(len: usize) -> bool {
    document_decision_rejected(|write| write.decided_by = filler(len))
}

/// `trackerapi::MAX_HANDLE_BYTES` on `on_behalf_of`, through `Items::document_decision`.
#[doc(hidden)]
pub fn conformance_document_decision_on_behalf_of_rejected(len: usize) -> bool {
    document_decision_rejected(|write| write.on_behalf_of = filler(len))
}

/// `trackerapi::MAX_MODEL_BYTES` on `model`, through `Items::document_decision`.
#[doc(hidden)]
pub fn conformance_document_decision_model_rejected(len: usize) -> bool {
    document_decision_rejected(|write| write.model = filler(len))
}

/// `trackerapi::MAX_SLUG_BYTES` on `slug`, through `Items::document_decision`.
#[doc(hidden)]
pub fn conformance_document_decision_slug_rejected(len: usize) -> bool {
    document_decision_rejected(|write| write.slug = filler(len))
}

/// `Items::record_decision` on `NO_ITEM` with one field set by `set`; every other field passes its cap.
fn record_decision_rejected(set: impl FnOnce(&mut RecordDecision)) -> bool {
    let mut write = RecordDecision {
        key: NO_ITEM.into(),
        decided_by: String::new(),
        what: "what".into(),
        quote: String::new(),
        on_behalf_of: String::new(),
        model: String::new(),
    };
    set(&mut write);
    invalid(|svc, id| async move {
        let RecordDecision { key, decided_by, what, quote, on_behalf_of, model } = write;
        svc.record_decision(id, key, decided_by, what, quote, on_behalf_of, model).await
    })
}

/// `trackerapi::MAX_DECISION_BYTES` on `what`, through `Items::record_decision`.
#[doc(hidden)]
pub fn conformance_record_decision_what_rejected(len: usize) -> bool {
    record_decision_rejected(|write| write.what = filler(len))
}

/// `trackerapi::MAX_DECISION_BYTES` on `quote`, through `Items::record_decision`.
#[doc(hidden)]
pub fn conformance_record_decision_quote_rejected(len: usize) -> bool {
    record_decision_rejected(|write| write.quote = filler(len))
}

/// `trackerapi::MAX_HANDLE_BYTES` on `decided_by`, through `Items::record_decision`.
#[doc(hidden)]
pub fn conformance_record_decision_decided_by_rejected(len: usize) -> bool {
    record_decision_rejected(|write| write.decided_by = filler(len))
}

/// `trackerapi::MAX_HANDLE_BYTES` on `on_behalf_of`, through `Items::record_decision`.
#[doc(hidden)]
pub fn conformance_record_decision_on_behalf_of_rejected(len: usize) -> bool {
    record_decision_rejected(|write| write.on_behalf_of = filler(len))
}

/// `trackerapi::MAX_MODEL_BYTES`, through `Items::record_decision`.
#[doc(hidden)]
pub fn conformance_record_decision_model_rejected(len: usize) -> bool {
    record_decision_rejected(|write| write.model = filler(len))
}

/// `Items::set_state` to open on `NO_ITEM` with a decision and one field set by `set`: whether the
/// item is leaving needs-decision is known only after the read, so every cap passes the guard.
fn set_state_decision_rejected(set: impl FnOnce(&mut SetState)) -> bool {
    set_state_rejected(|write| {
        write.state = trackerapi::STATE_OPEN.into();
        write.subject = String::new();
        write.what = "what".into();
        set(write);
    })
}

/// `trackerapi::MAX_DECISION_BYTES` on `what`, through `Items::set_state`.
#[doc(hidden)]
pub fn conformance_set_state_what_rejected(len: usize) -> bool {
    set_state_decision_rejected(|write| write.what = filler(len))
}

/// `trackerapi::MAX_DECISION_BYTES` on `quote`, through `Items::set_state`.
#[doc(hidden)]
pub fn conformance_set_state_quote_rejected(len: usize) -> bool {
    set_state_decision_rejected(|write| write.quote = filler(len))
}

/// `trackerapi::MAX_HANDLE_BYTES` on `decided_by`, through `Items::set_state`.
#[doc(hidden)]
pub fn conformance_set_state_decided_by_rejected(len: usize) -> bool {
    set_state_decision_rejected(|write| write.decided_by = filler(len))
}

/// `trackerapi::MAX_QUERY_BYTES`, through `Items::decisions`: a word is no decisions token, so the
/// query is one item key padded with spaces.
#[doc(hidden)]
pub fn conformance_decisions_query_rejected(len: usize) -> bool {
    let query = format!("{:<len$}", "item:AB-1");
    invalid(|svc, id| async move { svc.decisions(id, NO_PROJECT.into(), query, String::new(), 0).await })
}

/// `trackerapi::MAX_CURSOR_BYTES`, through `Items::decisions`: only the cap is checked before the
/// project is read, so an at-cap filler reaches `visible` and answers NotFound.
#[doc(hidden)]
pub fn conformance_decisions_cursor_rejected(len: usize) -> bool {
    invalid(|svc, id| async move { svc.decisions(id, NO_PROJECT.into(), String::new(), filler(len), 0).await })
}

/// The byte cap `TrackerAdmin::invoke` applies to every input value before anything else.
pub const CP_INVOKE_INPUT_VALUE_BYTES: usize = controlplane::MAX_INPUT_VALUE_BYTES;

/// The provider's own first check on every `cp.invoke`, executed through `TrackerAdmin::invoke`
/// over a pipe that cannot connect. New value carries a well-formed name and position, so an
/// at-cap description gets past the guard to the form's own description check (a field error,
/// never a statement); one byte over, the cap's `Invalid` is the only refusal it can meet.
#[doc(hidden)]
pub fn conformance_cp_invoke_input_rejected(len: usize) -> bool {
    cp_invoke_invalid(
        action_id(Verb::Add, Kind::Type),
        BTreeMap::from([
            (FIELD_NAME.to_string(), "conformance-probe".to_string()),
            (FIELD_DESCRIPTION.to_string(), filler(len)),
            (FIELD_POSITION.to_string(), "1".to_string()),
        ]),
    )
}

/// The same cap through an action `TrackerAdmin::invoke` does not know: at the cap the call meets
/// the unknown action's NotFound, so the cap's `Invalid` one byte over is proof the cap runs
/// before `parse_action` and outside `add`.
#[doc(hidden)]
pub fn conformance_cp_invoke_input_before_action_rejected(len: usize) -> bool {
    cp_invoke_invalid(
        "vocabulary.conformance-probe".to_string(),
        BTreeMap::from([(FIELD_DESCRIPTION.to_string(), filler(len))]),
    )
}

/// `TrackerAdmin::invoke` over a pipe that cannot connect answers `Invalid`.
fn cp_invoke_invalid(action: String, input: BTreeMap<String, String>) -> bool {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let admin = {
        let _guard = rt.enter();
        TrackerAdmin::new(projects().pipe)
    };
    let call = InvokeCall {
        module: "tracker".to_string(),
        action,
        entity: None,
        input,
        expected_revision: None,
        reason: None,
        operator: "conformance".to_string(),
        item: None,
        items: Vec::new(),
        request_id: None,
    };
    matches!(rt.block_on(admin.invoke(call)), Err(e) if e.status == Status::Invalid)
}