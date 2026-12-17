//! Minimal factual probes consumed by `tools/conformance`: each answers "does the review op
//! itself reject this input at this many bytes (or this many entries)?".
//!
//! Every probe runs a `reviewapi::User` op on a `Service` whose pool cannot connect and
//! whose authz and lorehub answer every call Unavailable. Only the field under test varies and every other
//! input is valid, so within the cap `create`, `list`, `open_counts`, `rules` and `set_rules` pass their checks and answer
//! Unavailable from authz, a merge request id that is not one of ours answers NotFound, and the
//! ops on a merge request fail Internal on their first store read; past the cap `Invalid` can
//! come only from that field's own check. A cursor or a comment id at its cap is still not one of
//! ours, so those probes count only the cap's own Invalid, told apart from the other Invalid by
//! message.

use std::future::Future;
use std::sync::Arc;

use async_trait::async_trait;
use authzapi::{Actions, AuthzQuery, HoldersPage, Principal, ResourceAccess, Resources, RoleInfo};
use bus::Bus;
use lorehubapi::{BranchHead, DefaultBranch, MergedHeads, Revisions};
use opsapi::{Error, Identity, Status};
use reviewapi::{User as _, LORE_ID_LEN, MAX_CURSOR_BYTES, MAX_VIEWED_CURSOR_BYTES};
use sqlx::PgPool;

use crate::checks::{cursor_over_cap, id_over_cap};
use crate::Service;

/// A repository or branch id has exactly this many bytes.
#[doc(hidden)]
pub const ID_HEX_BYTES: usize = LORE_ID_LEN;

const DEAD_DSN: &str = "postgres://gamebackend:gamebackend@127.0.0.1:1/gamebackend?sslmode=disable";

/// A well-formed merge request id that names no merge request.
const MERGE_REQUEST_ID: &str = "00000000-0000-4000-8000-000000000000";

/// An authz that answers every call Unavailable, as an unreachable authz-svc does.
struct DownAuthz;

#[async_trait]
impl AuthzQuery for DownAuthz {
    async fn actions(&self, _: Principal, _: String, _: Option<String>) -> Result<Actions, Error> {
        Err(Error::unavailable("conformance: authz down"))
    }

    async fn resources_for(
        &self,
        _: Principal,
        _: String,
        _: String,
        _: Option<String>,
        _: u32,
    ) -> Result<Resources, Error> {
        Err(Error::unavailable("conformance: authz down"))
    }

    async fn holders(&self, _: String, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        Err(Error::unavailable("conformance: authz down"))
    }

    async fn roles(&self, _: String) -> Result<Vec<RoleInfo>, Error> {
        Err(Error::unavailable("conformance: authz down"))
    }

    async fn holders_of_kind(&self, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        Err(Error::unavailable("conformance: authz down"))
    }

    async fn global_role(&self, _: Principal, _: String) -> Result<Option<String>, Error> {
        Err(Error::unavailable("conformance: authz down"))
    }

    async fn grants_of(
        &self,
        _: Principal,
        _: String,
        _: Option<String>,
        _: u32,
    ) -> Result<authzapi::GrantsPage, Error> {
        Err(Error::unavailable("conformance: authz down"))
    }

    async fn resource_access(&self, _: Principal, _: String) -> Result<ResourceAccess, Error> {
        Err(Error::unavailable("conformance: authz down"))
    }

    async fn audience_access(&self, _: Principal, _: String) -> Result<ResourceAccess, Error> {
        Err(Error::unavailable("conformance: authz down"))
    }
}

/// A lorehub that answers every call Unavailable, as an unreachable lorehub-svc does.
struct DownRevisions;

#[async_trait]
impl Revisions for DownRevisions {
    async fn branch_head(&self, _: String, _: String) -> Result<BranchHead, Error> {
        Err(Error::unavailable("conformance: lorehub down"))
    }

    async fn merged_heads(&self, _: String, _: String, _: String, _: Vec<String>) -> Result<MergedHeads, Error> {
        Err(Error::unavailable("conformance: lorehub down"))
    }

    async fn default_branch(&self, _: String) -> Result<Option<DefaultBranch>, Error> {
        Err(Error::unavailable("conformance: lorehub down"))
    }

    async fn public_read(&self, _: String) -> Result<bool, Error> {
        Err(Error::unavailable("conformance: lorehub down"))
    }
}

