//! `User::create` with a repository, against the local Postgres and the in-memory authz double's
//! lorehub kind.

use std::sync::atomic::Ordering;

use opsapi::{Error, Status};
use trackerapi::{Project, User, ADMIN, READ};

use crate::service::{
    LOREHUB_KIND_NOT_DECLARED, MALFORMED_REPOSITORY, MAY_NOT_LINK, PENDING_REPOSITORY, REPOSITORY_TAKEN,
};
use crate::test_support::{assert_refused, fixture, who, Fixture, ALICE, BOB, PROJECT_ACTIONS};

const REPO: &str = "0123456789abcdef0123456789abcdef";
const OTHER_REPO: &str = "fedcba9876543210fedcba9876543210";

async fn create(f: &Fixture, user: &str, key: &str, repository: &str) -> Result<Project, Error> {
    f.projects
        .create(
            who(user),
            key.into(),
            format!("{key} name"),
            String::new(),
            false,
            repository.into(),
        )
        .await
}

#[tokio::test]
async fn a_repository_admin_without_create_project_creates_and_links() {
    let f = fixture().await;
    f.authz
        .holds_lore_on(BOB, REPO, &[lorehubapi::READ_ACTION, lorehubapi::ADMIN_ACTION]);
    let created = create(&f, BOB, "SWG", REPO).await.unwrap();
    assert_eq!((created.key.as_str(), created.repository.as_str()), ("SWG", REPO));
    assert_eq!(created.actions, PROJECT_ACTIONS);
    let row = f.row("SWG").await.unwrap();
    assert_eq!(
        (row.granted, row.registered_by.as_str(), row.repository.as_str()),
        (true, BOB, REPO)
    );
    assert!(f.authz.held_on(BOB, &created.id).is_some());
    assert_eq!(
        f.projects.project_by_repository(who(BOB), REPO.into()).await.unwrap(),
        created
    );

    f.authz.holds_lore_on(BOB, OTHER_REPO, &[lorehubapi::OWNER_ACTION]);
    let owned = create(&f, BOB, "OWN", OTHER_REPO).await.unwrap();
    assert_eq!(
        owned.repository, OTHER_REPO,
        "owner on the repository creates as admin does"
    );
}

#[tokio::test]
async fn a_caller_without_admin_or_owner_on_the_repository_is_forbidden() {
    let f = fixture().await;
    f.authz.holds_lore_on(BOB, REPO, &[lorehubapi::READ_ACTION]);
    f.authz.holds_globally(BOB, &[READ, ADMIN]);
    assert_refused(create(&f, BOB, "SWG", REPO).await, Status::Forbidden, MAY_NOT_LINK);
    assert_refused(create(&f, ALICE, "SWG", REPO).await, Status::Forbidden, MAY_NOT_LINK);
    assert!(
        f.row("SWG").await.is_none(),
        "create-project does not stand in for the repository"
    );
}

#[tokio::test]
async fn a_malformed_repository_is_invalid_before_any_call() {
    let f = fixture().await;
    *f.authz.down.lock().unwrap() = Some(Error::unavailable("authz down"));
    for bad in [
        "abc",
        &"a".repeat(31),
        &"a".repeat(33),
        &"A".repeat(32),
        &"g".repeat(32),
    ] {
        assert_refused(
            create(&f, ALICE, "SWG", bad).await,
            Status::Invalid,
            MALFORMED_REPOSITORY,
        );
    }
    assert!(f.row("SWG").await.is_none());
}

#[tokio::test]
async fn an_undeclared_lorehub_kind_is_unavailable() {
    let f = fixture().await;
    f.authz.lore_undeclared.store(true, Ordering::SeqCst);
    assert_refused(
        create(&f, ALICE, "SWG", REPO).await,
        Status::Unavailable,
        LOREHUB_KIND_NOT_DECLARED,
    );
    assert!(f.row("SWG").await.is_none());
}

#[tokio::test]
async fn a_repository_another_project_links_is_taken_and_leaves_no_row() {
    let f = fixture().await;
    f.authz.holds_lore_on(ALICE, REPO, &[lorehubapi::ADMIN_ACTION]);
    f.authz.holds_lore_on(BOB, REPO, &[lorehubapi::ADMIN_ACTION]);
    create(&f, ALICE, "SWG", REPO).await.unwrap();
    assert_refused(create(&f, BOB, "TWO", REPO).await, Status::Conflict, REPOSITORY_TAKEN);
    assert!(
        f.row("TWO").await.is_none(),
        "the taken repository deletes the pending row"
    );
    assert_eq!(f.row("SWG").await.unwrap().repository, REPO);
}

#[tokio::test]
async fn a_retry_after_an_unanswered_grant_completes_with_the_repository() {
    let f = fixture().await;
    f.authz.holds_lore_on(BOB, REPO, &[lorehubapi::ADMIN_ACTION]);
    f.authz
        .grant_answers
        .lock()
        .unwrap()
        .push(Error::unavailable("authz down"));
    assert_refused(create(&f, BOB, "SWG", REPO).await, Status::Unavailable, "authz down");
    let pending = f
        .row("SWG")
        .await
        .expect("the unanswered grant may have landed, so the row stays");
    assert_eq!((pending.granted, pending.repository.as_str()), (false, REPO));
    assert!(
        f.projects.project_by_repository(who(BOB), REPO.into()).await.is_err(),
        "a pending project is not found"
    );

    let created = create(&f, BOB, "SWG", REPO).await.unwrap();
    assert_eq!(
        (created.id.as_str(), created.repository.as_str()),
        (pending.id.as_str(), REPO)
    );
    assert!(f.row("SWG").await.unwrap().granted);
    assert!(f.authz.held_on(BOB, &created.id).is_some());
}

#[tokio::test]
async fn a_retry_asking_for_another_repository_than_the_pending_row_is_conflict() {
    let f = fixture().await;
    f.authz.holds_lore_on(ALICE, REPO, &[lorehubapi::ADMIN_ACTION]);
    f.authz.holds_lore_on(ALICE, OTHER_REPO, &[lorehubapi::ADMIN_ACTION]);
    f.authz
        .grant_answers
        .lock()
        .unwrap()
        .push(Error::unavailable("authz down"));
    assert_refused(create(&f, ALICE, "SWG", REPO).await, Status::Unavailable, "authz down");
    let before = f.row("SWG").await.unwrap();
    for repository in [OTHER_REPO, ""] {
        let retried = f
            .projects
            .create(
                who(ALICE),
                "SWG".into(),
                "renamed".into(),
                "described".into(),
                true,
                repository.into(),
            )
            .await;
        assert_refused(retried, Status::Conflict, PENDING_REPOSITORY);
    }
    let row = f.row("SWG").await.unwrap();
    assert_eq!(
        (row.granted, row.repository.as_str()),
        (false, REPO),
        "the pending row keeps its repository"
    );
    assert_eq!(
        (row.name.as_str(), row.description.as_str(), row.public),
        (before.name.as_str(), before.description.as_str(), before.public),
        "a refused retry leaves the pending row's fields as they were"
    );

    let pending = f.pending("NEW", false).await;
    let created = create(&f, ALICE, "NEW", OTHER_REPO).await.unwrap();
    assert_eq!(
        (created.id.as_str(), created.repository.as_str()),
        (pending.id.as_str(), OTHER_REPO),
        "a pending row linking none takes one"
    );
}
