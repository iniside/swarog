//! Minimal factual probes consumed by `tools/conformance`: each answers "does the lorehub op itself
//! reject this input at this many bytes (or this many candidates)?".
//!
//! Every id probe runs the `lorehubapi::Revisions` op on a `LorehubRevisions` that has no loreserver
//! configured. Only the field under test varies and every other input is valid, so within the
//! cap the op passes its checks and answers Unavailable from the missing loreserver; past it
//! `Invalid` can come only from that field's own check. Deleting the check sends the long value
//! on to the loreserver call too, and the case goes red. `public_read` and `others_may_review` read no loreserver: within
//! the cap each answers Unavailable because the probe's `LorehubRevisions` has no public access wired.
//!
//! Every `lorehubapi::User` probe runs the op on a `LorehubUser` with no bridge and an authz that
//! answers Unavailable and an anonymous client configured, as a user: within the cap `create`,
//! `delete`, `protect`, `locks`, `my_locks` and `public_locks` (as the anonymous client) reach the
//! missing loreserver and `list`, `public_list` and `public_search` (the last two as the
//! anonymous client, with no identity) reach authz, each answering
//! Unavailable, and the member ops, `update_details`, `set_visibility`, `users` and `public_users` (as the anonymous
//! client) reach the unreachable database, answering
//! Internal; past it only the field's own check answers `Invalid`.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;

use accountsapi::{ClientDirectory, ClientSummary, Directory, UserSummary};
use async_trait::async_trait;
use authzapi::{Actions, AuthzQuery, AuthzWrite, HoldersPage, Principal, ResourceAccess, Resources, RoleInfo};
use controlplane::{InvokeCall, Provider as _};
use lorehubapi::{Revisions, User as _};
use opsapi::{Error, Identity};

use crate::admin::{AccessDeps, LorehubAdmin, REPOS_CREATE};
use crate::client::LazyClient;
use crate::revisions::LorehubRevisions;
use crate::service::Service;
use crate::store::Store;
use crate::user::LorehubUser;

/// A repository or branch id: 16 bytes in lowercase hex.
#[doc(hidden)]
pub const ID_HEX_BYTES: usize = 32;
/// A revision signature: 32 bytes in lowercase hex.
#[doc(hidden)]
pub const REVISION_HEX_BYTES: usize = 64;
/// The most candidates one `merged_heads` call takes.
#[doc(hidden)]
pub const MAX_CANDIDATES: usize = lorehubapi::MAX_CANDIDATES;
/// One pattern `touched_patterns` takes.
#[doc(hidden)]
pub const MAX_PATH_PATTERN_BYTES: usize = lorehubapi::MAX_PATH_PATTERN_BYTES;
/// The most patterns one `touched_patterns` call takes.
#[doc(hidden)]
pub const MAX_PATH_PATTERNS: usize = lorehubapi::MAX_PATH_PATTERNS;
/// A repository name, as `create` takes it and `delete` compares it.
#[doc(hidden)]
pub const MAX_NAME_BYTES: usize = lorehubapi::MAX_NAME_BYTES;
/// A repository description `create` takes.
#[doc(hidden)]
pub const MAX_DESCRIPTION_BYTES: usize = lorehubapi::MAX_DESCRIPTION_BYTES;
/// A topic `update_details` stores and `public_search` filters by.
#[doc(hidden)]
pub const MAX_TOPIC_BYTES: usize = lorehubapi::MAX_TOPIC_BYTES;
/// The most topics one `update_details` call sets.
#[doc(hidden)]
pub const MAX_TOPICS: usize = lorehubapi::MAX_TOPICS;
/// A `public_search` query.
#[doc(hidden)]
pub const MAX_QUERY_BYTES: usize = lorehubapi::MAX_QUERY_BYTES;
/// A `list`, `public_list` and `public_search` cursor.
#[doc(hidden)]
pub const MAX_CURSOR_BYTES: usize = lorehubapi::MAX_CURSOR_BYTES;
/// A handle `add_member` takes.
#[doc(hidden)]
pub const MAX_HANDLE_BYTES: usize = lorehubapi::MAX_HANDLE_BYTES;
/// A role `add_member` and `change_member` take, and a shown role.
#[doc(hidden)]
pub const MAX_ROLE_BYTES: usize = lorehubapi::MAX_ROLE_BYTES;
/// A user id `change_member`, `remove_member`, `users` and `others_may_review` take.
#[doc(hidden)]
pub const MAX_USER_ID_BYTES: usize = lorehubapi::MAX_USER_ID_BYTES;
/// The most user ids one `users` call takes.
#[doc(hidden)]
pub const MAX_USER_IDS: usize = lorehubapi::MAX_USER_IDS;
/// A branch name `protect` takes.
#[doc(hidden)]
pub const MAX_BRANCH_NAME_BYTES: usize = lorehubapi::MAX_BRANCH_NAME_BYTES;

