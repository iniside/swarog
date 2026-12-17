//! The links and closes of merge requests (`review_links.rs`), delivered as the bus does, against the local
//! Postgres.

use std::sync::Arc;

use bus::{AnyTx, Delivery};
use lorehubevents::PushedRevision;
use sqlx::PgPool;
use trackerapi::Item;

use crate::commit_links::on_branch_pushed;
use crate::review_links::{on_merged, on_opened, on_updated};
use crate::test_support::{fixture, new_item, FakeAuthz, Fixture, ALICE, BOB};

const REPO: &str = "0123456789abcdef0123456789abcdef";
const BRANCH: &str = "22222222222222222222222222222222";
const MAIN: &str = "33333333333333333333333333333333";
const MR: &str = "4a4a4a4a-4a4a-4a4a-4a4a-4a4a4a4a4a4a";
const SIG1: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

/// `(to_kind, to_id, source, source_ref, created_by)` of a link.
type Link = (String, String, String, Option<String>, Option<String>);

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

/// A project `key` of ALICE linked to REPO, with `count` items.
async fn project(f: &Fixture, key: &str, count: usize) -> Vec<Item> {
    let id = f.create(ALICE, key, false).await.unwrap().id;
    sqlx::query("UPDATE tracker.projects SET repository = $1 WHERE id = $2::uuid")
        .bind(REPO)
        .bind(&id)
        .execute(&pool().await)
        .await
        .unwrap();
    let mut items = Vec::new();
    for i in 0..count {
        let mut new = new_item(&id, &format!("{key} review otter {i}"));
        new.distinct_because = "a test item".into();
        items.push(f.create_item(ALICE, new).await.unwrap());
    }
    items
}

fn opened(title: &str, description: &str) -> reviewevents::Opened {
    reviewevents::Opened {
        merge_request_id: MR.into(),
        repository: REPO.into(),
        number: 1,
        source_branch: BRANCH.into(),
        target_branch: MAIN.into(),
        title: title.into(),
        description: description.into(),
        author_id: ALICE.into(),
        author_handle: "alice#0001".into(),
        draft: 0,
        reviewer_ids: vec![],
    }
}

fn edited(title: &str, description: &str, actor: &str) -> reviewevents::Updated {
    reviewevents::Updated {
        merge_request_id: MR.into(),
        change: reviewevents::Change::Edited,
        repository: REPO.into(),
        number: 1,
        title: title.into(),
        description: description.into(),
        author_id: ALICE.into(),
        actor_id: actor.into(),
        actor_handle: "someone#0001".into(),
        draft: 0,
        reviewer_ids: vec![],
        added_reviewer_ids: vec![],
    }
}

fn merged(title: &str, description: &str, by: Option<&str>) -> reviewevents::Merged {
    reviewevents::Merged {
        merge_request_id: MR.into(),
        repository: REPO.into(),
        number: 1,
        title: title.into(),
        description: description.into(),
        author_id: ALICE.into(),
        source_branch: BRANCH.into(),
        target_branch: MAIN.into(),
        source_head: "c".repeat(64),
        target_head: "d".repeat(64),
        merged_by_id: by.map(Into::into),
        merged_by_handle: String::new(),
        into_default_branch: true,
        merge_revision: String::new(),
    }
}

/// A push of `message` as SIG1 to the work branch BRANCH, by ALICE.
fn work_push(message: &str) -> lorehubevents::BranchPushed {
    lorehubevents::BranchPushed {
        repository: REPO.into(),
        branch: BRANCH.into(),
        branch_name: "feature".into(),
        previous_head: "c".repeat(64),
        head: SIG1.into(),
        pushed_by: Some(ALICE.into()),
        revision_number: None,
        first_push: false,
        revisions: vec![PushedRevision {
            signature: SIG1.into(),
            message: message.into(),
            ..PushedRevision::default()
        }],
        revisions_truncated: false,
        on_default_branch: false,
    }
}

macro_rules! deliver {
    ($handler:expr) => {{
        let pool = pool().await;
        let mut tx = pool.begin().await.unwrap();
        let answer = $handler(Delivery {
            event_id: "tracker-test",
            tx: AnyTx::new(&mut *tx),
        })
        .await;
        if answer.is_ok() {
            tx.commit().await.unwrap();
        }
        answer
    }};
}

async fn deliver_opened(e: reviewevents::Opened) {
    deliver!(|d| on_opened(d, e)).unwrap();
}