fn dead_pool() -> PgPool {
    sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(250))
        .connect_lazy(DEAD_DSN)
        .expect("lazy pool from a well-formed DSN")
}

/// `len` lowercase hex digits.
fn hex(len: usize) -> String {
    "a".repeat(len)
}

fn id() -> String {
    hex(ID_HEX_BYTES)
}

fn other_id() -> String {
    "b".repeat(ID_HEX_BYTES)
}

fn user() -> Identity {
    Identity::user("00000000-0000-4000-8000-0000000000aa")
}

/// The inputs of a `create` that passes every check before authz.
struct Create {
    repository: String,
    source_branch: String,
    target_branch: String,
    title: String,
    description: String,
    labels: Vec<String>,
    reviewers: Vec<String>,
}

impl Default for Create {
    fn default() -> Create {
        Create {
            repository: id(),
            source_branch: id(),
            target_branch: other_id(),
            title: "conformance".into(),
            description: String::new(),
            labels: Vec::new(),
            reviewers: Vec::new(),
        }
    }
}

fn create_rejected(input: Create) -> bool {
    outcome(
        |svc| async move {
            svc.create(
                user(),
                input.repository,
                input.source_branch,
                input.target_branch,
                input.title,
                input.description,
                0,
                input.labels,
                input.reviewers,
            )
            .await
        },
        |e| e.status == Status::Invalid,
    )
}

#[doc(hidden)]
pub fn conformance_create_repository_rejected(len: usize) -> bool {
    create_rejected(Create {
        repository: hex(len),
        ..Create::default()
    })
}

#[doc(hidden)]
pub fn conformance_create_source_branch_rejected(len: usize) -> bool {
    create_rejected(Create {
        source_branch: hex(len),
        ..Create::default()
    })
}

#[doc(hidden)]
pub fn conformance_create_target_branch_rejected(len: usize) -> bool {
    create_rejected(Create {
        target_branch: "b".repeat(len),
        ..Create::default()
    })
}

#[doc(hidden)]
pub fn conformance_create_title_rejected(len: usize) -> bool {
    create_rejected(Create {
        title: "t".repeat(len),
        ..Create::default()
    })
}

#[doc(hidden)]
pub fn conformance_create_description_rejected(len: usize) -> bool {
    create_rejected(Create {
        description: "d".repeat(len),
        ..Create::default()
    })
}

/// One label of `len` bytes.
#[doc(hidden)]
pub fn conformance_create_label_rejected(len: usize) -> bool {
    create_rejected(Create {
        labels: vec!["l".repeat(len)],
        ..Create::default()
    })
}

/// `count` distinct labels.
#[doc(hidden)]
pub fn conformance_create_label_count_rejected(count: usize) -> bool {
    create_rejected(Create {
        labels: (0..count).map(|i| format!("label-{i}")).collect(),
        ..Create::default()
    })
}

/// One reviewer handle of `len` bytes.
#[doc(hidden)]
pub fn conformance_create_reviewer_rejected(len: usize) -> bool {
    create_rejected(Create {
        reviewers: vec!["r".repeat(len)],
        ..Create::default()
    })
}

/// `count` distinct reviewer handles.
#[doc(hidden)]
pub fn conformance_create_reviewer_count_rejected(count: usize) -> bool {
    create_rejected(Create {
        reviewers: (0..count).map(|i| format!("Reviewer#{i:04}")).collect(),
        ..Create::default()
    })
}

#[doc(hidden)]
pub fn conformance_list_repository_rejected(len: usize) -> bool {
    outcome(
        |svc| async move {
            svc.list(
                user(),
                hex(len),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                0,
                false,
            )
            .await
        },
        |e| e.status == Status::Invalid,
    )
}

/// One repository id of `len` bytes.
#[doc(hidden)]
pub fn conformance_open_counts_repository_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.open_counts(user(), vec![hex(len)]).await },
        invalid,
    )
}