/// The cap every `cp.invoke` input value meets before `LorehubAdmin::invoke` reads anything.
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
pub fn conformance_default_branch_repository_rejected(len: usize) -> bool {
    rejected(|r| async move { r.default_branch(hex(len)).await })
}

#[doc(hidden)]
pub fn conformance_public_read_repository_rejected(len: usize) -> bool {
    rejected(|r| async move { r.public_read(hex(len)).await })
}

#[doc(hidden)]
pub fn conformance_others_may_review_repository_rejected(len: usize) -> bool {
    rejected(|r| async move { r.others_may_review(hex(len), "u".into()).await })
}

#[doc(hidden)]
pub fn conformance_others_may_review_user_rejected(len: usize) -> bool {
    rejected(|r| async move { r.others_may_review(id(), "u".repeat(len)).await })
}

#[doc(hidden)]
pub fn conformance_archive_branch_repository_rejected(len: usize) -> bool {
    rejected(|r| async move { r.archive_branch(hex(len), id(), revision()).await })
}

#[doc(hidden)]
pub fn conformance_archive_branch_branch_rejected(len: usize) -> bool {
    rejected(|r| async move { r.archive_branch(id(), hex(len), revision()).await })
}

#[doc(hidden)]
pub fn conformance_archive_branch_expected_head_rejected(len: usize) -> bool {
    rejected(|r| async move { r.archive_branch(id(), id(), hex(len)).await })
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
    rejected(|r| async move {
        r.merged_heads(id(), revision(), revision(), vec![revision(); count])
            .await
    })
}

/// `touched_patterns` with valid fields but those given.
fn touched_rejected(repository: String, target_head: String, source_head: String, patterns: Vec<String>) -> bool {
    rejected(|r| async move { r.touched_patterns(repository, target_head, source_head, patterns).await })
}

#[doc(hidden)]
pub fn conformance_touched_patterns_repository_rejected(len: usize) -> bool {
    touched_rejected(hex(len), revision(), revision(), vec![hex(1)])
}

#[doc(hidden)]
pub fn conformance_touched_patterns_target_head_rejected(len: usize) -> bool {
    touched_rejected(id(), hex(len), revision(), vec![hex(1)])
}

#[doc(hidden)]
pub fn conformance_touched_patterns_source_head_rejected(len: usize) -> bool {
    touched_rejected(id(), revision(), hex(len), vec![hex(1)])
}

/// One pattern of `len` letters.
#[doc(hidden)]
pub fn conformance_touched_patterns_pattern_rejected(len: usize) -> bool {
    touched_rejected(id(), revision(), revision(), vec![hex(len)])
}

/// `count` valid patterns.
#[doc(hidden)]
pub fn conformance_touched_patterns_pattern_count_rejected(count: usize) -> bool {
    touched_rejected(id(), revision(), revision(), vec![hex(1); count])
}

/// A `len`-byte name; within the cap `create` answers Unavailable from the missing loreserver.
#[doc(hidden)]
pub fn conformance_create_name_rejected(len: usize) -> bool {
    user_rejected(|p| async move { p.create(as_user(), "a".repeat(len), String::new(), false).await })
}

/// A `len`-byte description with a valid name.
#[doc(hidden)]
pub fn conformance_create_description_rejected(len: usize) -> bool {
    user_rejected(|p| async move { p.create(as_user(), "a".to_string(), "a".repeat(len), false).await })
}

/// A `len`-digit repository id; at [`ID_HEX_BYTES`] `delete` reaches the missing loreserver.
#[doc(hidden)]
pub fn conformance_delete_repository_rejected(len: usize) -> bool {
    user_rejected(|p| async move { p.delete(as_user(), hex(len), "a".to_string()).await })
}

/// A `len`-byte `confirm_name` with a valid repository id.
#[doc(hidden)]
pub fn conformance_delete_confirm_name_rejected(len: usize) -> bool {
    user_rejected(|p| async move { p.delete(as_user(), id(), "a".repeat(len)).await })
}