async fn deliver_updated(e: reviewevents::Updated) {
    deliver!(|d| on_updated(d, e)).unwrap();
}

async fn deliver_merged(authz: Arc<FakeAuthz>, e: reviewevents::Merged) -> Result<(), bus::Error> {
    deliver!(|d| on_merged(authz, d, e))
}

async fn deliver_work_push(authz: Arc<FakeAuthz>, e: lorehubevents::BranchPushed) {
    deliver!(|d| on_branch_pushed(authz, d, e)).unwrap();
}

/// `(to_kind, to_id, source, source_ref, created_by)` of every implemented-by link of the item.
async fn links(item: &Item) -> Vec<Link> {
    sqlx::query_as(
        "SELECT to_kind, to_id, source, source_ref, created_by::text FROM tracker.links \
         WHERE from_kind = 'item' AND from_id = $1 AND kind = 'implemented-by' ORDER BY to_kind, to_id",
    )
    .bind(&item.id)
    .fetch_all(&pool().await)
    .await
    .unwrap()
}

fn review_link(by: &str) -> Link {
    (
        "lore-review".into(),
        MR.into(),
        "review".into(),
        Some(MR.into()),
        Some(by.into()),
    )
}

/// `(state, intents, applied intents)` of the item.
async fn closed(item: &Item) -> (String, i64, i64) {
    sqlx::query_as(
        "SELECT i.state, (SELECT count(*) FROM tracker.close_intents c WHERE c.item_id = i.id), \
         (SELECT count(*) FROM tracker.close_intents c WHERE c.item_id = i.id AND c.applied_at IS NOT NULL) \
         FROM tracker.items i WHERE i.id = $1::uuid",
    )
    .bind(&item.id)
    .fetch_one(&pool().await)
    .await
    .unwrap()
}

/// `(actor, source_ref)` of each review-close history row of the item.
async fn review_closes(item: &Item) -> Vec<(Option<String>, Option<String>)> {
    sqlx::query_as(
        "SELECT actor::text, changes #>> '{source_ref,1}' FROM tracker.item_history \
         WHERE item_id = $1::uuid AND reason = 'review-close' ORDER BY version",
    )
    .bind(&item.id)
    .fetch_all(&pool().await)
    .await
    .unwrap()
}

async fn reopen(item: &Item) {
    sqlx::query("UPDATE tracker.items SET state = 'open' WHERE id = $1::uuid")
        .bind(&item.id)
        .execute(&pool().await)
        .await
        .unwrap();
}

#[tokio::test]
async fn an_opened_merge_request_links_and_an_edit_adds_and_never_removes() {
    let f = fixture().await;
    let items = project(&f, "SWG", 3).await;
    deliver_opened(opened("Otters for SWG-1", "and nothing else")).await;
    assert_eq!(links(&items[0]).await, vec![review_link(ALICE)]);
    assert_eq!(links(&items[1]).await, vec![]);
    let history: i64 =
        sqlx::query_scalar("SELECT count(*) FROM tracker.item_history WHERE item_id = $1::uuid AND reason = 'review'")
            .bind(&items[0].id)
            .fetch_one(&pool().await)
            .await
            .unwrap();
    assert_eq!(history, 1);

    // The edit drops SWG-1 and names SWG-2: SWG-2 links as the editor, SWG-1 keeps its link.
    deliver_updated(edited("Otters", "now for SWG-2 and NOPE-1", BOB)).await;
    assert_eq!(links(&items[0]).await, vec![review_link(ALICE)]);
    assert_eq!(links(&items[1]).await, vec![review_link(BOB)]);
    // A redelivery adds nothing and opens no intent: an open or edit never closes.
    deliver_updated(edited("Otters, fixes SWG-3", "now for SWG-2", BOB)).await;
    assert_eq!(links(&items[1]).await, vec![review_link(BOB)]);
    assert_eq!(closed(&items[2]).await, ("open".into(), 0, 0));
}

