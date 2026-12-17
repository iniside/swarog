//! `User::set_repository`: the link of a project to a Lore repository, against the local
//! Postgres and the in-memory authz double's lorehub kind.

use bus::{AnyTx, Delivery};
use opsapi::{Error, Status};
use trackerapi::{User, VIEWER_ROLE};

use crate::repository::on_repository_changed;
use crate::service::{
    LOREHUB_KIND_NOT_DECLARED, MALFORMED_REPOSITORY, MALFORMED_SHOWN_REPOSITORY, MAY_NOT_ADMINISTER, MAY_NOT_LINK,
    REPOSITORY_CHANGED, REPOSITORY_TAKEN, REPOSITORY_UNCHANGED,
};
use crate::test_support::{assert_refused, fixture, who, Fixture, ALICE, BOB};

const REPO: &str = "0123456789abcdef0123456789abcdef";
const OTHER_REPO: &str = "fedcba9876543210fedcba9876543210";

async fn linked(f: &Fixture, id: &str) -> String {
    f.projects.get(who(ALICE), id.to_string()).await.unwrap().repository
}

async fn set(f: &Fixture, user: &str, id: &str, repository: &str, shown: &str) -> Result<(), Error> {
    f.projects
        .set_repository(who(user), id.to_string(), repository.to_string(), shown.to_string())
        .await
}

#[tokio::test]
async fn an_admin_on_both_links_and_unlinks() {
    let f = fixture().await;
    let id = f.create(ALICE, "SWG", false).await.unwrap().id;
    assert_eq!(linked(&f, &id).await, "", "a new project links nothing");
    f.authz
        .holds_lore_on(ALICE, REPO, &[lorehubapi::READ_ACTION, lorehubapi::ADMIN_ACTION]);
    set(&f, ALICE, &id, REPO, "").await.unwrap();
    assert_eq!(linked(&f, &id).await, REPO);
    let page = f.projects.list(who(ALICE), String::new(), 0).await.unwrap();
    assert_eq!(page.projects[0].repository, REPO, "the list reads the link too");

    f.authz.lore_on.lock().unwrap().clear();
    f.authz.holds_lore_on(ALICE, OTHER_REPO, &[lorehubapi::OWNER_ACTION]);
    set(&f, ALICE, &id, OTHER_REPO, REPO).await.unwrap();
    assert_eq!(
        linked(&f, &id).await,
        OTHER_REPO,
        "owner on the resource links as admin does"
    );

    f.authz.lore_on.lock().unwrap().clear();
    set(&f, ALICE, &id, "", OTHER_REPO).await.unwrap();
    assert_eq!(linked(&f, &id).await, "", "an unlink needs no lorehub action");
    assert!(f.row("SWG").await.unwrap().repository.is_empty());
}

#[tokio::test]
async fn the_public_reads_hide_the_link_and_a_signed_in_read_keeps_it() {
    let f = fixture().await;
    let id = f.create(ALICE, "SWG", true).await.unwrap().id;
    f.authz.holds_lore_on(ALICE, REPO, &[lorehubapi::ADMIN_ACTION]);
    set(&f, ALICE, &id, REPO, "").await.unwrap();
    assert_eq!(linked(&f, &id).await, REPO, "a signed-in read shows the link");
    let seen = f.projects.public_project(id.clone()).await.unwrap();
    assert_eq!(seen.repository, "", "the public read hides the link");
    let page = f.projects.public_projects(String::new(), 0).await.unwrap();
    assert_eq!(page.projects.len(), 1);
    assert_eq!(page.projects[0].repository, "", "the public list hides the link");
}

#[tokio::test]
async fn a_global_lore_admin_or_owner_links_any_repository() {
    let f = fixture().await;
    let id = f.create(ALICE, "SWG", false).await.unwrap().id;
    f.authz
        .lore_global
        .lock()
        .unwrap()
        .insert(ALICE.into(), vec![lorehubapi::OWNER_ACTION.into()]);
    set(&f, ALICE, &id, REPO, "").await.unwrap();
    assert_eq!(linked(&f, &id).await, REPO);
}

#[tokio::test]
async fn a_link_needs_lore_admin_or_owner_on_the_repository() {
    let f = fixture().await;
    let id = f.create(ALICE, "SWG", false).await.unwrap().id;
    f.authz.holds_lore_on(ALICE, REPO, &[lorehubapi::READ_ACTION, "write"]);
    f.authz.holds_lore_on(ALICE, OTHER_REPO, &[lorehubapi::ADMIN_ACTION]);
    assert_refused(set(&f, ALICE, &id, REPO, "").await, Status::Forbidden, MAY_NOT_LINK);
    assert_eq!(linked(&f, &id).await, "");

    f.authz.grants(BOB, &id, VIEWER_ROLE);
    f.authz.holds_lore_on(BOB, REPO, &[lorehubapi::OWNER_ACTION]);
    assert_refused(set(&f, BOB, &id, REPO, "").await, Status::Forbidden, MAY_NOT_ADMINISTER);
    assert_eq!(linked(&f, &id).await, "");
}

#[tokio::test]
async fn a_repository_links_one_project() {
    let f = fixture().await;
    let first = f.create(ALICE, "SWG", false).await.unwrap().id;
    let second = f.create(ALICE, "OTHER", false).await.unwrap().id;
    f.authz.holds_lore_on(ALICE, REPO, &[lorehubapi::ADMIN_ACTION]);
    set(&f, ALICE, &first, REPO, "").await.unwrap();
    assert_refused(
        set(&f, ALICE, &second, REPO, "").await,
        Status::Conflict,
        REPOSITORY_TAKEN,
    );
    assert_eq!(linked(&f, &second).await, "");
    set(&f, ALICE, &first, "", REPO).await.unwrap();
    set(&f, ALICE, &second, REPO, "").await.unwrap();
    assert_eq!(linked(&f, &second).await, REPO, "an unlinked repository is free again");
}