/// A well-formed `len`-byte cursor (the authz-page tag and an inner cursor); within the cap
/// `list` parses it and asks authz, which answers Unavailable.
#[doc(hidden)]
pub fn conformance_list_cursor_rejected(len: usize) -> bool {
    user_rejected(|p| async move { p.list(as_user(), format!("o:{}", "a".repeat(len - 2)), 10).await })
}

/// The `list` probe's cursor for `public_list`, which runs as the anonymous client.
#[doc(hidden)]
pub fn conformance_public_list_cursor_rejected(len: usize) -> bool {
    user_rejected(|p| async move { p.public_list(format!("o:{}", "a".repeat(len - 2)), 10).await })
}

/// A `len`-byte query with every other field valid.
#[doc(hidden)]
pub fn conformance_public_search_query_rejected(len: usize) -> bool {
    user_rejected(|p| async move { p.public_search("a".repeat(len), String::new(), String::new(), 10).await })
}

/// A `len`-byte topic with every other field valid.
#[doc(hidden)]
pub fn conformance_public_search_topic_rejected(len: usize) -> bool {
    user_rejected(|p| async move { p.public_search(String::new(), "a".repeat(len), String::new(), 10).await })
}

/// A `len`-byte cursor that parses: a push time padded with zeros and a repository id.
#[doc(hidden)]
pub fn conformance_public_search_cursor_rejected(len: usize) -> bool {
    let cursor = format!("{}.{}", "0".repeat(len.saturating_sub(ID_HEX_BYTES + 1)), id());
    user_rejected(|p| async move { p.public_search(String::new(), String::new(), cursor, 10).await })
}

/// `update_details` with valid fields but those given; within every cap it reaches the unreachable
/// database.
fn details_rejected(
    repository: String,
    description: String,
    topics: Vec<String>,
    shown_description: Option<String>,
    shown_topics: Vec<String>,
) -> bool {
    user_rejected(|p| async move {
        p.update_details(
            as_user(),
            repository,
            description,
            topics,
            shown_description,
            shown_topics,
        )
        .await
    })
}

/// `count` different valid topics.
fn distinct_topics(count: usize) -> Vec<String> {
    (0..count).map(|n| format!("t{n}")).collect()
}

#[doc(hidden)]
pub fn conformance_update_details_repository_rejected(len: usize) -> bool {
    details_rejected(hex(len), String::new(), Vec::new(), None, Vec::new())
}

#[doc(hidden)]
pub fn conformance_update_details_description_rejected(len: usize) -> bool {
    details_rejected(id(), "a".repeat(len), Vec::new(), None, Vec::new())
}

/// One topic of `len` letters.
#[doc(hidden)]
pub fn conformance_update_details_topic_rejected(len: usize) -> bool {
    details_rejected(id(), String::new(), vec!["a".repeat(len)], None, Vec::new())
}

#[doc(hidden)]
pub fn conformance_update_details_topic_count_rejected(count: usize) -> bool {
    details_rejected(id(), String::new(), distinct_topics(count), None, Vec::new())
}

#[doc(hidden)]
pub fn conformance_update_details_shown_description_rejected(len: usize) -> bool {
    details_rejected(id(), String::new(), Vec::new(), Some("a".repeat(len)), Vec::new())
}

/// One shown topic of `len` letters.
#[doc(hidden)]
pub fn conformance_update_details_shown_topic_rejected(len: usize) -> bool {
    details_rejected(id(), String::new(), Vec::new(), None, vec!["a".repeat(len)])
}

#[doc(hidden)]
pub fn conformance_update_details_shown_topic_count_rejected(count: usize) -> bool {
    details_rejected(id(), String::new(), Vec::new(), None, distinct_topics(count))
}

/// A `len`-digit repository id; at [`ID_HEX_BYTES`] `members` reaches the unreachable database.
#[doc(hidden)]
pub fn conformance_members_repository_rejected(len: usize) -> bool {
    user_rejected(|p| async move { p.members(as_user(), hex(len)).await })
}

#[doc(hidden)]
pub fn conformance_reviewer_candidates_repository_rejected(len: usize) -> bool {
    user_rejected(|p| async move { p.reviewer_candidates(as_user(), hex(len)).await })
}

/// A `len`-digit repository id with a valid handle and role.
#[doc(hidden)]
pub fn conformance_add_member_repository_rejected(len: usize) -> bool {
    user_rejected(|p| async move {
        p.add_member(as_user(), hex(len), "a#1234".to_string(), "viewer".to_string())
            .await
    })
}

