//! The links and closing intents of pushed revisions (`commit_links.rs`), delivered as the bus does, against the
//! local Postgres; the closing keyword parser alone.

use std::sync::Arc;

use bus::{AnyTx, Delivery};
use lorehubevents::PushedRevision;
use sqlx::PgPool;
use trackerapi::Item;

use crate::commit_links::{closing, on_branch_created, on_branch_pushed};
use crate::purge::{on_user_deleted, sweep_tx};
use crate::test_support::{fixture, new_item, FakeAuthz, Fixture, ALICE, BOB};

const REPO: &str = "0123456789abcdef0123456789abcdef";
const OTHER_REPO: &str = "fedcba9876543210fedcba9876543210";
const BRANCH: &str = "11111111111111111111111111111111";
const SIG1: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SIG2: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

fn rev(signature: &str, message: &str) -> PushedRevision {
    PushedRevision {
        signature: signature.into(),
        message: message.into(),
        ..PushedRevision::default()
    }
}

fn pushed(
    repository: &str,
    revisions: Vec<PushedRevision>,
    truncated: bool,
    by: Option<&str>,
) -> lorehubevents::BranchPushed {
    lorehubevents::BranchPushed {
        repository: repository.into(),
        branch: BRANCH.into(),
        branch_name: "main".into(),
        previous_head: "c".repeat(64),
        head: revisions
            .first()
            .map(|r| r.signature.clone())
            .unwrap_or_else(|| "d".repeat(64)),
        pushed_by: by.map(Into::into),
        revision_number: None,
        first_push: false,
        revisions,
        revisions_truncated: truncated,
        on_default_branch: true,
    }
}

/// `e` delivered with an authz where nobody holds a right, so no intent is applied.
async fn deliver_pushed(e: lorehubevents::BranchPushed) {
    deliver_with(Arc::new(FakeAuthz::default()), e).await.unwrap();
}

/// `e` delivered with `authz`, committed when the handler answers Ok.
async fn deliver_with(authz: Arc<FakeAuthz>, e: lorehubevents::BranchPushed) -> Result<(), bus::Error> {
    let pool = pool().await;
    let mut tx = pool.begin().await.unwrap();
    on_branch_pushed(
        authz,
        Delivery {
            event_id: "tracker-test",
            tx: AnyTx::new(&mut *tx),
        },
        e,
    )
    .await?;
    tx.commit().await.unwrap();
    Ok(())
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
    sqlx::query_scalar("SELECT count(*) FROM tracker.links")
        .fetch_one(&pool().await)
        .await
        .unwrap()
}

/// The `lore-revision` value of `sig` pushed to [`REPO`].
fn revision(sig: &str) -> String {
    format!("{REPO}:{sig}")
}

fn link(sig: &str, by: Option<&str>) -> (String, String, String, Option<String>, Option<String>) {
    (
        "lore-revision".into(),
        revision(sig),
        "commit".into(),
        Some(revision(sig)),
        by.map(Into::into),
    )
}

