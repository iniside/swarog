//! `Items::set_document_status` against the local Postgres, the in-memory authz and the in-memory directory: the
//! compare-and-set, its history row, the reads that show the last change, and the refusals.

use opsapi::{Error, Status};
use sqlx::PgPool;
use trackerapi::{DocumentStatusChange, Items, CONTRIBUTOR_ROLE, DOC_STATUSES, VIEWER_ROLE};

use crate::document_reads::UNKNOWN_DOCUMENT;
use crate::document_status::SAME_STATUS;
use crate::items::MAY_NOT_WRITE;
use crate::service::UNKNOWN_PROJECT;
use crate::test_support::{assert_refused, fixture, plan_body, who, Fixture, ALICE, BOB, CAROL};

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

fn items(f: &Fixture) -> &dyn Items {
    &f.projects
}

/// A granted project of ALICE keyed `SWG` (public when `public`) in which BOB contributes, holding the document
/// `a-plan` at version 1; its id.
async fn project(f: &Fixture, public: bool) -> String {
    let id = f.create(ALICE, "SWG", public).await.unwrap().id;
    f.authz.grants(BOB, &id, CONTRIBUTOR_ROLE);
    let none = String::new;
    let (body, steps, sections) = plan_body("A plan", "", "", "body", &[]);
    items(f)
        .sync_document(who(ALICE), id.clone(), "a-plan".into(), "plan".into(), "draft".into(), "A plan".into(), body, steps, 0, none(), none(), none(), none(), sections)
        .await
        .unwrap();
    id
}

async fn set(f: &Fixture, user: &str, project: &str, slug: &str, from: &str, to: &str) -> Result<DocumentStatusChange, Error> {
    items(f).set_document_status(who(user), project.into(), slug.into(), from.into(), to.into(), String::new(), "m".into()).await
}

/// `(status, version, revisions, status changes)` of `a-plan`.
async fn stored(pool: &PgPool, project: &str) -> (String, i64, i64, i64) {
    sqlx::query_as(
        "SELECT d.status, d.version, \
                (SELECT count(*) FROM tracker.document_revisions r WHERE r.document_id = d.id), \
                (SELECT count(*) FROM tracker.document_status_changes c WHERE c.document_id = d.id) \
         FROM tracker.documents d WHERE d.project_id = $1::uuid AND d.slug = 'a-plan'",
    )
    .bind(project)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn a_set_writes_the_status_and_one_history_row_and_leaves_version_and_revisions_alone() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f, true).await;
    let before = stored(&pool, &swg).await;
    assert_eq!(before.0, "draft");
    assert_eq!(before.3, 0);
    let got = items(&f).get_document(who(BOB), "SWG".into(), "a-plan".into()).await.unwrap();
    assert_eq!(got.document.status_change, None, "no change before the first set");

    let made = set(&f, BOB, "SWG", "a-plan", "draft", "waiting for approval").await.unwrap();
    assert_eq!((made.from_status.as_str(), made.status.as_str()), ("draft", "waiting for approval"));
    assert_eq!((made.changed_by.as_str(), made.on_behalf_of.as_str(), made.model.as_str()), ("Bob#0002", "", "m"));
    assert_eq!(stored(&pool, &swg).await, ("waiting for approval".into(), before.1, before.2, 1));
    let row: (String, String, Option<String>, Option<String>, String) = sqlx::query_as(
        "SELECT from_status, to_status, actor::text, on_behalf_of::text, model FROM tracker.document_status_changes",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row, ("draft".into(), "waiting for approval".into(), Some(BOB.into()), None, "m".into()));

    let second = set(&f, ALICE, "SWG", "a-plan", "waiting for approval", "in progress").await.unwrap();
    assert_eq!(stored(&pool, &swg).await, ("in progress".into(), before.1, before.2, 2));
    let got = items(&f).get_document(who(BOB), "SWG".into(), "a-plan".into()).await.unwrap();
    assert_eq!(got.document.status, "in progress");
    assert_eq!(got.document.status_change, Some(second.clone()), "get answers the newest change");
    let public = items(&f).public_document("SWG".into(), "a-plan".into()).await.unwrap();
    assert_eq!(public.document.status_change, Some(second), "the public get answers it too");
}

#[tokio::test]
async fn a_different_from_status_is_a_conflict_naming_the_stored_status_with_no_write() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f, false).await;
    let before = stored(&pool, &swg).await;
    assert_refused(set(&f, BOB, "SWG", "a-plan", "in progress", "done").await, Status::Conflict, "from_status: the document is draft");
    assert_eq!(stored(&pool, &swg).await, before, "nothing is written");
}

#[tokio::test]
async fn a_caller_without_write_or_who_cannot_read_the_project_is_refused_and_a_missing_document_is_not_found() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f, false).await;
    let before = stored(&pool, &swg).await;
    f.authz.grants(CAROL, &swg, VIEWER_ROLE);
    assert_refused(set(&f, CAROL, "SWG", "a-plan", "draft", "done").await, Status::Forbidden, MAY_NOT_WRITE);
    let other = f.create(ALICE, "OTH", false).await.unwrap().id;
    assert_refused(set(&f, BOB, &other, "a-plan", "draft", "done").await, Status::NotFound, UNKNOWN_PROJECT);
    assert_refused(set(&f, BOB, "SWG", "no-plan", "draft", "done").await, Status::NotFound, UNKNOWN_DOCUMENT);
    assert_eq!(stored(&pool, &swg).await, before, "nothing is written");
}

#[tokio::test]
async fn an_unknown_or_unchanged_status_is_invalid_before_any_io() {
    let f = fixture().await;
    let named = format!("status: one of {}", DOC_STATUSES.join(", "));
    // NOPE names no project: the refusal comes before the project is read.
    assert_refused(set(&f, BOB, "NOPE", "a-plan", "draft", "finished").await, Status::Invalid, &named);
    assert_refused(
        set(&f, BOB, "NOPE", "a-plan", "Draft", "done").await,
        Status::Invalid,
        &format!("from_status: one of {}", DOC_STATUSES.join(", ")),
    );
    assert_refused(set(&f, BOB, "NOPE", "a-plan", "done", "done").await, Status::Invalid, SAME_STATUS);
}
