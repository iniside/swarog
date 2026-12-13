//! The links of pushed revisions (`commit_links.rs`), delivered as the bus does, against the local Postgres.

use bus::{AnyTx, Delivery};
use loreevents::PushedRevision;
use sqlx::PgPool;
use trackerapi::Item;

use crate::commit_links::{on_branch_created, on_branch_pushed};
use crate::purge::{on_user_deleted, sweep_tx};
use crate::test_support::{fixture, new_item, Fixture, ALICE};

const REPO: &str = "0123456789abcdef0123456789abcdef";
const OTHER_REPO: &str = "fedcba9876543210fedcba9876543210";
const BRANCH: &str = "11111111111111111111111111111111";
const SIG1: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SIG2: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

fn rev(signature: &str, message: &str) -> PushedRevision {
    PushedRevision { signature: signature.into(), message: message.into() }
}

fn pushed(repository: &str, revisions: Vec<PushedRevision>, truncated: bool, by: Option<&str>) -> loreevents::BranchPushed {
    loreevents::BranchPushed {
        repository: repository.into(),
        branch: BRANCH.into(),
        branch_name: "main".into(),
        previous_head: "c".repeat(64),
        head: revisions.first().map(|r| r.signature.clone()).unwrap_or_else(|| "d".repeat(64)),
        pushed_by: by.map(Into::into),
        revision_number: None,
        first_push: false,
        revisions,
        revisions_truncated: truncated,
        on_default_branch: true,
    }
}

async fn deliver_pushed(e: loreevents::BranchPushed) {
    let pool = pool().await;
    let mut tx = pool.begin().await.unwrap();
    on_branch_pushed(Delivery { event_id: "tracker-test", tx: AnyTx::new(&mut *tx) }, e).await.unwrap();
    tx.commit().await.unwrap();
}

/// A project `key` of ALICE linked to `repository` (none when empty), with `count` items.
async fn project(f: &Fixture, key: &str, repository: &str, count: usize) -> Vec<Item> {
    let id = f.create(ALICE, key, false).await.unwrap().id;
    if !repository.is_empty() {
        sqlx::query("UPDATE tracker.projects SET repository = $1 WHERE id = $2::uuid")
            .bind(repository)
            .bind(&id)
            .execute(&pool().await)
            .await
            .unwrap();
    }
    let mut items = Vec::new();
    for i in 0..count {
        let mut new = new_item(&id, &format!("{key} commit marmot {i}"));
        new.distinct_because = "a test item".into();
        items.push(f.create_item(ALICE, new).await.unwrap());
    }
    items
}

/// `(to_kind, to_id, source, source_ref, created_by)` of every implemented-by link of the item.
async fn commit_links(item: &Item) -> Vec<(String, String, String, Option<String>, Option<String>)> {
    sqlx::query_as(
        "SELECT to_kind, to_id, source, source_ref, created_by::text FROM tracker.links \
         WHERE from_kind = 'item' AND from_id = $1 AND kind = 'implemented-by' ORDER BY to_id",
    )
    .bind(&item.id)
    .fetch_all(&pool().await)
    .await
    .unwrap()
}

/// `(version, history rows with reason commit)` of the item.
async fn version_and_history(item: &Item) -> (i64, i64) {
    sqlx::query_as(
        "SELECT i.version, (SELECT count(*) FROM tracker.item_history h WHERE h.item_id = i.id AND h.reason = 'commit') \
         FROM tracker.items i WHERE i.id = $1::uuid",
    )
    .bind(&item.id)
    .fetch_one(&pool().await)
    .await
    .unwrap()
}

async fn all_links() -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM tracker.links").fetch_one(&pool().await).await.unwrap()
}

fn link(sig: &str, by: Option<&str>) -> (String, String, String, Option<String>, Option<String>) {
    ("lore-revision".into(), sig.into(), "commit".into(), Some(sig.into()), by.map(Into::into))
}