#[tokio::test]
async fn a_push_links_the_keys_its_revisions_name_and_a_redelivery_adds_nothing() {
    let f = fixture().await;
    let items = project(&f, "SWG", REPO, 2).await;
    let before: Vec<_> = futures::future::join_all(items.iter().map(version_and_history)).await;
    let event = pushed(
        REPO,
        vec![rev(SIG2, "fixes SWG-1 and SWG-2"), rev(SIG1, "SWG-1: first part")],
        false,
        Some(ALICE),
    );
    deliver_pushed(event.clone()).await;
    assert_eq!(
        commit_links(&items[0]).await,
        vec![link(SIG1, Some(ALICE)), link(SIG2, Some(ALICE))]
    );
    assert_eq!(commit_links(&items[1]).await, vec![link(SIG2, Some(ALICE))]);
    let after: Vec<_> = futures::future::join_all(items.iter().map(version_and_history)).await;
    assert_eq!(
        after[0],
        (before[0].0 + 2, 2),
        "one bump and one history row per new edge"
    );
    assert_eq!(after[1], (before[1].0 + 1, 1));
    let entry: (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT actor::text, changes #>> '{links,1,0,to}' FROM tracker.item_history WHERE item_id = $1::uuid AND reason = 'commit'",
    )
    .bind(&items[1].id)
    .fetch_one(&pool().await)
    .await
    .unwrap();
    assert_eq!(entry, (Some(ALICE.into()), Some(revision(SIG2))));

    deliver_pushed(event).await;
    // A rewind carries revisions already seen, marked truncated.
    deliver_pushed(pushed(
        REPO,
        vec![rev(SIG2, "fixes SWG-1 and SWG-2")],
        true,
        Some(ALICE),
    ))
    .await;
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
    deliver_pushed(pushed(
        REPO,
        vec![rev(SIG1, "SWG-99, OTH-1 and FREE-1; xSWG-1 and SWG-1x")],
        false,
        Some(ALICE),
    ))
    .await;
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
    deliver_pushed(pushed(
        REPO,
        vec![
            rev("", "fixes SWG-1"),
            rev(&"e".repeat(129), "fixes SWG-1"),
            rev(&"E".repeat(64), "SWG-1"),
            rev(&"e".repeat(63), "SWG-1"),
        ],
        true,
        None,
    ))
    .await;
    assert_eq!(all_links().await, 0);
    assert_eq!(commit_links(&items[0]).await, vec![]);
}

