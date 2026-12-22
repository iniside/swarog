//! `User::reviewer_candidates` over the local Postgres and the member ops' authz and accounts doubles.

use super::members::{ops, user_over, Ops};
use super::user::{as_user, assert_refused, insert_named};
use super::*;
use crate::service::READ;
use crate::user::MISSING_USER;
use authzapi::CREATOR_ROLE;
use lorehubapi::reasons::{MALFORMED_ID, MAY_NOT_LIST_REVIEWERS, REVIEWERS_UNREADABLE, UNKNOWN_REPOSITORY};
use lorehubapi::{ReviewerCandidates, User, MAX_REVIEWER_CANDIDATES};
use opsapi::Identity;

const ME: &str = "p-me";
const USERS: [(&str, &str); 7] = [
    (ME, "Mia#0001"),
    ("p-1", "zed#0002"),
    ("p-2", "Bob#0003"),
    ("p-3", "ada#0004"),
    ("p-4", "Cy#0005"),
    ("p-5", "bob#0001"),
    ("p-6", "Eve#0006"),
];

/// A granted repository on which `ME` holds `role`.
async fn repository(t: &Ops, role: &str) -> RepositoryId {
    let id = fresh_id(&t.pool).await;
    insert_named(&t.rows, &id, "games/reviewers").await;
    t.authz.grant_on(ME, &id, role);
    id
}

async fn candidates(t: &Ops, id: &RepositoryId) -> Result<ReviewerCandidates, Error> {
    t.user.reviewer_candidates(as_user(ME), to_hex(id)).await
}

fn answer(handles: &[&str], more: bool) -> ReviewerCandidates {
    ReviewerCandidates {
        handles: handles.iter().map(|handle| handle.to_string()).collect(),
        more,
    }
}

fn reads(t: &Ops) -> Vec<String> {
    std::mem::take(&mut *t.authz.reads.lock().unwrap())
}

/// `count` users `u-000`, `u-001`, ... with the handles `U000#0000`, ...
fn crowd(count: usize) -> Vec<(String, String)> {
    (0..count)
        .map(|n| (format!("u-{n:03}"), format!("U{n:03}#0000")))
        .collect()
}

/// The ops with `ME` and a crowd of `count`, all of them holding `role` on the repository.
async fn crowded(count: usize, role: &str) -> Option<(Ops, RepositoryId)> {
    let crowd = crowd(count);
    let mut users: Vec<(&str, &str)> = crowd
        .iter()
        .map(|(id, handle)| (id.as_str(), handle.as_str()))
        .collect();
    users.push(USERS[0]);
    let t = ops(&users).await?;
    let id = repository(&t, "developer").await;
    for (user, _) in &crowd {
        t.authz.grant_on(user, &id, role);
    }
    Some((t, id))
}

#[tokio::test]
async fn whoever_writes_gets_the_others_with_write_or_review_by_name() {
    let Some(t) = ops(&USERS).await else { return };
    t.authz.role("approver", &[READ, "review"]);
    t.authz.role("pusher", &[READ, "write"]);
    t.authz.role("auditor", &[READ, "admin", "presign"]);
    for role in [CREATOR_ROLE, "admin", "lead", "developer", "pusher"] {
        let id = repository(&t, role).await;
        t.authz.grant_on("p-1", &id, "approver");
        t.authz.grant_on("p-2", &id, "pusher");
        t.authz.grant_on("p-3", &id, "developer");
        t.authz.grant_on("p-4", &id, "auditor");
        t.authz.grant_on("p-5", &id, CREATOR_ROLE);
        t.authz.grant_on("p-6", &id, "viewer");
        assert_eq!(
            candidates(&t, &id).await.unwrap(),
            answer(&["ada#0004", "bob#0001", "Bob#0003", "zed#0002"], false),
            "as {role}: neither the caller nor a role without write or review"
        );
    }
}

#[tokio::test]
async fn clients_global_roles_and_deleted_accounts_are_left_out() {
    let Some(t) = ops(&USERS).await else { return };
    let id = repository(&t, "developer").await;
    t.authz.grant_on("p-1", &id, "reviewer");
    t.authz.grant_on("p-gone", &id, "developer");
    t.authz.grant_on("client c_tool", &id, "developer");
    t.authz.grant_globally("p-2", "lead");
    assert_eq!(candidates(&t, &id).await.unwrap(), answer(&["zed#0002"], false));
}

#[tokio::test]
async fn a_user_with_two_roles_is_listed_once() {
    let Some(t) = ops(&USERS).await else { return };
    let id = repository(&t, "developer").await;
    t.authz.grant_on("p-1", &id, "reviewer");
    let second = ("p-1".to_string(), to_hex(&id), "lead".to_string());
    t.authz.second.lock().unwrap().push(second);
    assert_eq!(candidates(&t, &id).await.unwrap(), answer(&["zed#0002"], false));
    assert_eq!(reads(&t), ["roles", "holders", "users_by_id 1"]);
}