/// A `len`-byte handle with a valid repository id and role.
#[doc(hidden)]
pub fn conformance_add_member_handle_rejected(len: usize) -> bool {
    user_rejected(|p| async move {
        p.add_member(as_user(), id(), "a".repeat(len), "viewer".to_string())
            .await
    })
}

/// A `len`-byte role with a valid repository id and handle.
#[doc(hidden)]
pub fn conformance_add_member_role_rejected(len: usize) -> bool {
    user_rejected(|p| async move {
        p.add_member(as_user(), id(), "a#1234".to_string(), "a".repeat(len))
            .await
    })
}

/// A `len`-digit repository id with a valid user and roles; at [`ID_HEX_BYTES`]
/// `change_member` reaches the unreachable database.
#[doc(hidden)]
pub fn conformance_change_member_repository_rejected(len: usize) -> bool {
    user_rejected(|p| async move {
        p.change_member(
            as_user(),
            hex(len),
            "p".to_string(),
            "viewer".to_string(),
            "viewer".to_string(),
        )
        .await
    })
}

/// A `len`-byte user id with a valid repository id and roles.
#[doc(hidden)]
pub fn conformance_change_member_user_rejected(len: usize) -> bool {
    user_rejected(|p| async move {
        p.change_member(
            as_user(),
            id(),
            "p".repeat(len),
            "viewer".to_string(),
            "viewer".to_string(),
        )
        .await
    })
}

/// A `len`-byte role with a valid repository id, user and shown role.
#[doc(hidden)]
pub fn conformance_change_member_role_rejected(len: usize) -> bool {
    user_rejected(|p| async move {
        p.change_member(as_user(), id(), "p".to_string(), "a".repeat(len), "viewer".to_string())
            .await
    })
}

/// A `len`-byte shown role with a valid repository id, user and role.
#[doc(hidden)]
pub fn conformance_change_member_shown_role_rejected(len: usize) -> bool {
    user_rejected(|p| async move {
        p.change_member(as_user(), id(), "p".to_string(), "viewer".to_string(), "a".repeat(len))
            .await
    })
}

/// A `len`-digit repository id with a valid user and shown role; at [`ID_HEX_BYTES`]
/// `remove_member` reaches the unreachable database.
#[doc(hidden)]
pub fn conformance_remove_member_repository_rejected(len: usize) -> bool {
    user_rejected(|p| async move {
        p.remove_member(as_user(), hex(len), "p".to_string(), "viewer".to_string())
            .await
    })
}

/// A `len`-byte user id with a valid repository id and shown role.
#[doc(hidden)]
pub fn conformance_remove_member_user_rejected(len: usize) -> bool {
    user_rejected(|p| async move {
        p.remove_member(as_user(), id(), "p".repeat(len), "viewer".to_string())
            .await
    })
}

/// A `len`-byte shown role with a valid repository id and user.
#[doc(hidden)]
pub fn conformance_remove_member_shown_role_rejected(len: usize) -> bool {
    user_rejected(|p| async move { p.remove_member(as_user(), id(), "p".to_string(), "a".repeat(len)).await })
}

/// A `len`-digit repository id with a valid branch name; at [`ID_HEX_BYTES`] `protect` reaches
/// the missing loreserver.
#[doc(hidden)]
pub fn conformance_protect_repository_rejected(len: usize) -> bool {
    user_rejected(|p| async move { p.protect(as_user(), hex(len), "main".to_string(), true).await })
}

/// A `len`-byte branch name with a valid repository id.
#[doc(hidden)]
pub fn conformance_protect_branch_rejected(len: usize) -> bool {
    user_rejected(|p| async move { p.protect(as_user(), id(), "b".repeat(len), true).await })
}

/// A `len`-digit repository id; at [`ID_HEX_BYTES`] `pin` reaches the unreachable authz.
#[doc(hidden)]
pub fn conformance_pin_repository_rejected(len: usize) -> bool {
    user_rejected(|p| async move { p.pin(as_user(), hex(len)).await })
}

/// A `len`-digit repository id; at [`ID_HEX_BYTES`] `set_star` reaches the unreachable authz.
#[doc(hidden)]
pub fn conformance_set_star_repository_rejected(len: usize) -> bool {
    user_rejected(|p| async move { p.set_star(as_user(), hex(len), true).await })
}

/// The `set_star` probe for `set_watch`.
#[doc(hidden)]
pub fn conformance_set_watch_repository_rejected(len: usize) -> bool {
    user_rejected(|p| async move { p.set_watch(as_user(), hex(len), true).await })
}