#[tokio::test]
async fn a_created_branch_links_and_a_pusher_not_a_user_uuid_is_null() {
    let f = fixture().await;
    let items = project(&f, "SWG", REPO, 1).await;
    let pool = pool().await;
    let mut tx = pool.begin().await.unwrap();
    let event = lorehubevents::BranchCreated {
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
    on_branch_created(
        Arc::new(FakeAuthz::default()),
        Delivery {
            event_id: "tracker-test",
            tx: AnyTx::new(&mut *tx),
        },
        event,
    )
    .await
    .unwrap();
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
    let event = accountsevents::UserDeleted {
        user_id: ALICE.into(),
        handle: "Gone#0000".into(),
    };
    on_user_deleted(
        Delivery {
            event_id: "tracker-test",
            tx: AnyTx::new(&mut *tx),
        },
        event,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    deliver_pushed(pushed(REPO, vec![rev(SIG2, "more on SWG-1")], false, Some(ALICE))).await;
    assert_eq!(
        commit_links(&items[0]).await[1],
        link(SIG2, None),
        "a purged pusher is not written"
    );

    let mut tx = pool.begin().await.unwrap();
    sweep_tx(&mut tx, 1000).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(commit_links(&items[0]).await, vec![link(SIG1, None), link(SIG2, None)]);
}

fn closes(text: &str) -> Vec<(String, i64)> {
    let (keys, ns) = closing(text);
    keys.into_iter().zip(ns).collect()
}

fn keys(list: &[(&str, i64)]) -> Vec<(String, i64)> {
    list.iter().map(|(k, n)| (k.to_string(), *n)).collect()
}

#[test]
fn the_closing_parser_reads_a_keyword_then_a_key_or_a_comma_list() {
    assert_eq!(closes("fixes AB-1"), keys(&[("AB", 1)]));
    assert_eq!(
        closes("Closes: AB-1, AB-2 ,CD-3 and AB-4"),
        keys(&[("AB", 1), ("AB", 2), ("CD", 3)])
    );
    assert_eq!(
        closes("RESOLVED:AB-7; fix\tAB-8. fixed AB-8"),
        keys(&[("AB", 7), ("AB", 8)])
    );
    for word in ["fix", "fixed", "close", "closed", "resolve", "resolves"] {
        assert_eq!(closes(&format!("{word} AB-1")), keys(&[("AB", 1)]), "{word}");
    }
    // Negations are not read.
    assert_eq!(closes("doesn't fix AB-1"), keys(&[("AB", 1)]));
}

#[test]
fn the_closing_parser_refuses_what_is_no_keyword_or_no_bounded_key() {
    for text in [
        "AB-1 fixes",
        "prefixes AB-1",
        "fixes-AB-1",
        "fixesAB-1",
        "fixer AB-1",
        "fixes xAB-1",
        "pre-fix AB-1",
        "_fixes AB-1",
        "fixes AB-1x",
        "fixes AB-01",
        "fixes A-1",
        "fixes ab-1",
        "fixes the AB-1",
        "mentions AB-1",
    ] {
        assert_eq!(closes(text), Vec::new(), "{text}");
    }
    assert_eq!(
        closes("fixes AB-1, nothing, AB-2"),
        keys(&[("AB", 1)]),
        "a list ends at its first non-key"
    );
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

/// Sets the item's state as a human write leaves it; `needs-decision` gets a decision subject.
async fn set_state(item: &Item, state: &str) {
    sqlx::query(
        "UPDATE tracker.items SET state = $1, \
         decision_subject = CASE WHEN $1 = 'needs-decision' THEN 'which way' END WHERE id = $2::uuid",
    )
    .bind(state)
    .bind(&item.id)
    .execute(&pool().await)
    .await
    .unwrap();
}

fn on_work_branch(mut e: lorehubevents::BranchPushed) -> lorehubevents::BranchPushed {
    e.on_default_branch = false;
    e
}

#[tokio::test]
async fn a_writers_fix_on_the_default_branch_closes_once() {
    let f = fixture().await;
    let items = project(&f, "SWG", REPO, 2).await;
    let event = pushed(
        REPO,
        vec![rev(SIG1, "Fixes: SWG-1 (and mentions SWG-2)")],
        false,
        Some(ALICE),
    );
    deliver_with(f.authz.clone(), event.clone()).await.unwrap();
    assert_eq!(closed(&items[0]).await, ("done".into(), 1, 1));
    assert_eq!(
        closed(&items[1]).await,
        ("open".into(), 0, 0),
        "a mention links, never closes"
    );
    let entry: (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT actor::text, changes #>> '{source_ref,1}' FROM tracker.item_history WHERE item_id = $1::uuid AND reason = 'commit-close'",
    )
    .bind(&items[0].id)
    .fetch_one(&pool().await)
    .await
    .unwrap();
    assert_eq!(
        entry,
        (Some(ALICE.into()), Some(SIG1.into())),
        "a close names the bare signature"
    );

    // A human reopens; a redelivery and a rewind carrying the revision again leave it open.
    set_state(&items[0], "open").await;
    deliver_with(f.authz.clone(), event).await.unwrap();
    deliver_with(
        f.authz.clone(),
        pushed(REPO, vec![rev(SIG1, "Fixes: SWG-1")], true, Some(ALICE)),
    )
    .await
    .unwrap();
    assert_eq!(closed(&items[0]).await, ("open".into(), 1, 1));
}

fn created(revisions: Vec<PushedRevision>, on_default_branch: bool, seeded: bool) -> lorehubevents::BranchCreated {
    lorehubevents::BranchCreated {
        repository: REPO.into(),
        branch: BRANCH.into(),
        branch_name: if on_default_branch { "main" } else { "feature" }.into(),
        head: revisions[0].signature.clone(),
        pushed_by: Some(ALICE.into()),
        seeded,
        revisions,
        revisions_truncated: false,
        on_default_branch,
    }
}

async fn deliver_created(authz: Arc<FakeAuthz>, e: lorehubevents::BranchCreated) {
    let pool = pool().await;
    let mut tx = pool.begin().await.unwrap();
    on_branch_created(
        authz,
        Delivery {
            event_id: "tracker-test",
            tx: AnyTx::new(&mut *tx),
        },
        e,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn a_work_branch_records_and_the_revision_closes_once_it_reaches_the_default_branch() {
    let f = fixture().await;
    let items = project(&f, "SWG", REPO, 1).await;
    deliver_with(
        f.authz.clone(),
        on_work_branch(pushed(REPO, vec![rev(SIG1, "fixes SWG-1")], false, Some(ALICE))),
    )
    .await
    .unwrap();
    assert_eq!(closed(&items[0]).await, ("open".into(), 1, 0));
    deliver_created(f.authz.clone(), created(vec![rev(SIG2, "closes SWG-1")], false, false)).await;
    assert_eq!(
        closed(&items[0]).await,
        ("open".into(), 2, 0),
        "a created work branch only records"
    );
    // A fast-forward of the default branch to the work branch's revision applies its recorded intent.
    deliver_with(
        f.authz.clone(),
        pushed(REPO, vec![rev(SIG1, "fixes SWG-1")], false, Some(ALICE)),
    )
    .await
    .unwrap();
    assert_eq!(closed(&items[0]).await, ("done".into(), 2, 1));
}

#[tokio::test]
async fn a_writers_created_default_branch_closes_and_a_seeded_one_only_records() {
    let f = fixture().await;
    let items = project(&f, "SWG", REPO, 2).await;
    deliver_created(f.authz.clone(), created(vec![rev(SIG1, "closes SWG-1")], true, false)).await;
    assert_eq!(closed(&items[0]).await, ("done".into(), 1, 1));
    deliver_created(f.authz.clone(), created(vec![rev(SIG2, "closes SWG-2")], true, true)).await;
    assert_eq!(
        closed(&items[1]).await,
        ("open".into(), 1, 0),
        "the first reconcile closes nothing"
    );
}

#[tokio::test]
async fn a_reader_a_missing_pusher_or_a_client_only_records() {
    let f = fixture().await;
    let items = project(&f, "SWG", REPO, 1).await;
    let project_id = f.row("SWG").await.unwrap().id;
    f.authz.grants(BOB, &project_id, trackerapi::VIEWER_ROLE);
    deliver_with(
        f.authz.clone(),
        pushed(REPO, vec![rev(SIG1, "fixes SWG-1")], false, Some(BOB)),
    )
    .await
    .unwrap();
    deliver_with(
        f.authz.clone(),
        pushed(REPO, vec![rev(SIG2, "fixes SWG-1")], false, None),
    )
    .await
    .unwrap();
    deliver_with(
        f.authz.clone(),
        pushed(
            REPO,
            vec![rev(&"f".repeat(64), "fixes SWG-1")],
            false,
            Some("service-client"),
        ),
    )
    .await
    .unwrap();
    assert_eq!(closed(&items[0]).await, ("open".into(), 3, 0));
}

#[tokio::test]
async fn a_needs_decision_item_stays() {
    let f = fixture().await;
    let items = project(&f, "SWG", REPO, 1).await;
    set_state(&items[0], "needs-decision").await;
    deliver_with(
        f.authz.clone(),
        pushed(REPO, vec![rev(SIG1, "fixes SWG-1")], false, Some(ALICE)),
    )
    .await
    .unwrap();
    assert_eq!(
        closed(&items[0]).await,
        ("needs-decision".into(), 1, 1),
        "skipped, and applied once"
    );
}

#[tokio::test]
async fn authz_down_commits_nothing_and_the_redelivery_closes() {
    let f = fixture().await;
    let items = project(&f, "SWG", REPO, 1).await;
    let before = version_and_history(&items[0]).await;
    let event = pushed(REPO, vec![rev(SIG1, "fixes SWG-1")], false, Some(ALICE));
    *f.authz.down.lock().unwrap() = Some(opsapi::Error::unavailable("authz down"));
    assert!(deliver_with(f.authz.clone(), event.clone()).await.is_err());
    assert_eq!(closed(&items[0]).await, ("open".into(), 0, 0));
    assert_eq!(commit_links(&items[0]).await, vec![]);
    assert_eq!(version_and_history(&items[0]).await, before);

    *f.authz.down.lock().unwrap() = None;
    deliver_with(f.authz.clone(), event).await.unwrap();
    assert_eq!(closed(&items[0]).await, ("done".into(), 1, 1));
    assert_eq!(commit_links(&items[0]).await, vec![link(SIG1, Some(ALICE))]);
}

/// Every `tracker.commits` row as JSON, by `ref`; `seen_at` left out, `committed_at` in microseconds.
async fn commit_rows() -> Vec<serde_json::Value> {
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT (to_jsonb(c) - 'seen_at' - 'seq' - 'committed_at' \
           || jsonb_build_object('committed_at', (extract(epoch FROM c.committed_at) * 1000000)::bigint))::text \
         FROM tracker.commits c ORDER BY c.ref",
    )
    .fetch_all(&pool().await)
    .await
    .unwrap();
    rows.iter().map(|r| serde_json::from_str(r).unwrap()).collect()
}

fn field<'a>(row: &'a serde_json::Value, name: &str) -> &'a serde_json::Value {
    &row[name]
}

const SIGNED: &str = "feat(tracker): a marmot (some-plan step 4a)\n\nBody that names SWG-2.\n\nTask: SWG-1\nAgent: core-implementer\nKind: review-fix\nCo-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>\nClaude-Session: https://claude.ai/code/session_x";

fn read_rev(signature: &str, message: &str) -> PushedRevision {
    PushedRevision {
        signature: signature.into(),
        message: message.into(),
        committed_at: Some(1_700_000_000_123_456),
        committed_by: Some("lore-committer".into()),
        created_by: Some("lore-creator".into()),
        metadata_read: true,
    }
}

#[tokio::test]
async fn a_push_writes_a_commit_row_per_revision_and_a_redelivery_or_a_second_branch_adds_none() {
    let f = fixture().await;
    let items = project(&f, "SWG", REPO, 2).await;
    let project_id = f.row("SWG").await.unwrap().id;
    let event = pushed(REPO, vec![read_rev(SIG1, SIGNED), rev(SIG2, "")], false, Some(ALICE));
    deliver_pushed(event.clone()).await;
    let rows = commit_rows().await;
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[0],
        serde_json::json!({
            "project_id": project_id,
            "repository": REPO,
            "signature": SIG1,
            "branch": BRANCH,
            "pushed_by": ALICE,
            "committed_by": "lore-committer",
            "created_by": "lore-creator",
            "committed_at": 1_700_000_000_123_456_i64,
            "subject": "feat(tracker): a marmot (some-plan step 4a)",
            "model": "Claude Opus 5.5",
            "agent_type": "core-implementer",
            "session": "https://claude.ai/code/session_x",
            "kind": "review-fix",
            "task_key": "SWG-1",
            "task_item": items[0].id,
            "plan": "some-plan",
            "step": "4a",
            "trailers": [
                ["Task", "SWG-1"],
                ["Agent", "core-implementer"],
                ["Kind", "review-fix"],
                ["Co-Authored-By", "Claude Opus 5.5 <noreply@anthropic.com>"],
                ["Claude-Session", "https://claude.ai/code/session_x"]
            ],
            "metadata_read": true,
            "ref": revision(SIG1),
        })
    );
    for name in [
        "committed_by",
        "created_by",
        "committed_at",
        "subject",
        "model",
        "task_key",
        "task_item",
        "plan",
        "step",
    ] {
        assert!(field(&rows[1], name).is_null(), "{name} of an unread revision");
    }
    assert_eq!(field(&rows[1], "trailers"), &serde_json::json!([]));
    assert_eq!(field(&rows[1], "metadata_read"), &serde_json::json!(false));

    deliver_pushed(event.clone()).await;
    let mut elsewhere = on_work_branch(event);
    elsewhere.branch = "22222222222222222222222222222222".into();
    elsewhere.revisions[0].message = "another message".into();
    deliver_pushed(elsewhere).await;
    let again = commit_rows().await;
    assert_eq!(
        again[0], rows[0],
        "a redelivery or a second branch leaves the row, its first branch included"
    );
    assert_eq!(again.len(), 2);
    let seen: i64 = sqlx::query_scalar("SELECT count(DISTINCT seen_at) FROM tracker.commits")
        .fetch_one(&pool().await)
        .await
        .unwrap();
    assert_eq!(seen, 1, "seen_at is the first delivery's");
}

#[tokio::test]
async fn an_unlinked_repository_writes_no_commit_row_and_another_projects_task_is_no_item() {
    let f = fixture().await;
    let _items = project(&f, "SWG", REPO, 1).await;
    let _other = project(&f, "OTH", OTHER_REPO, 1).await;
    deliver_pushed(pushed(
        "abababababababababababababababab",
        vec![read_rev(SIG1, SIGNED)],
        false,
        Some(ALICE),
    ))
    .await;
    assert_eq!(commit_rows().await, Vec::<serde_json::Value>::new());
    deliver_pushed(pushed(
        REPO,
        vec![read_rev(SIG1, "a change\n\nTask: OTH-1")],
        false,
        Some(ALICE),
    ))
    .await;
    let rows = commit_rows().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(field(&rows[0], "task_key"), &serde_json::json!("OTH-1"));
    assert!(
        field(&rows[0], "task_item").is_null(),
        "a key of another project names no item"
    );
}

#[tokio::test]
async fn a_tombstoned_pusher_is_stored_null_and_the_purge_clears_a_pusher() {
    let f = fixture().await;
    let _items = project(&f, "SWG", REPO, 1).await;
    let pool = pool().await;
    sqlx::query("INSERT INTO tracker.purged_users (user_id) VALUES ($1::uuid)")
        .bind(BOB)
        .execute(&pool)
        .await
        .unwrap();
    deliver_pushed(pushed(REPO, vec![read_rev(SIG1, SIGNED)], false, Some(BOB))).await;
    assert!(
        field(&commit_rows().await[0], "pushed_by").is_null(),
        "a purged pusher is not written"
    );

    deliver_pushed(pushed(REPO, vec![read_rev(SIG2, SIGNED)], false, Some(ALICE))).await;
    assert_eq!(field(&commit_rows().await[1], "pushed_by"), &serde_json::json!(ALICE));
    let mut tx = pool.begin().await.unwrap();
    let event = accountsevents::UserDeleted {
        user_id: ALICE.into(),
        handle: "Gone#0000".into(),
    };
    on_user_deleted(
        Delivery {
            event_id: "tracker-test",
            tx: AnyTx::new(&mut *tx),
        },
        event,
    )
    .await
    .unwrap();
    sweep_tx(&mut tx, 1000).await.unwrap();
    tx.commit().await.unwrap();
    let rows = commit_rows().await;
    assert!(
        rows.iter().all(|r| field(r, "pushed_by").is_null()),
        "the sweep clears the pusher: {rows:?}"
    );
    assert_eq!(
        field(&rows[1], "model"),
        &serde_json::json!("Claude Opus 5.5"),
        "and nothing else"
    );
}

#[tokio::test]
async fn a_row_whose_metadata_was_not_read_is_filled_by_a_later_delivery_that_read_it() {
    let f = fixture().await;
    let items = project(&f, "SWG", REPO, 1).await;
    deliver_pushed(pushed(REPO, vec![rev(SIG1, "")], true, Some(ALICE))).await;
    let first = commit_rows().await;
    assert_eq!(field(&first[0], "metadata_read"), &serde_json::json!(false));
    deliver_pushed(on_work_branch(pushed(
        REPO,
        vec![read_rev(SIG1, SIGNED)],
        false,
        Some(BOB),
    )))
    .await;
    let filled = commit_rows().await;
    assert_eq!(field(&filled[0], "metadata_read"), &serde_json::json!(true));
    assert_eq!(field(&filled[0], "task_item"), &serde_json::json!(items[0].id));
    assert_eq!(field(&filled[0], "committed_by"), &serde_json::json!("lore-committer"));
    assert_eq!(
        field(&filled[0], "pushed_by"),
        &serde_json::json!(ALICE),
        "the first pusher stays"
    );
    // A row already read is not filled again.
    deliver_pushed(pushed(REPO, vec![read_rev(SIG1, "other subject")], false, Some(ALICE))).await;
    assert_eq!(commit_rows().await, filled);
}

#[tokio::test]
async fn nul_bytes_in_the_message_and_the_committer_are_dropped_and_the_row_and_links_land() {
    let f = fixture().await;
    let items = project(&f, "SWG", REPO, 1).await;
    let mut r = read_rev(SIG1, "fix\0 it\n\nNames SWG-1.\n\nKind: re\0view");
    r.committed_by = Some("lore\0committer".into());
    r.created_by = Some("\0".into());
    deliver_pushed(pushed(REPO, vec![r], false, Some(ALICE))).await;
    let rows = commit_rows().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(field(&rows[0], "subject"), &serde_json::json!("fix it"));
    assert_eq!(field(&rows[0], "committed_by"), &serde_json::json!("lorecommitter"));
    assert!(field(&rows[0], "created_by").is_null(), "a value of NULs alone is none");
    assert_eq!(field(&rows[0], "kind"), &serde_json::json!("review"));
    assert_eq!(field(&rows[0], "trailers"), &serde_json::json!([["Kind", "review"]]));
    assert_eq!(commit_links(&items[0]).await, vec![link(SIG1, Some(ALICE))]);
}

#[tokio::test]
async fn a_revision_pushed_twice_in_one_event_writes_one_row_from_its_first_copy() {
    let f = fixture().await;
    let _items = project(&f, "SWG", REPO, 1).await;
    deliver_pushed(pushed(
        REPO,
        vec![read_rev(SIG1, "first"), read_rev(SIG1, "second")],
        false,
        Some(ALICE),
    ))
    .await;
    let rows = commit_rows().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(field(&rows[0], "subject"), &serde_json::json!("first"));
}

#[tokio::test]
async fn a_trailer_block_over_the_cap_is_stored_empty_and_its_fields_still_land() {
    let f = fixture().await;
    let _items = project(&f, "SWG", REPO, 1).await;
    let mut message = String::from("a change\n\nKind: review-fix");
    for i in 0..50 {
        message.push_str(&format!("\nX-Note-{i}: {}", "n".repeat(100)));
    }
    deliver_pushed(pushed(REPO, vec![read_rev(SIG1, &message)], false, Some(ALICE))).await;
    let rows = commit_rows().await;
    assert_eq!(field(&rows[0], "trailers"), &serde_json::json!([]));
    assert_eq!(field(&rows[0], "kind"), &serde_json::json!("review-fix"));
}

#[tokio::test]
async fn a_committed_at_out_of_range_and_a_branch_not_a_lore_id_are_stored_null() {
    let f = fixture().await;
    let _items = project(&f, "SWG", REPO, 1).await;
    let mut before = read_rev(SIG1, "before the epoch");
    before.committed_at = Some(-1);
    let mut after = read_rev(SIG2, "after year 9999");
    after.committed_at = Some(253_402_300_800_000_000);
    let mut e = pushed(REPO, vec![before, after], false, Some(ALICE));
    e.branch = "main".into();
    deliver_pushed(e).await;
    let rows = commit_rows().await;
    assert_eq!(rows.len(), 2);
    for row in &rows {
        assert!(field(row, "committed_at").is_null(), "{row}");
        assert!(field(row, "branch").is_null(), "{row}");
        assert!(!field(row, "subject").is_null(), "the rest of the row lands: {row}");
    }
}