#[tokio::test]
async fn without_write_nothing_about_the_holders_is_read() {
    let Some(t) = ops(&USERS).await else { return };
    for role in ["viewer", "reviewer"] {
        let id = repository(&t, role).await;
        t.authz.grant_on("p-1", &id, "developer");
        assert_refused(candidates(&t, &id).await, Status::Forbidden, MAY_NOT_LIST_REVIEWERS);
        // A stranger, and a repository nobody registered.
        let stranger = t.user.reviewer_candidates(as_user("p-6"), to_hex(&id)).await;
        assert_refused(stranger, Status::NotFound, UNKNOWN_REPOSITORY);
    }
    let unknown = fresh_id(&t.pool).await;
    t.authz.grant_on(ME, &unknown, "developer");
    assert_refused(candidates(&t, &unknown).await, Status::NotFound, UNKNOWN_REPOSITORY);
    let signed_out = t.user.reviewer_candidates(Identity::default(), to_hex(&unknown)).await;
    assert_refused(signed_out, Status::Invalid, MISSING_USER);
    let malformed = t.user.reviewer_candidates(as_user(ME), "7".repeat(31)).await;
    assert_refused(malformed, Status::Invalid, MALFORMED_ID);
    assert!(reads(&t).is_empty(), "refused before any role or holder is read");
}

#[tokio::test]
async fn a_global_writer_may_ask() {
    let Some(t) = ops(&USERS).await else { return };
    let id = repository(&t, "viewer").await;
    t.authz.grant_globally(ME, "lead");
    t.authz.grant_on("p-1", &id, "reviewer");
    assert_eq!(candidates(&t, &id).await.unwrap(), answer(&["zed#0002"], false));
}

#[tokio::test]
async fn the_cap_is_marked_only_when_somebody_is_cut_off() {
    let Some((t, id)) = crowded(MAX_REVIEWER_CANDIDATES, "reviewer").await else {
        return;
    };
    let full = candidates(&t, &id).await.unwrap();
    assert_eq!((full.handles.len(), full.more), (MAX_REVIEWER_CANDIDATES, false));

    let Some((t, id)) = crowded(MAX_REVIEWER_CANDIDATES + 1, "reviewer").await else {
        return;
    };
    let cut = candidates(&t, &id).await.unwrap();
    assert_eq!(cut.handles, full.handles, "the first by name");
    assert!(cut.more);
}

#[tokio::test]
async fn one_page_of_holders_and_two_lookups_are_read_and_a_next_page_is_marked() {
    let Some((t, id)) = crowded(501, "developer").await else {
        return;
    };
    let cut = candidates(&t, &id).await.unwrap();
    assert_eq!((cut.handles.len(), cut.more), (MAX_REVIEWER_CANDIDATES, true));
    let asked = reads(&t);
    assert_eq!(asked[..2], ["roles", "holders"]);
    assert_eq!(asked.len(), 4, "one page and two lookups: {asked:?}");

    // Few of the page qualify, and the next page may hold more.
    let Some((t, id)) = crowded(501, "viewer").await else {
        return;
    };
    t.authz.grant_on("u-000", &id, "reviewer");
    assert_eq!(candidates(&t, &id).await.unwrap(), answer(&["U000#0000"], true));
    assert_eq!(reads(&t), ["roles", "holders", "users_by_id 1"]);
}

#[tokio::test]
async fn an_unreadable_list_is_unavailable_and_quotes_nothing() {
    let Some(t) = ops(&USERS).await else { return };
    let id = repository(&t, "developer").await;
    t.authz.grant_on("p-1", &id, "reviewer");
    for method in ["actions", "roles", "holders", "users_by_id"] {
        for e in [
            Error::unavailable("no answer for p-1"),
            Error::internal("p-1 as reviewer: 1 row"),
            Error::not_found("no role of p-1"),
            Error::invalid("p-1 is malformed"),
        ] {
            *t.authz.fails.lock().unwrap() = Some((method, e));
            assert_refused(candidates(&t, &id).await, Status::Unavailable, REVIEWERS_UNREADABLE);
        }
    }
}

#[tokio::test]
async fn an_unreadable_repository_row_is_unavailable_with_the_same_reason() {
    let Some(t) = ops(&USERS).await else { return };
    let id = repository(&t, "developer").await;
    let gone = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://nobody@127.0.0.1:1/none")
        .unwrap();
    gone.close().await;
    let user = user_over(&t.pool, gone, &t.authz);
    let answer = user.reviewer_candidates(as_user(ME), to_hex(&id)).await;
    assert_refused(answer, Status::Unavailable, REVIEWERS_UNREADABLE);
    assert!(reads(&t).is_empty(), "nothing is read after the failed row");
}

#[test]
fn the_answer_has_handles_and_the_mark_alone() {
    assert_eq!(
        serde_json::to_value(answer(&["zed#0002"], true)).unwrap(),
        serde_json::json!({"handles": ["zed#0002"], "more": true})
    );
}