/// `count` distinct well-formed repository ids.
#[doc(hidden)]
pub fn conformance_open_counts_repository_count_rejected(count: usize) -> bool {
    let repositories: Vec<String> = (0..count)
        .map(|i| format!("{i:0width$x}", width = ID_HEX_BYTES))
        .collect();
    outcome(
        |svc| async move { svc.open_counts(user(), repositories).await },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_list_author_id_rejected(len: usize) -> bool {
    outcome(
        |svc| async move {
            svc.list(
                user(),
                id(),
                String::new(),
                "a".repeat(len),
                String::new(),
                String::new(),
                0,
                false,
            )
            .await
        },
        |e| e.status == Status::Invalid,
    )
}

#[doc(hidden)]
pub fn conformance_list_reviewer_id_rejected(len: usize) -> bool {
    outcome(
        |svc| async move {
            svc.list(
                user(),
                id(),
                String::new(),
                String::new(),
                "a".repeat(len),
                String::new(),
                0,
                false,
            )
            .await
        },
        |e| e.status == Status::Invalid,
    )
}

/// The cap's own Invalid only: an at-cap filler is the malformed-cursor Invalid.
#[doc(hidden)]
pub fn conformance_list_cursor_rejected(len: usize) -> bool {
    outcome(
        |svc| async move {
            svc.list(
                user(),
                id(),
                String::new(),
                String::new(),
                String::new(),
                hex(len),
                0,
                false,
            )
            .await
        },
        |e| cap_verdict(e, cursor_over_cap(MAX_CURSOR_BYTES)),
    )
}

/// The cap's own Invalid only, as for `list`: the cursor is decoded before the limit or any store read.
#[doc(hidden)]
pub fn conformance_activity_cursor_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.activity(user(), hex(len), 10).await },
        |e| cap_verdict(e, cursor_over_cap(MAX_CURSOR_BYTES)),
    )
}

/// Within the cap an id that is not one of ours answers NotFound before any store read.
#[doc(hidden)]
pub fn conformance_get_merge_request_id_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.get(user(), hex(len), String::new(), 0).await },
        |e| e.status == Status::Invalid,
    )
}

/// The cap's own Invalid only, as for `list`; the cursor is decoded before any store read.
#[doc(hidden)]
pub fn conformance_get_cursor_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.get(user(), MERGE_REQUEST_ID.into(), hex(len), 0).await },
        |e| cap_verdict(e, cursor_over_cap(MAX_CURSOR_BYTES)),
    )
}

/// The inputs of a `comment` that passes every check before the store.
struct Comment {
    merge_request_id: String,
    body: String,
    file: String,
    revision: String,
    thread_root: String,
    model: String,
    agent_type: String,
}

impl Default for Comment {
    fn default() -> Comment {
        Comment {
            merge_request_id: MERGE_REQUEST_ID.into(),
            body: "conformance".into(),
            file: String::new(),
            revision: String::new(),
            thread_root: String::new(),
            model: String::new(),
            agent_type: String::new(),
        }
    }
}

fn comment_refused(input: Comment, refused: impl Fn(&Error) -> bool) -> bool {
    outcome(
        |svc| async move {
            svc.comment(
                user(),
                input.merge_request_id,
                input.body,
                input.file,
                0,
                String::new(),
                input.revision,
                input.thread_root,
                input.model,
                input.agent_type,
            )
            .await
        },
        refused,
    )
}

fn invalid(e: &Error) -> bool {
    e.status == Status::Invalid
}