#[tokio::test]
async fn a_work_branch_fix_then_a_writers_merge_closes_once() {
    let f = fixture().await;
    let items = project(&f, "SWG", 2).await;
    deliver_work_push(f.authz.clone(), work_push("fixes SWG-1")).await;
    assert_eq!(
        closed(&items[0]).await,
        ("open".into(), 1, 0),
        "a work branch only records"
    );

    let event = merged("Otters", "Resolves: SWG-2", Some(ALICE));
    deliver_merged(f.authz.clone(), event.clone()).await.unwrap();
    assert_eq!(
        closed(&items[0]).await,
        ("done".into(), 1, 1),
        "the branch's commit intent closes"
    );
    assert_eq!(
        closed(&items[1]).await,
        ("done".into(), 1, 1),
        "the description's keyword closes"
    );
    assert_eq!(
        review_closes(&items[0]).await,
        vec![(Some(ALICE.into()), Some(SIG1.into()))]
    );
    assert_eq!(
        review_closes(&items[1]).await,
        vec![(Some(ALICE.into()), Some(MR.into()))]
    );
    assert_eq!(links(&items[1]).await, vec![review_link(ALICE)]);

    // A human reopens; the redelivered merge closes nothing again.
    reopen(&items[0]).await;
    reopen(&items[1]).await;
    deliver_merged(f.authz.clone(), event).await.unwrap();
    assert_eq!(closed(&items[0]).await, ("open".into(), 1, 1));
    assert_eq!(closed(&items[1]).await, ("open".into(), 1, 1));
    assert_eq!(review_closes(&items[1]).await.len(), 1);
}

#[tokio::test]
async fn a_merge_with_no_merger_or_by_a_reader_only_links_and_records() {
    let f = fixture().await;
    let items = project(&f, "SWG", 2).await;
    let project_id = f.row("SWG").await.unwrap().id;
    f.authz.grants(BOB, &project_id, trackerapi::VIEWER_ROLE);
    deliver_work_push(f.authz.clone(), work_push("fixes SWG-1")).await;
    deliver_merged(f.authz.clone(), merged("fixes SWG-2", "", None))
        .await
        .unwrap();
    assert_eq!(closed(&items[0]).await, ("open".into(), 1, 0));
    assert_eq!(closed(&items[1]).await, ("open".into(), 1, 0));
    let unlinked = (
        String::from("lore-review"),
        MR.to_string(),
        String::from("review"),
        Some(MR.to_string()),
        None,
    );
    assert_eq!(links(&items[1]).await, vec![unlinked]);

    deliver_merged(f.authz.clone(), merged("fixes SWG-2", "", Some(BOB)))
        .await
        .unwrap();
    assert_eq!(
        closed(&items[0]).await,
        ("open".into(), 1, 0),
        "a reader closes nothing"
    );
    assert_eq!(closed(&items[1]).await, ("open".into(), 1, 0));

    // A writer's merge of the same request applies the intents waiting on the branch.
    deliver_merged(f.authz.clone(), merged("fixes SWG-2", "", Some(ALICE)))
        .await
        .unwrap();
    assert_eq!(closed(&items[0]).await, ("done".into(), 1, 1));
    assert_eq!(closed(&items[1]).await, ("done".into(), 1, 1));
}

#[tokio::test]
async fn a_merge_closes_only_its_own_branch_and_authz_down_commits_nothing() {
    let f = fixture().await;
    let items = project(&f, "SWG", 1).await;
    deliver_work_push(f.authz.clone(), work_push("fixes SWG-1")).await;
    let mut other = merged("Otters", "", Some(ALICE));
    other.source_branch = "44444444444444444444444444444444".into();
    deliver_merged(f.authz.clone(), other).await.unwrap();
    assert_eq!(
        closed(&items[0]).await,
        ("open".into(), 1, 0),
        "another branch's merge applies nothing"
    );

    let event = merged("Otters, closes SWG-1", "", Some(ALICE));
    *f.authz.down.lock().unwrap() = Some(opsapi::Error::unavailable("authz down"));
    assert!(deliver_merged(f.authz.clone(), event.clone()).await.is_err());
    assert_eq!(closed(&items[0]).await, ("open".into(), 1, 0));
    let reviews = |l: Vec<Link>| l.into_iter().filter(|l| l.0 == "lore-review").count();
    assert_eq!(
        reviews(links(&items[0]).await),
        0,
        "nothing of the failed delivery commits"
    );

    *f.authz.down.lock().unwrap() = None;
    deliver_merged(f.authz.clone(), event).await.unwrap();
    assert_eq!(closed(&items[0]).await, ("done".into(), 2, 2));
    assert_eq!(
        review_closes(&items[0]).await.len(),
        1,
        "the second intent finds the item done"
    );
    assert_eq!(reviews(links(&items[0]).await), 1);
}

