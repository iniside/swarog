//! The public project reads against the local Postgres and an in-memory authz double.

use opsapi::{Error, Status};
use trackerapi::{User, CREATE_PROJECT};

use crate::service::{MALFORMED_CURSOR, NEGATIVE_LIMIT, UNKNOWN_PROJECT};
use crate::test_support::{assert_refused, fixture, who, ALICE, BOB};

#[tokio::test]
async fn a_public_project_is_read_without_a_caller_and_without_authz() {
    let f = fixture().await;
    let created = f.create(ALICE, "SWG", true).await.unwrap();
    *f.authz.down.lock().unwrap() = Some(Error::unavailable("authz down"));
    let seen = f.projects.public_project(created.id.clone()).await.unwrap();
    assert_eq!((seen.id.as_str(), seen.key.as_str(), seen.public), (created.id.as_str(), "SWG", true));
    assert!(seen.actions.is_empty(), "the anonymous caller holds nothing");
}

#[tokio::test]
async fn a_private_or_pending_project_is_not_found_without_a_caller() {
    let f = fixture().await;
    let private = f.create(ALICE, "SWG", false).await.unwrap();
    assert_refused(f.projects.public_project(private.id.clone()).await, Status::NotFound, UNKNOWN_PROJECT);

    let public = f.create(ALICE, "PUB", true).await.unwrap();
    f.projects.public_project(public.id.clone()).await.unwrap();
    f.projects.set_visibility(who(ALICE), public.id.clone(), false, true).await.unwrap();
    assert_refused(f.projects.public_project(public.id).await, Status::NotFound, UNKNOWN_PROJECT);

    let pending = f.pending("EEE", true).await;
    assert_refused(f.projects.public_project(pending.id).await, Status::NotFound, UNKNOWN_PROJECT);
    let missing = "00000000-0000-4000-8000-000000000999".to_string();
    assert_refused(f.projects.public_project(missing).await, Status::NotFound, UNKNOWN_PROJECT);
    assert_refused(f.projects.public_project("not-a-uuid".into()).await, Status::NotFound, UNKNOWN_PROJECT);
}

#[tokio::test]
async fn public_projects_pages_only_the_granted_public_projects_by_key() {
    let f = fixture().await;
    f.authz.holds_globally(BOB, &[CREATE_PROJECT]);
    f.create(ALICE, "AAA", false).await.unwrap();
    f.create(ALICE, "BBB", true).await.unwrap();
    f.create(BOB, "CCC", true).await.unwrap();
    f.create(BOB, "DDD", false).await.unwrap();
    f.pending("EEE", true).await;
    f.create(ALICE, "FFF", true).await.unwrap();

    let mut seen = Vec::new();
    let mut cursor = String::new();
    loop {
        let page = f.projects.public_projects(cursor, 1).await.unwrap();
        assert!(page.projects.len() <= 1);
        assert!(page.projects.iter().all(|p| p.public && p.actions.is_empty()));
        seen.extend(page.projects.iter().map(|p| p.key.clone()));
        if page.next.is_empty() {
            break;
        }
        cursor = page.next;
    }
    assert_eq!(seen, ["BBB", "CCC", "FFF"]);

    let first = f.projects.public_projects(String::new(), 2).await.unwrap();
    assert_eq!(first.next, "CCC");
    let all = f.projects.public_projects(String::new(), 0).await.unwrap();
    assert_eq!(all.projects.len(), 3);
    assert!(all.next.is_empty());
}

#[tokio::test]
async fn public_projects_refuses_a_negative_limit_and_a_malformed_cursor() {
    let f = fixture().await;
    assert_refused(f.projects.public_projects(String::new(), -1).await, Status::Invalid, NEGATIVE_LIMIT);
    for cursor in ["swg", "A", &"A".repeat(300)] {
        assert_refused(f.projects.public_projects(cursor.to_string(), 0).await, Status::Invalid, MALFORMED_CURSOR);
    }
}