#[doc(hidden)]
pub fn conformance_comment_merge_request_id_rejected(len: usize) -> bool {
    comment_refused(
        Comment {
            merge_request_id: hex(len),
            ..Comment::default()
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_comment_body_rejected(len: usize) -> bool {
    comment_refused(
        Comment {
            body: "b".repeat(len),
            ..Comment::default()
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_comment_file_rejected(len: usize) -> bool {
    comment_refused(
        Comment {
            file: "f".repeat(len),
            ..Comment::default()
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_comment_revision_rejected(len: usize) -> bool {
    comment_refused(
        Comment {
            revision: hex(len),
            ..Comment::default()
        },
        invalid,
    )
}

/// The cap's own Invalid only: an at-cap filler is no comment of ours, also Invalid.
#[doc(hidden)]
pub fn conformance_comment_thread_root_rejected(len: usize) -> bool {
    comment_refused(
        Comment {
            thread_root: hex(len),
            ..Comment::default()
        },
        |e| cap_verdict(e, id_over_cap("thread_root")),
    )
}

#[doc(hidden)]
pub fn conformance_comment_model_rejected(len: usize) -> bool {
    comment_refused(
        Comment {
            model: "m".repeat(len),
            ..Comment::default()
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_comment_agent_type_rejected(len: usize) -> bool {
    comment_refused(
        Comment {
            agent_type: "a".repeat(len),
            ..Comment::default()
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_review_model_rejected(len: usize) -> bool {
    review_provenance_refused("m".repeat(len), String::new())
}

#[doc(hidden)]
pub fn conformance_review_agent_type_rejected(len: usize) -> bool {
    review_provenance_refused(String::new(), "a".repeat(len))
}

fn review_provenance_refused(model: String, agent_type: String) -> bool {
    outcome(
        |svc| async move {
            svc.review(
                user(),
                MERGE_REQUEST_ID.into(),
                "approve".into(),
                String::new(),
                String::new(),
                model,
                agent_type,
            )
            .await
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_resolve_merge_request_id_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.resolve(user(), hex(len), MERGE_REQUEST_ID.into()).await },
        invalid,
    )
}

/// The cap's own Invalid only, as for `comment`'s thread root.
#[doc(hidden)]
pub fn conformance_resolve_comment_id_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.resolve(user(), MERGE_REQUEST_ID.into(), hex(len)).await },
        |e| cap_verdict(e, id_over_cap("comment_id")),
    )
}

#[doc(hidden)]
pub fn conformance_review_merge_request_id_rejected(len: usize) -> bool {
    outcome(
        |svc| async move {
            svc.review(
                user(),
                hex(len),
                "approve".into(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
            )
            .await
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_review_body_rejected(len: usize) -> bool {
    outcome(
        |svc| async move {
            svc.review(
                user(),
                MERGE_REQUEST_ID.into(),
                "approve".into(),
                "b".repeat(len),
                String::new(),
                String::new(),
                String::new(),
            )
            .await
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_review_head_rejected(len: usize) -> bool {
    outcome(
        |svc| async move {
            svc.review(
                user(),
                MERGE_REQUEST_ID.into(),
                "approve".into(),
                String::new(),
                hex(len),
                String::new(),
                String::new(),
            )
            .await
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_rules_repository_rejected(len: usize) -> bool {
    outcome(|svc| async move { svc.rules(user(), hex(len)).await }, invalid)
}

#[doc(hidden)]
pub fn conformance_set_rules_repository_rejected(len: usize) -> bool {
    outcome(
        |svc| async move {
            svc.set_rules(user(), hex(len), reviewapi::RepositoryRules::default(), 0)
                .await
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_viewed_merge_request_id_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.viewed(user(), hex(len), "f".into(), revision(), 1).await },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_viewed_file_rejected(len: usize) -> bool {
    outcome(
        |svc| async move {
            svc.viewed(user(), MERGE_REQUEST_ID.into(), "f".repeat(len), revision(), 1)
                .await
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_viewed_revision_rejected(len: usize) -> bool {
    outcome(
        |svc| async move {
            svc.viewed(user(), MERGE_REQUEST_ID.into(), "f".into(), hex(len), 1)
                .await
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_viewed_files_merge_request_id_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.viewed_files(user(), hex(len), String::new(), 0).await },
        invalid,
    )
}

/// The cap's own Invalid only: an at-cap filler decodes to bytes that are not UTF-8, the
/// malformed-cursor Invalid.
#[doc(hidden)]
pub fn conformance_viewed_files_cursor_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.viewed_files(user(), MERGE_REQUEST_ID.into(), hex(len), 0).await },
        |e| cap_verdict(e, cursor_over_cap(MAX_VIEWED_CURSOR_BYTES)),
    )
}

#[doc(hidden)]
pub fn conformance_ready_merge_request_id_rejected(len: usize) -> bool {
    outcome(|svc| async move { svc.ready(user(), hex(len)).await }, invalid)
}

#[doc(hidden)]
pub fn conformance_set_reviewers_merge_request_id_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.set_reviewers(user(), hex(len), Vec::new()).await },
        invalid,
    )
}

/// One reviewer handle of `len` bytes; within the cap the op fails on its first store read,
/// before the directory is asked.
#[doc(hidden)]
pub fn conformance_set_reviewers_reviewer_rejected(len: usize) -> bool {
    outcome(
        |svc| async move {
            svc.set_reviewers(user(), MERGE_REQUEST_ID.into(), vec!["r".repeat(len)])
                .await
        },
        invalid,
    )
}

/// `count` distinct reviewer handles.
#[doc(hidden)]
pub fn conformance_set_reviewers_reviewer_count_rejected(count: usize) -> bool {
    let reviewers: Vec<String> = (0..count).map(|i| format!("Reviewer#{i:04}")).collect();
    outcome(
        |svc| async move { svc.set_reviewers(user(), MERGE_REQUEST_ID.into(), reviewers).await },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_close_merge_request_id_rejected(len: usize) -> bool {
    outcome(|svc| async move { svc.close(user(), hex(len)).await }, invalid)
}

#[doc(hidden)]
pub fn conformance_reopen_merge_request_id_rejected(len: usize) -> bool {
    outcome(|svc| async move { svc.reopen(user(), hex(len)).await }, invalid)
}

#[doc(hidden)]
pub fn conformance_edit_merge_request_id_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.edit(user(), hex(len), "conformance".into(), String::new()).await },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_edit_title_rejected(len: usize) -> bool {
    outcome(
        |svc| async move {
            svc.edit(user(), MERGE_REQUEST_ID.into(), "t".repeat(len), String::new())
                .await
        },
        invalid,
    )
}

/// A title of valid length holding a NUL: a clean one of that length fails on the store read,
/// so Invalid comes only from the title check.
#[doc(hidden)]
pub fn conformance_edit_title_nul_rejected() -> bool {
    outcome(
        |svc| async move {
            svc.edit(user(), MERGE_REQUEST_ID.into(), "con\0formance".into(), String::new())
                .await
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_edit_description_rejected(len: usize) -> bool {
    outcome(
        |svc| async move {
            svc.edit(user(), MERGE_REQUEST_ID.into(), "conformance".into(), "d".repeat(len))
                .await
        },
        invalid,
    )
}

fn revision() -> String {
    hex(reviewapi::REVISION_LEN)
}

#[doc(hidden)]
pub fn conformance_override_merge_request_id_rejected(len: usize) -> bool {
    outcome(
        |svc| async move {
            svc.override_review(user(), hex(len), revision(), "conformance".into())
                .await
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_override_head_rejected(len: usize) -> bool {
    outcome(
        |svc| async move {
            svc.override_review(user(), MERGE_REQUEST_ID.into(), hex(len), "conformance".into())
                .await
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_override_reason_rejected(len: usize) -> bool {
    outcome(
        |svc| async move {
            svc.override_review(user(), MERGE_REQUEST_ID.into(), revision(), "r".repeat(len))
                .await
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_by_merge_revisions_repository_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.by_merge_revisions(user(), hex(len), Vec::new()).await },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_by_merge_revisions_revision_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.by_merge_revisions(user(), id(), vec![hex(len)]).await },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_by_merge_revisions_revision_count_rejected(count: usize) -> bool {
    let revisions: Vec<String> = (0..count)
        .map(|i| format!("{i:0width$x}", width = reviewapi::REVISION_LEN))
        .collect();
    outcome(
        |svc| async move { svc.by_merge_revisions(user(), id(), revisions).await },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_timeline_merge_request_id_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.timeline(user(), hex(len), String::new(), 0).await },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_timeline_cursor_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.timeline(user(), MERGE_REQUEST_ID.into(), hex(len), 0).await },
        |e| cap_verdict(e, cursor_over_cap(MAX_CURSOR_BYTES)),
    )
}

/// `public_list` with no identity; within the cap the repository passes its check and lorehub's
/// `public_read` answers Unavailable.
#[doc(hidden)]
pub fn conformance_public_list_repository_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.public_list(hex(len), String::new(), String::new(), 0).await },
        invalid,
    )
}

/// The cap's own Invalid only, as for `list`.
#[doc(hidden)]
pub fn conformance_public_list_cursor_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.public_list(id(), String::new(), hex(len), 0).await },
        |e| cap_verdict(e, cursor_over_cap(MAX_CURSOR_BYTES)),
    )
}

/// Within the cap an id that is not one of ours answers NotFound before any store read.
#[doc(hidden)]
pub fn conformance_public_get_merge_request_id_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.public_get(hex(len), String::new(), 0).await },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_public_get_cursor_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.public_get(MERGE_REQUEST_ID.into(), hex(len), 0).await },
        |e| cap_verdict(e, cursor_over_cap(MAX_CURSOR_BYTES)),
    )
}

#[doc(hidden)]
pub fn conformance_public_timeline_merge_request_id_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.public_timeline(hex(len), String::new(), 0).await },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_public_timeline_cursor_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.public_timeline(MERGE_REQUEST_ID.into(), hex(len), 0).await },
        |e| cap_verdict(e, cursor_over_cap(MAX_CURSOR_BYTES)),
    )
}

#[doc(hidden)]
pub fn conformance_revision_comments_repository_rejected(len: usize) -> bool {
    outcome(
        |svc| async move {
            svc.revision_comments(user(), hex(len), revision(), String::new(), 0)
                .await
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_revision_comments_revision_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.revision_comments(user(), id(), hex(len), String::new(), 0).await },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_revision_comments_cursor_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.revision_comments(user(), id(), revision(), hex(len), 0).await },
        |e| cap_verdict(e, cursor_over_cap(MAX_CURSOR_BYTES)),
    )
}

struct CommentRevision {
    repository: String,
    revision: String,
    body: String,
    file: String,
    thread_root: String,
}

impl Default for CommentRevision {
    fn default() -> CommentRevision {
        CommentRevision {
            repository: id(),
            revision: revision(),
            body: "conformance".into(),
            file: String::new(),
            thread_root: String::new(),
        }
    }
}

fn comment_revision_refused(input: CommentRevision, refused: impl Fn(&Error) -> bool) -> bool {
    outcome(
        |svc| async move {
            svc.comment_revision(
                user(),
                input.repository,
                input.revision,
                input.body,
                input.file,
                0,
                String::new(),
                input.thread_root,
            )
            .await
        },
        refused,
    )
}

#[doc(hidden)]
pub fn conformance_comment_revision_repository_rejected(len: usize) -> bool {
    comment_revision_refused(
        CommentRevision {
            repository: hex(len),
            ..CommentRevision::default()
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_comment_revision_revision_rejected(len: usize) -> bool {
    comment_revision_refused(
        CommentRevision {
            revision: hex(len),
            ..CommentRevision::default()
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_comment_revision_body_rejected(len: usize) -> bool {
    comment_revision_refused(
        CommentRevision {
            body: "b".repeat(len),
            ..CommentRevision::default()
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_comment_revision_file_rejected(len: usize) -> bool {
    comment_revision_refused(
        CommentRevision {
            file: "f".repeat(len),
            ..CommentRevision::default()
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_comment_revision_thread_root_rejected(len: usize) -> bool {
    comment_revision_refused(
        CommentRevision {
            thread_root: hex(len),
            ..CommentRevision::default()
        },
        |e| cap_verdict(e, id_over_cap("thread_root")),
    )
}

/// `list` of a valid repository with authz unreachable; the conformance tool expects
/// Unavailable.
#[doc(hidden)]
pub async fn conformance_authz_outage() -> Result<(), Error> {
    let svc = service();
    svc.list(
        user(),
        id(),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        0,
        false,
    )
    .await
    .map(|_| ())
}

/// `list` across every readable repository with authz unreachable, so `resources_for` is asked;
/// the conformance tool expects Unavailable.
#[doc(hidden)]
pub async fn conformance_authz_outage_cross_list() -> Result<(), Error> {
    let svc = service();
    svc.list(
        user(),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        0,
        false,
    )
    .await
    .map(|_| ())
}

fn cap_verdict(e: &Error, cap_message: String) -> bool {
    e.status == Status::Invalid && e.msg == cap_message
}

fn service() -> Service {
    let svc = Service::new(dead_pool(), Arc::new(Bus::new()));
    svc.query
        .set(Arc::new(DownAuthz) as Arc<dyn AuthzQuery>)
        .unwrap_or_else(|_| panic!("authz OnceLock set once"));
    svc.revisions
        .set(Arc::new(DownRevisions) as Arc<dyn Revisions>)
        .unwrap_or_else(|_| panic!("revisions OnceLock set once"));
    svc
}

/// Runs `op` on [`service`]; true iff it fails and `refused` holds for the error.
fn outcome<T, F, Fut>(op: F, refused: impl Fn(&Error) -> bool) -> bool
where
    F: FnOnce(Service) -> Fut,
    Fut: Future<Output = Result<T, Error>>,
{
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let svc = {
        let _guard = rt.enter();
        service()
    };
    matches!(rt.block_on(op(svc)), Err(e) if refused(&e))
}
