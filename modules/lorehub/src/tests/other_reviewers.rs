//! `Revisions::others_may_review` over the local Postgres and the member ops' authz double, whose `holders` lists no
//! global role, as authz's does not. authz's own tests pin its pages.

use super::members::{ops, Ops};
use super::user::{assert_refused, insert_named};
use super::*;
use crate::catalog::REPO_CREATOR_ROLE;
use crate::other_reviewers::MAX_PAGES;
use crate::revisions::{LorehubRevisions, PublicAccess};
use crate::service::READ;
use crate::store::Store;
use authzapi::{CREATOR_ROLE, MAX_PAGE_LIMIT};
use lorehubapi::reasons::{MALFORMED_USER, UNKNOWN_REPOSITORY};
use lorehubapi::{Revisions, MAX_USER_ID_BYTES};

const ME: &str = "p-me";

fn revisions(t: &Ops) -> LorehubRevisions {
    let revisions = LorehubRevisions::default();
    let access = PublicAccess {
        store: Store::new(t.pool.clone()),
        query: t.authz.clone(),
        public_client: None,
    };
    revisions.wire_access(access).unwrap();
    revisions
}

async fn others(t: &Ops, id: &RepositoryId) -> Result<bool, Error> {
    revisions(t).others_may_review(to_hex(id), ME.into()).await
}

/// A granted repository `ME` created.
async fn mine(t: &Ops) -> RepositoryId {
    let id = fresh_id(&t.pool).await;
    insert_named(&t.rows, &id, "games/alone").await;
    t.authz.grant_on(ME, &id, CREATOR_ROLE);
    id
}

#[tokio::test]
async fn a_user_is_alone_beside_readers_clients_and_the_members_of_other_repositories() {
    let Some(t) = ops(&[]).await else { return };
    let id = mine(&t).await;
    assert!(!others(&t, &id).await.unwrap(), "nobody else at all");
    t.authz.role("auditor", &[READ, "admin", "presign"]);
    t.authz.grant_globally(ME, "admin");
    t.authz.grant_on("p-reader", &id, "viewer");
    t.authz.grant_on("p-auditor", &id, "auditor");
    t.authz.grant_globally("p-creator", REPO_CREATOR_ROLE);
    t.authz.grant_on("client c_tool", &id, "developer");
    t.authz.grant_globally("client c_bridge", "admin");
    let elsewhere = mine(&t).await;
    t.authz.grant_on("p-elsewhere", &elsewhere, "developer");
    assert!(!others(&t, &id).await.unwrap(), "none of them may review here");
    assert!(others(&t, &elsewhere).await.unwrap());
    let shouted = revisions(&t).others_may_review(to_hex(&id), ME.to_uppercase()).await;
    assert!(!shouted.unwrap(), "the case of a user id does not matter");
}

/// An agent is a user with grants of its own, so it is in the lists as any other.
#[tokio::test]
async fn whoever_holds_write_or_review_there_or_globally_is_somebody_else() {
    let Some(t) = ops(&[]).await else { return };
    t.authz.role("approver", &["review"]);
    t.authz.role("pusher", &["write"]);
    for role in [
        CREATOR_ROLE,
        "admin",
        "lead",
        "developer",
        "reviewer",
        "approver",
        "pusher",
    ] {
        let id = mine(&t).await;
        t.authz.grant_on("p-agent", &id, role);
        assert!(others(&t, &id).await.unwrap(), "{role} on the repository");
    }
    let id = mine(&t).await;
    for role in ["admin", "lead", "developer", "reviewer", "approver", "pusher"] {
        t.authz.grant_globally("p-global", role);
        assert!(others(&t, &id).await.unwrap(), "{role} globally");
    }
    t.authz.grant_globally("p-global", "viewer");
    assert!(!others(&t, &id).await.unwrap());
    // A role the list of roles does not hold yet.
    t.authz.grant_on("p-new", &id, "brand-new");
    assert!(others(&t, &id).await.unwrap(), "an unknown role");
}

#[tokio::test]
async fn a_failed_read_is_an_error_and_an_unfinished_one_counts_as_somebody() {
    let Some(t) = ops(&[]).await else { return };
    let id = mine(&t).await;
    for method in ["roles", "holders", "holders_of_kind"] {
        *t.authz.fails.lock().unwrap() = Some((method, Error::unavailable("authz down")));
        assert_refused(others(&t, &id).await, Status::Unavailable, "authz down");
    }
    *t.authz.fails.lock().unwrap() = None;

    // The last page that is read ends the list, then the list goes on by one.
    let limit = MAX_PAGES * MAX_PAGE_LIMIT as usize;
    for n in 1..limit {
        t.authz.grant_on(&format!("a-{n:05}"), &id, "viewer");
    }
    assert!(!others(&t, &id).await.unwrap(), "{limit} holders are read whole");
    t.authz.grant_on("a-00000", &id, "viewer");
    assert!(others(&t, &id).await.unwrap(), "the repository's holders are cut");

    let quiet = mine(&t).await;
    assert!(others(&t, &quiet).await.unwrap(), "the kind's holders are cut");
}

#[tokio::test]
async fn an_unregistered_repository_and_a_malformed_field_are_refused() {
    let Some(t) = ops(&[]).await else { return };
    let (unknown, pending) = (fresh_id(&t.pool).await, fresh_id(&t.pool).await);
    t.rows.insert(&pending, "games/pending", false).await;
    for id in [&unknown, &pending] {
        assert_refused(others(&t, id).await, Status::NotFound, UNKNOWN_REPOSITORY);
    }
    let asked = revisions(&t);
    let malformed = asked.others_may_review("7".repeat(31), ME.into()).await;
    assert_eq!(malformed.unwrap_err().status, Status::Invalid);
    for user in [String::new(), "u".repeat(MAX_USER_ID_BYTES + 1)] {
        let refused = asked.others_may_review(to_hex(&unknown), user).await;
        assert_refused(refused, Status::Invalid, MALFORMED_USER);
    }
}