/// The `set_star` probe for `marks`.
#[doc(hidden)]
pub fn conformance_marks_repository_rejected(len: usize) -> bool {
    user_rejected(|p| async move { p.marks(as_user(), hex(len)).await })
}

/// A `len`-digit repository id; at [`ID_HEX_BYTES`] `unpin` reaches the unreachable database.
#[doc(hidden)]
pub fn conformance_unpin_repository_rejected(len: usize) -> bool {
    user_rejected(|p| async move { p.unpin(as_user(), hex(len)).await })
}

/// A well-formed `len`-byte activity cursor (`<at_us>.<id>` with the time padded by leading zeros);
/// within the cap `activity` parses it and reaches the unreachable authz, one byte over the length
/// check refuses it before any parse.
#[doc(hidden)]
pub fn conformance_activity_cursor_rejected(len: usize) -> bool {
    user_rejected(|p| async move { p.activity(as_user(), format!("{}1.1", "0".repeat(len - 3)), 10).await })
}

/// A `len`-digit repository id making the repository public; at [`ID_HEX_BYTES`]
/// `set_visibility` reaches the unreachable database.
#[doc(hidden)]
pub fn conformance_set_visibility_repository_rejected(len: usize) -> bool {
    user_rejected(|p| async move { p.set_visibility(as_user(), hex(len), true, false).await })
}

/// A `len`-digit repository id with a valid branch name; at [`ID_HEX_BYTES`] `locks` reaches the
/// missing bridge.
#[doc(hidden)]
pub fn conformance_locks_repository_rejected(len: usize) -> bool {
    user_rejected(|p| async move {
        p.locks(as_user(), hex(len), "main".to_string(), String::new(), 10)
            .await
    })
}

/// A `len`-byte branch name with a valid repository id.
#[doc(hidden)]
pub fn conformance_locks_branch_rejected(len: usize) -> bool {
    user_rejected(|p| async move { p.locks(as_user(), id(), "b".repeat(len), String::new(), 10).await })
}

/// A well-formed `len`-byte lock cursor (no time, a repository id, a branch id and a hash padded
/// to the length); within the cap `locks` parses it and reaches the missing bridge.
#[doc(hidden)]
pub fn conformance_locks_cursor_rejected(len: usize) -> bool {
    user_rejected(|p| async move { p.locks(as_user(), id(), String::new(), lock_cursor(len), 10).await })
}

/// A `len`-digit repository id with a valid branch name; at [`ID_HEX_BYTES`] `public_locks` reaches
/// the missing bridge.
#[doc(hidden)]
pub fn conformance_public_locks_repository_rejected(len: usize) -> bool {
    user_rejected(|p| async move { p.public_locks(hex(len), "main".to_string(), String::new(), 10).await })
}

/// A `len`-byte branch name with a valid repository id.
#[doc(hidden)]
pub fn conformance_public_locks_branch_rejected(len: usize) -> bool {
    user_rejected(|p| async move { p.public_locks(id(), "b".repeat(len), String::new(), 10).await })
}

/// The `locks` probe's cursor for `public_locks`.
#[doc(hidden)]
pub fn conformance_public_locks_cursor_rejected(len: usize) -> bool {
    user_rejected(|p| async move { p.public_locks(id(), String::new(), lock_cursor(len), 10).await })
}

/// A `len`-digit repository id with one valid user id; at [`ID_HEX_BYTES`] `users` reaches the
/// unreachable database.
#[doc(hidden)]
pub fn conformance_users_repository_rejected(len: usize) -> bool {
    user_rejected(|p| async move { p.users(as_user(), hex(len), vec!["p".to_string()]).await })
}

/// One `len`-byte user id with a valid repository id.
#[doc(hidden)]
pub fn conformance_users_id_rejected(len: usize) -> bool {
    user_rejected(|p| async move { p.users(as_user(), id(), vec!["p".repeat(len)]).await })
}

/// `count` valid user ids.
#[doc(hidden)]
pub fn conformance_users_id_count_rejected(count: usize) -> bool {
    user_rejected(|p| async move { p.users(as_user(), id(), vec!["p".to_string(); count]).await })
}

#[doc(hidden)]
pub fn conformance_public_users_repository_rejected(len: usize) -> bool {
    user_rejected(|p| async move { p.public_users(hex(len), vec!["p".to_string()]).await })
}

#[doc(hidden)]
pub fn conformance_public_users_id_rejected(len: usize) -> bool {
    user_rejected(|p| async move { p.public_users(id(), vec!["p".repeat(len)]).await })
}