#[tokio::test]
async fn a_merge_into_another_branch_carries_its_intents_until_a_merge_into_the_default_closes_them() {
    let f = fixture().await;
    let items = project(&f, "SWG", 2).await;
    let staging = "77777777777777777777777777777777";
    deliver_work_push(f.authz.clone(), work_push("fixes SWG-1")).await;

    // A writer merges BRANCH into staging: nothing closes and authz is never asked.
    let mut into_staging = merged("Otters", "fixes SWG-2", Some(ALICE));
    into_staging.target_branch = staging.into();
    into_staging.into_default_branch = false;
    *f.authz.down.lock().unwrap() = Some(opsapi::Error::unavailable("authz down"));
    deliver_merged(f.authz.clone(), into_staging.clone()).await.unwrap();
    *f.authz.down.lock().unwrap() = None;
    assert_eq!(
        closed(&items[0]).await,
        ("open".into(), 2, 0),
        "the commit's intent is carried to staging"
    );
    assert_eq!(
        closed(&items[1]).await,
        ("open".into(), 1, 0),
        "the request's own key is recorded on staging"
    );
    assert_eq!(
        links(&items[1]).await,
        vec![review_link(ALICE)],
        "a merge into another branch still links"
    );
    let on_staging: i64 =
        sqlx::query_scalar("SELECT count(*) FROM tracker.close_intents WHERE branch = $1 AND applied_at IS NULL")
            .bind(staging)
            .fetch_one(&pool().await)
            .await
            .unwrap();
    assert_eq!(on_staging, 2);
    deliver_merged(f.authz.clone(), into_staging).await.unwrap();
    assert_eq!(
        closed(&items[0]).await,
        ("open".into(), 2, 0),
        "a redelivery carries nothing twice"
    );

    // The merge of staging into the default branch closes both, once.
    let mut release = merged_from(staging, "7d7d7d7d-7d7d-7d7d-7d7d-7d7d7d7d7d7d");
    release.target_branch = MAIN.into();
    deliver_merged(f.authz.clone(), release).await.unwrap();
    assert_eq!(closed(&items[0]).await, ("done".into(), 2, 2));
    assert_eq!(closed(&items[1]).await, ("done".into(), 1, 1));
    assert_eq!(
        review_closes(&items[0]).await,
        vec![(Some(ALICE.into()), Some(SIG1.into()))]
    );
    assert_eq!(
        review_closes(&items[1]).await,
        vec![(Some(ALICE.into()), Some(MR.into()))]
    );
}

/// A merge of `branch` by ALICE, as another merge request than MR, naming no key.
fn merged_from(branch: &str, merge_request: &str) -> reviewevents::Merged {
    let mut e = merged("Otters", "", Some(ALICE));
    e.source_branch = branch.into();
    e.merge_request_id = merge_request.into();
    e
}

#[tokio::test]
async fn a_revision_on_two_branches_closes_through_either_merge_and_only_once() {
    let f = fixture().await;
    let items = project(&f, "SWG", 1).await;
    let (other, third) = ("55555555555555555555555555555555", "66666666666666666666666666666666");
    let on = |branch: &str| {
        let mut e = work_push("fixes SWG-1");
        e.branch = branch.into();
        e
    };
    deliver_work_push(f.authz.clone(), on(BRANCH)).await;
    deliver_work_push(f.authz.clone(), on(other)).await;
    assert_eq!(
        closed(&items[0]).await,
        ("open".into(), 2, 0),
        "each branch records its own intent"
    );

    deliver_merged(
        f.authz.clone(),
        merged_from(other, "5b5b5b5b-5b5b-5b5b-5b5b-5b5b5b5b5b5b"),
    )
    .await
    .unwrap();
    assert_eq!(
        closed(&items[0]).await,
        ("done".into(), 2, 2),
        "the second branch's merge closes, both rows applied"
    );
    assert_eq!(
        review_closes(&items[0]).await,
        vec![(Some(ALICE.into()), Some(SIG1.into()))]
    );

    // A human reopens; neither the first branch's merge nor a branch carrying the revision later re-closes.
    reopen(&items[0]).await;
    deliver_merged(f.authz.clone(), merged_from(BRANCH, MR)).await.unwrap();
    deliver_work_push(f.authz.clone(), on(third)).await;
    deliver_merged(
        f.authz.clone(),
        merged_from(third, "6c6c6c6c-6c6c-6c6c-6c6c-6c6c6c6c6c6c"),
    )
    .await
    .unwrap();
    assert_eq!(closed(&items[0]).await, ("open".into(), 3, 3));
    assert_eq!(review_closes(&items[0]).await.len(), 1);
}