#[tokio::test]
async fn a_push_links_the_keys_its_revisions_name_and_a_redelivery_adds_nothing() {
    let f = fixture().await;
    let items = project(&f, "SWG", REPO, 2).await;
    let before: Vec<_> = futures::future::join_all(items.iter().map(version_and_history)).await;
    let event = pushed(REPO, vec![rev(SIG2, "fixes SWG-1 and SWG-2"), rev(SIG1, "SWG-1: first part")], false, Some(ALICE));
    deliver_pushed(event.clone()).await;
    assert_eq!(commit_links(&items[0]).await, vec![link(SIG1, Some(ALICE)), link(SIG2, Some(ALICE))]);
    assert_eq!(commit_links(&items[1]).await, vec![link(SIG2, Some(ALICE))]);
    let after: Vec<_> = futures::future::join_all(items.iter().map(version_and_history)).await;
    assert_eq!(after[0], (before[0].0 + 2, 2), "one bump and one history row per new edge");
    assert_eq!(after[1], (before[1].0 + 1, 1));
    let entry: (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT actor::text, changes #>> '{links,1,0,to}' FROM tracker.item_history WHERE item_id = $1::uuid AND reason = 'commit'",
    )
    .bind(&items[1].id)
    .fetch_one(&pool().await)
    .await
    .unwrap();
    assert_eq!(entry, (Some(ALICE.into()), Some(SIG2.into())));

    deliver_pushed(event).await;
    // A rewind carries revisions already seen, marked truncated.
    deliver_pushed(pushed(REPO, vec![rev(SIG2, "fixes SWG-1 and SWG-2")], true, Some(ALICE))).await;
    let again: Vec<_> = futures::future::join_all(items.iter().map(version_and_history)).await;
    assert_eq!(again, after, "a redelivery bumps nothing and writes no history");
    assert_eq!(all_links().await, 3);
}

#[tokio::test]
async fn an_unknown_key_or_another_projects_key_links_nothing() {
    let f = fixture().await;
    let items = project(&f, "SWG", REPO, 1).await;
    let other = project(&f, "OTH", OTHER_REPO, 1).await;
    let unlinked = project(&f, "FREE", "", 1).await;
    deliver_pushed(pushed(REPO, vec![rev(SIG1, "SWG-99, OTH-1 and FREE-1; xSWG-1 and SWG-1x")], false, Some(ALICE))).await;
    assert_eq!(all_links().await, 0);
    for item in [&items[0], &other[0], &unlinked[0]] {
        assert_eq!(version_and_history(item).await.1, 0);
    }
}

#[tokio::test]
async fn a_repository_with_no_project_and_an_empty_truncated_push_link_nothing() {
    let f = fixture().await;
    let items = project(&f, "SWG", REPO, 1).await;
    deliver_pushed(pushed(OTHER_REPO, vec![rev(SIG1, "fixes SWG-1")], false, Some(ALICE))).await;
    deliver_pushed(pushed(REPO, Vec::new(), true, Some(ALICE))).await;
    deliver_pushed(pushed(REPO, vec![rev("", "fixes SWG-1"), rev(&"e".repeat(129), "fixes SWG-1")], true, None)).await;
    assert_eq!(all_links().await, 0);
    assert_eq!(commit_links(&items[0]).await, vec![]);
}

#[tokio::test]
async fn a_created_branch_links_and_a_pusher_not_a_user_uuid_is_null() {
    let f = fixture().await;
    let items = project(&f, "SWG", REPO, 1).await;
    let pool = pool().await;
    let mut tx = pool.begin().await.unwrap();
    let event = loreevents::BranchCreated {
        repository: REPO.into(),
        branch: BRANCH.into(),
        branch_name: "feature".into(),
        head: SIG1.into(),
        pushed_by: Some("service-client".into()),
        seeded: false,
        revisions: vec![rev(SIG1, "SWG-1 started")],
        revisions_truncated: false,
        on_default_branch: false,
    };
    on_branch_created(Delivery { event_id: "tracker-test", tx: AnyTx::new(&mut *tx) }, event).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(commit_links(&items[0]).await, vec![link(SIG1, None)]);
}

#[tokio::test]
async fn the_user_purge_clears_a_commit_links_creator_and_a_purged_pusher_links_as_null() {
    let f = fixture().await;
    let items = project(&f, "SWG", REPO, 1).await;
    let pool = pool().await;
    deliver_pushed(pushed(REPO, vec![rev(SIG1, "fixes SWG-1")], false, Some(ALICE))).await;
    assert_eq!(commit_links(&items[0]).await, vec![link(SIG1, Some(ALICE))]);

    let mut tx = pool.begin().await.unwrap();
    let event = accountsevents::UserDeleted { user_id: ALICE.into(), handle: "Gone#0000".into() };
    on_user_deleted(Delivery { event_id: "tracker-test", tx: AnyTx::new(&mut *tx) }, event).await.unwrap();
    tx.commit().await.unwrap();
    deliver_pushed(pushed(REPO, vec![rev(SIG2, "more on SWG-1")], false, Some(ALICE))).await;
    assert_eq!(commit_links(&items[0]).await[1], link(SIG2, None), "a purged pusher is not written");

    let mut tx = pool.begin().await.unwrap();
    sweep_tx(&mut tx, 1000).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(commit_links(&items[0]).await, vec![link(SIG1, None), link(SIG2, None)]);
}