#[doc(hidden)]
pub fn conformance_public_users_id_count_rejected(count: usize) -> bool {
    user_rejected(|p| async move { p.public_users(id(), vec!["p".to_string(); count]).await })
}

/// The `locks` probe's cursor for `my_locks`.
#[doc(hidden)]
pub fn conformance_my_locks_cursor_rejected(len: usize) -> bool {
    user_rejected(|p| async move { p.my_locks(as_user(), lock_cursor(len), 10).await })
}

/// A lock page cursor of `len` bytes; it parses when `len` is even and at least 68, as the cap
/// (514) is, and one byte over the cap the length check refuses it before any parse.
fn lock_cursor(len: usize) -> String {
    let cursor = format!("-.{}.{}.", id(), id());
    let pad = len.saturating_sub(cursor.len());
    format!("{cursor}{}", "a".repeat(pad))
}

fn as_user() -> Identity {
    Identity::user("conformance")
}

/// Runs `op` on a `LorehubUser` with no bridge, no reachable database and an authz that answers
/// Unavailable; true iff it answers `Invalid`.
fn user_rejected<T, F, Fut>(op: F) -> bool
where
    F: FnOnce(LorehubUser) -> Fut,
    Fut: Future<Output = Result<T, Error>>,
{
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let user = {
        let _guard = rt.enter();
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(250))
            .connect_lazy("postgres://gamebackend:gamebackend@127.0.0.1:1/gamebackend?sslmode=disable")
            .expect("lazy pool from a well-formed DSN");
        let authz = Arc::new(NoAuthz);
        LorehubUser {
            svc: Arc::new(Service::new(
                pool.clone(),
                Arc::new(bus::Bus::new()),
                authz.clone(),
                authz.clone(),
            )),
            store: Store::new(pool),
            query: authz.clone(),
            write: authz,
            bridge: None,
            client: LazyClient::default(),
            public_client: Some("conformance-anonymous".to_string()),
            users: Arc::new(NoAuthz),
            agents: Arc::new(NoAuthz),
            merges: Arc::default(),
        }
    };
    matches!(rt.block_on(op(user)), Err(e) if e.status == opsapi::Status::Invalid)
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

    async fn grant_checked(
        &self,
        _: String,
        _: String,
        _: Principal,
        _: Option<String>,
        _: String,
        _: Option<String>,
    ) -> Result<(), Error> {
        Err(Error::unavailable("no authz in the conformance run"))
    }

    async fn revoke_checked(
        &self,
        _: String,
        _: String,
        _: Principal,
        _: String,
        _: Option<String>,
    ) -> Result<(), Error> {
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
    async fn users_by_id(&self, _: Vec<String>) -> Result<Vec<UserSummary>, Error> {
        Err(Error::unavailable("no accounts in the conformance run"))
    }

    async fn find_by_handle(&self, _: String) -> Result<Option<UserSummary>, Error> {
        Err(Error::unavailable("no accounts in the conformance run"))
    }
}

#[async_trait]
impl accountsapi::Agents for NoAuthz {
    async fn parents_of(&self, _: Vec<String>) -> Result<Vec<accountsapi::AgentParent>, Error> {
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

    async fn resources_for(
        &self,
        _: Principal,
        _: String,
        _: String,
        _: Option<String>,
        _: u32,
    ) -> Result<Resources, Error> {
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

/// [`CP_INVOKE_INPUT_VALUE_BYTES`], executed through `LorehubAdmin::invoke` on a provider with no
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
            users: Arc::new(NoAuthz),
            clients: Arc::new(NoAuthz),
        };
        LorehubAdmin::new(pool, access, None, None, None)
    };
    let call = InvokeCall {
        module: "lorehub".to_string(),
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
    F: FnOnce(LorehubRevisions) -> Fut,
    Fut: Future<Output = Result<T, Error>>,
{
    invalid(op(LorehubRevisions::default()))
}

fn invalid<T>(answer: impl Future<Output = Result<T, Error>>) -> bool {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    matches!(rt.block_on(answer), Err(e) if e.status == opsapi::Status::Invalid)
}

#[path = "conformance_changes.rs"]
mod changes;
pub use changes::*;
#[path = "conformance_suggestions.rs"]
mod suggestions;
pub use suggestions::*;
#[path = "conformance_merges.rs"]
mod merges;
pub use merges::*;

#[cfg(test)]
#[path = "conformance_tests.rs"]
mod tests;