#[tokio::test]
async fn a_stale_or_unchanged_form_writes_nothing() {
    let f = fixture().await;
    let id = f.create(ALICE, "SWG", false).await.unwrap().id;
    f.authz.holds_lore_on(ALICE, REPO, &[lorehubapi::ADMIN_ACTION]);
    f.authz.holds_lore_on(ALICE, OTHER_REPO, &[lorehubapi::ADMIN_ACTION]);
    assert_refused(
        set(&f, ALICE, &id, REPO, OTHER_REPO).await,
        Status::Conflict,
        REPOSITORY_CHANGED,
    );
    set(&f, ALICE, &id, REPO, "").await.unwrap();
    assert_refused(
        set(&f, ALICE, &id, OTHER_REPO, "").await,
        Status::Conflict,
        REPOSITORY_CHANGED,
    );
    assert_refused(
        set(&f, ALICE, &id, "", OTHER_REPO).await,
        Status::Conflict,
        REPOSITORY_CHANGED,
    );
    assert_refused(
        set(&f, ALICE, &id, REPO, REPO).await,
        Status::Invalid,
        REPOSITORY_UNCHANGED,
    );
    assert_refused(set(&f, ALICE, &id, "", "").await, Status::Invalid, REPOSITORY_UNCHANGED);
    assert_eq!(linked(&f, &id).await, REPO);
}

#[tokio::test]
async fn a_malformed_id_is_invalid_before_any_authz_call() {
    let f = fixture().await;
    let id = f.create(ALICE, "SWG", false).await.unwrap().id;
    *f.authz.down.lock().unwrap() = Some(Error::unavailable("authz down"));
    let upper = REPO.to_uppercase();
    let short = &REPO[1..];
    let long = format!("{REPO}0");
    let uuid = "01234567-89ab-cdef-0123-456789abcdef";
    for malformed in [upper.as_str(), short, long.as_str(), uuid, " "] {
        assert_refused(
            set(&f, ALICE, &id, malformed, "").await,
            Status::Invalid,
            MALFORMED_REPOSITORY,
        );
        assert_refused(
            set(&f, ALICE, &id, "", malformed).await,
            Status::Invalid,
            MALFORMED_SHOWN_REPOSITORY,
        );
    }
}

#[tokio::test]
async fn a_link_without_the_lore_kind_is_unavailable_and_an_unlink_still_works() {
    let f = fixture().await;
    let id = f.create(ALICE, "SWG", false).await.unwrap().id;
    f.authz.holds_lore_on(ALICE, REPO, &[lorehubapi::ADMIN_ACTION]);
    set(&f, ALICE, &id, REPO, "").await.unwrap();
    f.authz.lore_undeclared.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_refused(
        set(&f, ALICE, &id, OTHER_REPO, REPO).await,
        Status::Unavailable,
        LOREHUB_KIND_NOT_DECLARED,
    );
    assert_eq!(linked(&f, &id).await, REPO);
    set(&f, ALICE, &id, "", REPO).await.unwrap();
    assert_eq!(linked(&f, &id).await, "");
}

async fn changed(repository: &str, change: &str) {
    let pool = testdb::test_pool().await.expect("live Postgres required");
    let mut tx = pool.begin().await.unwrap();
    let event = lorehubevents::RepositoryChanged {
        repository: repository.into(),
        name: "game".into(),
        change: change.into(),
        by: ALICE.into(),
    };
    on_repository_changed(
        Delivery {
            event_id: "tracker-test",
            tx: AnyTx::new(&mut *tx),
        },
        event,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn an_unregister_unlinks_only_its_repository_and_a_repeat_is_a_no_op() {
    let f = fixture().await;
    let first = f.create(ALICE, "SWG", false).await.unwrap().id;
    let second = f.create(ALICE, "OTHER", false).await.unwrap().id;
    f.authz.holds_lore_on(ALICE, REPO, &[lorehubapi::ADMIN_ACTION]);
    f.authz.holds_lore_on(ALICE, OTHER_REPO, &[lorehubapi::ADMIN_ACTION]);
    set(&f, ALICE, &first, REPO, "").await.unwrap();
    set(&f, ALICE, &second, OTHER_REPO, "").await.unwrap();

    changed(REPO, lorehubevents::CHANGE_UNREGISTERED).await;
    assert_eq!(linked(&f, &first).await, "");
    assert_eq!(linked(&f, &second).await, OTHER_REPO, "another repository's link stays");
    changed(REPO, lorehubevents::CHANGE_UNREGISTERED).await;
    assert_eq!(linked(&f, &first).await, "");

    changed(REPO, lorehubevents::CHANGE_REGISTERED).await;
    assert_eq!(
        linked(&f, &first).await,
        "",
        "a re-registered repository stays unlinked"
    );
    set(&f, ALICE, &second, REPO, OTHER_REPO).await.unwrap();
    assert_eq!(linked(&f, &second).await, REPO, "the unlinked repository is free again");
}

#[tokio::test]
async fn a_register_a_rename_or_an_unknown_change_keeps_the_link() {
    let f = fixture().await;
    let id = f.create(ALICE, "SWG", false).await.unwrap().id;
    f.authz.holds_lore_on(ALICE, REPO, &[lorehubapi::ADMIN_ACTION]);
    set(&f, ALICE, &id, REPO, "").await.unwrap();
    for change in [
        lorehubevents::CHANGE_REGISTERED,
        lorehubevents::CHANGE_RENAMED,
        "archived",
    ] {
        changed(REPO, change).await;
        assert_eq!(linked(&f, &id).await, REPO, "{change}");
    }
}
