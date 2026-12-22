//! The `review.*` fan-in (`review.rs`): the invariant 4 table read off the pure [`Fan`]
//! step, then delivery through the handler on the live inbox.

use bus::AnyTx;
use notificationsapi::{
    MAX_ACTOR_HANDLE_BYTES, MAX_BODY_BYTES, MAX_FILE_BYTES, MAX_REPOSITORY_BYTES, MAX_SUBJECT_BYTES, MAX_TITLE_BYTES,
};
use reviewevents::Change;
use sqlx::PgPool;

use crate::review::*;
use crate::tests::{cleanup, reset_subscription, unique_user, wired, wired_for_delivery, DB_LOCK};
use testdb::test_pool;

const AUTHOR: &str = "aaaaaaaa-0000-0000-0000-000000000001";
const REVIEWER: &str = "bbbbbbbb-0000-0000-0000-000000000002";
const OTHER_REVIEWER: &str = "cccccccc-0000-0000-0000-000000000003";
const MENTIONED: &str = "dddddddd-0000-0000-0000-000000000004";

fn ids(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn opened(draft: i64, reviewers: &[&str]) -> reviewevents::Opened {
    reviewevents::Opened {
        merge_request_id: "mr-1".into(),
        repository: "repo-1".into(),
        number: 3,
        source_branch: "feature".into(),
        target_branch: "main".into(),
        title: "Add the thing".into(),
        description: "Details".into(),
        author_id: AUTHOR.into(),
        author_handle: "Author#0001".into(),
        draft,
        reviewer_ids: ids(reviewers),
    }
}

fn updated(change: Change, draft: i64, actor: &str, reviewers: &[&str], added: &[&str]) -> reviewevents::Updated {
    reviewevents::Updated {
        merge_request_id: "mr-1".into(),
        change,
        repository: "repo-1".into(),
        number: 3,
        title: "Add the thing".into(),
        author_id: AUTHOR.into(),
        actor_id: actor.into(),
        actor_handle: "Actor#0001".into(),
        draft,
        reviewer_ids: ids(reviewers),
        added_reviewer_ids: ids(added),
        description: "Details".into(),
    }
}

fn commented(actor: &str, draft: i64, reviewers: &[&str], mentioned: &[&str]) -> reviewevents::Commented {
    reviewevents::Commented {
        merge_request_id: "mr-1".into(),
        repository: "repo-1".into(),
        number: 3,
        title: "Add the thing".into(),
        author_id: AUTHOR.into(),
        comment_id: "c-1".into(),
        thread_root: String::new(),
        actor_id: actor.into(),
        actor_handle: "Actor#0001".into(),
        body: "looks fine".into(),
        file: "src/lib.rs".into(),
        line: 7,
        revision: "r".repeat(64),
        draft,
        reviewer_ids: ids(reviewers),
        mentioned_ids: ids(mentioned),
        side: "new".into(),
        review_id: String::new(),
    }
}

fn reviewed(verdict: &str, mentioned: &[&str]) -> reviewevents::Reviewed {
    reviewevents::Reviewed {
        merge_request_id: "mr-1".into(),
        repository: "repo-1".into(),
        number: 3,
        title: "Add the thing".into(),
        author_id: AUTHOR.into(),
        actor_id: REVIEWER.into(),
        actor_handle: "Reviewer#0002".into(),
        verdict: verdict.into(),
        body: "see inline".into(),
        comment_id: "c-2".into(),
        mentioned_ids: ids(mentioned),
        review_id: "rv-1".into(),
        comment_count: 0,
        reviewer_ids: Vec::new(),
    }
}

fn rows(fan: &Fan) -> Vec<(String, &'static str)> {
    fan.recipients()
}

fn row(id: &str, kind: &'static str) -> (String, &'static str) {
    (id.to_string(), kind)
}

// ============================================================================
// 1. The invariant 4 table, one assertion per row.
// ============================================================================

#[test]
fn opened_asks_the_reviewers_unless_it_is_a_draft() {
    let fan = opened_fan(opened(0, &[REVIEWER, OTHER_REVIEWER]));
    assert_eq!(
        rows(&fan),
        vec![
            row(REVIEWER, KIND_REVIEW_REQUESTED),
            row(OTHER_REVIEWER, KIND_REVIEW_REQUESTED)
        ]
    );
    assert_eq!(fan.actor_handle, "Author#0001");
    assert_eq!(fan.subject, "mr-1");
    assert_eq!(fan.number, 3);
    assert!(
        rows(&opened_fan(opened(1, &[REVIEWER]))).is_empty(),
        "a draft asks nobody"
    );
}

#[test]
fn ready_asks_every_reviewer() {
    let fan = updated_fan(updated(Change::Ready, 0, AUTHOR, &[REVIEWER, OTHER_REVIEWER], &[]));
    assert_eq!(
        rows(&fan),
        vec![
            row(REVIEWER, KIND_REVIEW_REQUESTED),
            row(OTHER_REVIEWER, KIND_REVIEW_REQUESTED)
        ]
    );
}

#[test]
fn set_reviewers_asks_only_the_added_ones_and_not_on_a_draft() {
    let fan = updated_fan(updated(
        Change::Reviewers,
        0,
        AUTHOR,
        &[REVIEWER, OTHER_REVIEWER],
        &[OTHER_REVIEWER],
    ));
    assert_eq!(rows(&fan), vec![row(OTHER_REVIEWER, KIND_REVIEW_REQUESTED)]);
    let draft = updated_fan(updated(
        Change::Reviewers,
        1,
        AUTHOR,
        &[REVIEWER, OTHER_REVIEWER],
        &[OTHER_REVIEWER],
    ));
    assert!(rows(&draft).is_empty(), "adding a reviewer to a draft asks nobody");
}

#[test]
fn an_edit_asks_nobody() {
    let fan = updated_fan(updated(Change::Edited, 0, AUTHOR, &[REVIEWER], &[REVIEWER]));
    assert!(rows(&fan).is_empty(), "an edited title or description notifies nobody");
}

#[test]
fn a_comment_reaches_the_mentioned_the_author_and_the_reviewers() {
    let fan = commented_fan(commented(REVIEWER, 0, &[REVIEWER, OTHER_REVIEWER], &[MENTIONED]));
    assert_eq!(
        rows(&fan),
        vec![
            row(AUTHOR, KIND_REVIEW_COMMENTED),
            row(OTHER_REVIEWER, KIND_REVIEW_COMMENTED),
            row(MENTIONED, KIND_REVIEW_MENTIONED),
        ],
        "the commenting reviewer is the actor and gets nothing"
    );
    assert_eq!(
        (fan.body.as_str(), fan.file.as_str(), fan.line),
        ("looks fine", "src/lib.rs", 7)
    );
}

#[test]
fn a_comment_on_a_draft_skips_the_reviewers_but_not_the_author_or_a_mention() {
    let fan = commented_fan(commented(MENTIONED, 1, &[REVIEWER], &[OTHER_REVIEWER]));
    assert_eq!(
        rows(&fan),
        vec![
            row(AUTHOR, KIND_REVIEW_COMMENTED),
            row(OTHER_REVIEWER, KIND_REVIEW_MENTIONED)
        ]
    );
}

#[test]
fn a_review_tells_the_author_its_verdict_and_the_mentioned() {
    let approve = reviewed_fan(reviewed(reviewapi::VERDICT_APPROVE, &[MENTIONED]));
    assert_eq!(
        rows(&approve),
        vec![row(AUTHOR, KIND_REVIEW_APPROVED), row(MENTIONED, KIND_REVIEW_MENTIONED)]
    );
    assert_eq!(approve.body, "see inline");
    let changes = reviewed_fan(reviewed(reviewapi::VERDICT_REQUEST_CHANGES, &[]));
    assert_eq!(rows(&changes), vec![row(AUTHOR, KIND_REVIEW_CHANGES_REQUESTED)]);
    let unknown = reviewed_fan(reviewed("shrug", &[MENTIONED]));
    assert_eq!(
        rows(&unknown),
        vec![row(MENTIONED, KIND_REVIEW_MENTIONED)],
        "no guessed author kind"
    );
    let author_mentioned = reviewed_fan(reviewed(reviewapi::VERDICT_APPROVE, &[AUTHOR]));
    assert_eq!(
        rows(&author_mentioned),
        vec![row(AUTHOR, KIND_REVIEW_MENTIONED)],
        "a mentioned author gets the mention, not the verdict"
    );
}

#[test]
fn a_comment_sent_with_a_review_names_nobody() {
    let mut e = commented(REVIEWER, 0, &[OTHER_REVIEWER], &[MENTIONED]);
    e.review_id = "rv-1".into();
    assert!(rows(&commented_fan(e)).is_empty());
}

#[test]
fn a_review_tells_the_named_reviewers_and_the_author_of_a_comment_verdict() {
    let mut e = reviewed(reviewapi::VERDICT_APPROVE, &[MENTIONED]);
    e.reviewer_ids = ids(&[REVIEWER, OTHER_REVIEWER, MENTIONED]);
    assert_eq!(
        rows(&reviewed_fan(e)),
        vec![
            row(AUTHOR, KIND_REVIEW_APPROVED),
            row(OTHER_REVIEWER, KIND_REVIEW_COMMENTED),
            row(MENTIONED, KIND_REVIEW_MENTIONED),
        ],
        "the acting reviewer gets nothing and a mention wins"
    );
    // The author sends drafts without judging: the reviewers hear, the author does not.
    let mut own = reviewed(reviewapi::VERDICT_COMMENT, &[]);
    own.actor_id = AUTHOR.into();
    own.reviewer_ids = ids(&[REVIEWER, OTHER_REVIEWER]);
    assert_eq!(
        rows(&reviewed_fan(own)),
        vec![
            row(REVIEWER, KIND_REVIEW_COMMENTED),
            row(OTHER_REVIEWER, KIND_REVIEW_COMMENTED)
        ]
    );
    // On a draft request review names no reviewers.
    assert_eq!(
        rows(&reviewed_fan(reviewed(reviewapi::VERDICT_COMMENT, &[MENTIONED]))),
        vec![
            row(AUTHOR, KIND_REVIEW_COMMENTED),
            row(MENTIONED, KIND_REVIEW_MENTIONED)
        ]
    );
}

#[test]
fn events_without_the_review_fields_notify_as_before() {
    let mut old = serde_json::to_value(commented(REVIEWER, 0, &[OTHER_REVIEWER], &[])).unwrap();
    old.as_object_mut().unwrap().remove("review_id");
    let fan = commented_fan(serde_json::from_value(old).unwrap());
    assert_eq!(
        rows(&fan),
        vec![
            row(AUTHOR, KIND_REVIEW_COMMENTED),
            row(OTHER_REVIEWER, KIND_REVIEW_COMMENTED)
        ]
    );
    let mut old = serde_json::to_value(reviewed(reviewapi::VERDICT_APPROVE, &[])).unwrap();
    for field in ["review_id", "comment_count", "reviewer_ids"] {
        old.as_object_mut().unwrap().remove(field);
    }
    let fan = reviewed_fan(serde_json::from_value(old).unwrap());
    assert_eq!(rows(&fan), vec![row(AUTHOR, KIND_REVIEW_APPROVED)]);
}

#[test]
fn merged_closed_and_reopened_tell_the_author() {
    let merged = merged_fan(reviewevents::Merged {
        merge_request_id: "mr-1".into(),
        repository: "repo-1".into(),
        number: 3,
        title: "Add the thing".into(),
        author_id: AUTHOR.into(),
        target_branch: "main".into(),
        source_branch: "feature".into(),
        description: "Details".into(),
        source_head: "s".into(),
        target_head: "t".into(),
        merged_by_id: None,
        merged_by_handle: String::new(),
        into_default_branch: true,
        merge_revision: String::new(),
    });
    assert_eq!(rows(&merged), vec![row(AUTHOR, KIND_REVIEW_MERGED)]);
    assert_eq!(merged.actor_handle, "", "review.merged has no actor");

    let closed = closed_fan(reviewevents::Closed {
        merge_request_id: "mr-1".into(),
        repository: "repo-1".into(),
        number: 3,
        title: "Add the thing".into(),
        author_id: AUTHOR.into(),
        actor_id: REVIEWER.into(),
        actor_handle: "Reviewer#0002".into(),
    });
    assert_eq!(rows(&closed), vec![row(AUTHOR, KIND_REVIEW_CLOSED)]);

    let reopened = reopened_fan(reviewevents::Reopened {
        merge_request_id: "mr-1".into(),
        repository: "repo-1".into(),
        number: 3,
        title: "Add the thing".into(),
        author_id: AUTHOR.into(),
        actor_id: REVIEWER.into(),
        actor_handle: "Reviewer#0002".into(),
    });
    assert_eq!(rows(&reopened), vec![row(AUTHOR, KIND_REVIEW_REOPENED)]);

    // The author closing their own merge request is told nothing.
    let own = closed_fan(reviewevents::Closed {
        merge_request_id: "mr-1".into(),
        repository: "repo-1".into(),
        number: 3,
        title: "Add the thing".into(),
        author_id: AUTHOR.into(),
        actor_id: AUTHOR.into(),
        actor_handle: "Author#0001".into(),
    });
    assert!(rows(&own).is_empty());
}

// ============================================================================
// 2. One row per recipient: duplicate roles, the actor, case.
// ============================================================================

#[test]
fn a_user_in_two_roles_gets_one_row_of_the_first_kind() {
    // The author and a reviewer are both mentioned too: the mention wins for each.
    let fan = commented_fan(commented(OTHER_REVIEWER, 0, &[REVIEWER, REVIEWER], &[AUTHOR, REVIEWER]));
    assert_eq!(
        rows(&fan),
        vec![row(AUTHOR, KIND_REVIEW_MENTIONED), row(REVIEWER, KIND_REVIEW_MENTIONED)]
    );
}

#[test]
fn the_actor_is_never_a_recipient_even_when_mentioned() {
    let fan = commented_fan(commented(MENTIONED, 0, &[], &[MENTIONED]));
    assert_eq!(rows(&fan), vec![row(AUTHOR, KIND_REVIEW_COMMENTED)]);
}

#[test]
fn mixed_case_ids_are_one_recipient_and_the_actor_is_still_skipped() {
    let upper_reviewer = REVIEWER.to_ascii_uppercase();
    let upper_actor = OTHER_REVIEWER.to_ascii_uppercase();
    let fan = commented_fan(commented(
        &upper_actor,
        0,
        &[REVIEWER, upper_reviewer.as_str(), OTHER_REVIEWER],
        &[],
    ));
    assert_eq!(
        rows(&fan),
        vec![row(AUTHOR, KIND_REVIEW_COMMENTED), row(REVIEWER, KIND_REVIEW_COMMENTED)],
        "one lowercased row for the reviewer, none for the differently-cased actor"
    );
}

#[test]
fn recipients_come_out_ascending_whatever_the_payload_order() {
    let fan = opened_fan(opened(0, &[MENTIONED, OTHER_REVIEWER, REVIEWER]));
    let order: Vec<String> = rows(&fan).into_iter().map(|(id, _)| id).collect();
    assert_eq!(order, ids(&[REVIEWER, OTHER_REVIEWER, MENTIONED]));
}

#[test]
fn cut_stops_on_a_character_boundary() {
    assert_eq!(cut("abc", 3), "abc");
    assert_eq!(cut("abé", 3), "ab", "the two-byte é would straddle the cap");
    assert_eq!(cut("abé", 4), "abé");
    assert_eq!(cut("日本", 5), "日");
}

// ============================================================================
// 3. Delivery through the handler on the live inbox.
// ============================================================================

type ReviewRow = (String, String, String, String, String, String, i64, String, i64);

async fn review_rows(pool: &PgPool, user_id: &str) -> Vec<ReviewRow> {
    sqlx::query_as(
        "SELECT kind, title, body, actor_handle, repository, subject, number, file, line \
           FROM notifications.messages WHERE user_id = $1::uuid ORDER BY created_at",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await
    .unwrap()
}

/// Runs `deliver_fan` once in its own transaction, as the plane's delivery would.
async fn deliver(svc: &std::sync::Arc<crate::service::Service>, pool: &PgPool, event_id: &str, fan: Fan) {
    let mut tx = pool.begin().await.unwrap();
    let delivery = bus::Delivery {
        event_id,
        tx: AnyTx::new(&mut *tx),
    };
    deliver_fan(svc.clone(), delivery, fan)
        .await
        .expect("a review delivery must answer Ok(())");
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn a_comment_fans_out_one_row_each_and_a_redelivery_inserts_nothing() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let author = unique_user(&pool).await;
    let reviewer = unique_user(&pool).await;
    let actor = unique_user(&pool).await;
    let event_id = unique_user(&pool).await;

    let mut e = commented(&actor, 0, &[reviewer.as_str(), actor.as_str()], &[reviewer.as_str()]);
    e.author_id = author.clone();
    deliver(&svc, &pool, &event_id, commented_fan(e.clone())).await;
    deliver(&svc, &pool, &event_id, commented_fan(e)).await;

    let author_rows = review_rows(&pool, &author).await;
    assert_eq!(author_rows.len(), 1, "one row for the author, the redelivery deduped");
    assert_eq!(
        author_rows[0],
        (
            KIND_REVIEW_COMMENTED.to_string(),
            "Add the thing".to_string(),
            "looks fine".to_string(),
            "Actor#0001".to_string(),
            "repo-1".to_string(),
            "mr-1".to_string(),
            3,
            "src/lib.rs".to_string(),
            7,
        )
    );
    let reviewer_rows = review_rows(&pool, &reviewer).await;
    assert_eq!(reviewer_rows.len(), 1, "reviewer and mentioned: one row");
    assert_eq!(reviewer_rows[0].0, KIND_REVIEW_MENTIONED);
    assert!(review_rows(&pool, &actor).await.is_empty(), "the actor gets nothing");

    cleanup(&pool, &[&author, &reviewer, &actor]).await;
}

#[tokio::test]
async fn a_purged_user_still_listed_as_a_reviewer_is_skipped_and_the_rest_delivered() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let author = unique_user(&pool).await;
    let purged = unique_user(&pool).await;
    let live = unique_user(&pool).await;
    let event_id = unique_user(&pool).await;

    let mut conn = pool.acquire().await.unwrap();
    svc.store
        .plant_purged_user_tx(&mut conn, &purged, "Purged#0001")
        .await
        .unwrap();
    drop(conn);

    // review keeps a deleted reviewer's id in `reviewer_ids`.
    let mut e = opened(0, &[purged.as_str(), live.as_str()]);
    e.author_id = author.clone();
    deliver(&svc, &pool, &event_id, opened_fan(e)).await;

    assert!(
        review_rows(&pool, &purged).await.is_empty(),
        "no row for a tombstoned reviewer"
    );
    let rows = review_rows(&pool, &live).await;
    assert_eq!(rows.len(), 1, "the live reviewer is still asked");
    assert_eq!(rows[0].0, KIND_REVIEW_REQUESTED);

    cleanup(&pool, &[&author, &purged, &live]).await;
    let _ = sqlx::query("DELETE FROM notifications.purged_users WHERE user_id = $1::uuid")
        .bind(&purged)
        .execute(&pool)
        .await;
}

#[tokio::test]
async fn over_cap_fields_are_cut_on_a_character_boundary_and_delivered() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let author = unique_user(&pool).await;
    let actor = unique_user(&pool).await;
    let event_id = unique_user(&pool).await;

    // Each value ends in a two-byte character straddling its cap, so a byte cut would split
    // it and a refusal would drop the row.
    let straddle = |cap: usize| format!("{}é tail", "a".repeat(cap - 1));
    let full_title = format!("{}é", "t".repeat(MAX_TITLE_BYTES - 2));
    let mut e = commented(&actor, 0, &[], &[]);
    e.author_id = author.clone();
    e.title = full_title.clone();
    e.body = straddle(MAX_BODY_BYTES);
    e.actor_handle = straddle(MAX_ACTOR_HANDLE_BYTES);
    e.repository = straddle(MAX_REPOSITORY_BYTES);
    e.file = straddle(MAX_FILE_BYTES);
    e.merge_request_id = straddle(MAX_SUBJECT_BYTES);
    deliver(&svc, &pool, &event_id, commented_fan(e)).await;

    let rows = review_rows(&pool, &author).await;
    assert_eq!(rows.len(), 1, "an over-cap payload is cut, never dropped");
    let (_, title, body, handle, repository, subject, _, file, _) = &rows[0];
    assert_eq!(*title, full_title, "a {MAX_TITLE_BYTES}-byte title fits whole");
    let cut_to = |cap: usize| "a".repeat(cap - 1);
    assert_eq!(*body, cut_to(MAX_BODY_BYTES));
    assert_eq!(*handle, cut_to(MAX_ACTOR_HANDLE_BYTES));
    assert_eq!(*repository, cut_to(MAX_REPOSITORY_BYTES));
    assert_eq!(*file, cut_to(MAX_FILE_BYTES));
    assert_eq!(*subject, cut_to(MAX_SUBJECT_BYTES));

    // A title past the cap (review's cap could grow) is cut the same way.
    let author2 = unique_user(&pool).await;
    let mut e2 = commented(&actor, 0, &[], &[]);
    e2.author_id = author2.clone();
    e2.title = straddle(MAX_TITLE_BYTES);
    deliver(&svc, &pool, &unique_user(&pool).await, commented_fan(e2)).await;
    let rows2 = review_rows(&pool, &author2).await;
    assert_eq!(rows2.len(), 1);
    assert_eq!(rows2[0].1, cut_to(MAX_TITLE_BYTES));

    cleanup(&pool, &[&author, &author2, &actor]).await;
}

/// Emits one durable event in its own committed transaction.
async fn emit<T: serde::Serialize>(ctx: &crate::Context, pool: &PgPool, topic: &bus::EventType<T>, e: &T) {
    let mut tx = pool.begin().await.unwrap();
    ctx.bus().emit_tx(AnyTx::new(&mut *tx), topic, e).await.unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn a_redelivered_review_inserts_nothing() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let author = unique_user(&pool).await;
    let actor = unique_user(&pool).await;
    let other = unique_user(&pool).await;
    let event_id = unique_user(&pool).await;

    let mut e = reviewed(reviewapi::VERDICT_COMMENT, &[]);
    e.author_id = author.clone();
    e.actor_id = actor.clone();
    e.reviewer_ids = vec![other.clone()];
    deliver(&svc, &pool, &event_id, reviewed_fan(e.clone())).await;
    deliver(&svc, &pool, &event_id, reviewed_fan(e)).await;

    assert_eq!(review_rows(&pool, &author).await.len(), 1);
    assert_eq!(review_rows(&pool, &other).await.len(), 1);

    cleanup(&pool, &[&author, &actor, &other]).await;
}

/// The events of one review with three drafts, as review emits them, through the plane: one
/// row each for the author, the other reviewer and the mentioned user, on the review's own
/// event.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_review_with_drafts_writes_one_row_per_recipient() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    for sub in [REVIEW_COMMENTED_SUB, REVIEW_REVIEWED_SUB] {
        reset_subscription(&pool, sub.id).await;
    }
    let (ctx, _svc, transport) = wired_for_delivery(&pool).await;
    let author = unique_user(&pool).await;
    let actor = unique_user(&pool).await;
    let other = unique_user(&pool).await;
    let mentioned = unique_user(&pool).await;
    let reviewers = [actor.as_str(), other.as_str()];

    for _ in 0..3 {
        let mut e = commented(&actor, 0, &reviewers, &[mentioned.as_str()]);
        e.author_id = author.clone();
        e.review_id = "rv-3".into();
        emit(&ctx, &pool, &reviewevents::COMMENTED, &e).await;
    }
    // No body: the rows carry no quote and no file, so the portal links the merge request.
    let mut e = reviewed(reviewapi::VERDICT_REQUEST_CHANGES, &[mentioned.as_str()]);
    e.author_id = author.clone();
    e.actor_id = actor.clone();
    e.body = String::new();
    e.comment_id = String::new();
    e.review_id = "rv-3".into();
    e.comment_count = 3;
    e.reviewer_ids = ids(&reviewers);
    emit(&ctx, &pool, &reviewevents::REVIEWED, &e).await;
    transport.deliver_all().await.unwrap();

    for (user, kind) in [
        (&author, KIND_REVIEW_CHANGES_REQUESTED),
        (&other, KIND_REVIEW_COMMENTED),
        (&mentioned, KIND_REVIEW_MENTIONED),
    ] {
        let rows = review_rows(&pool, user).await;
        let got: Vec<(&str, &str, &str)> = rows
            .iter()
            .map(|r| (r.0.as_str(), r.2.as_str(), r.7.as_str()))
            .collect();
        assert_eq!(got, vec![(kind, "", "")]);
    }
    assert!(review_rows(&pool, &actor).await.is_empty(), "the actor gets nothing");

    cleanup(&pool, &[&author, &actor, &other, &mentioned]).await;
}

/// Each of the seven `review.*` topics, emitted once through the plane, lands as its own row:
/// a topic wired to the wrong fan, or not wired at all, misses its recipient's expected kind.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_emitted_review_event_reaches_the_inbox_through_its_subscription() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    // Fresh cursors, so `wired_for_delivery`'s first pass reconciles them BEFORE the emits.
    for sub in [
        REVIEW_OPENED_SUB,
        REVIEW_UPDATED_SUB,
        REVIEW_COMMENTED_SUB,
        REVIEW_REVIEWED_SUB,
        REVIEW_CLOSED_SUB,
        REVIEW_REOPENED_SUB,
        REVIEW_MERGED_SUB,
    ] {
        reset_subscription(&pool, sub.id).await;
    }
    let (ctx, _svc, transport) = wired_for_delivery(&pool).await;
    // One author per topic, so each row is traceable to the one event that made it.
    let mut authors = Vec::new();
    for _ in 0..7 {
        authors.push(unique_user(&pool).await);
    }
    let opened_reviewer = unique_user(&pool).await;
    let ready_reviewer = unique_user(&pool).await;
    let commenter = unique_user(&pool).await;
    let edited_reviewer = unique_user(&pool).await;

    let mut e = opened(0, &[opened_reviewer.as_str()]);
    e.author_id = authors[0].clone();
    emit(&ctx, &pool, &reviewevents::OPENED, &e).await;

    let mut e = updated(Change::Ready, 0, &authors[1], &[ready_reviewer.as_str()], &[]);
    e.author_id = authors[1].clone();
    emit(&ctx, &pool, &reviewevents::UPDATED, &e).await;

    let mut e = updated(Change::Edited, 0, &authors[1], &[edited_reviewer.as_str()], &[]);
    e.author_id = authors[1].clone();
    emit(&ctx, &pool, &reviewevents::UPDATED, &e).await;

    let mut e = commented(&commenter, 0, &[commenter.as_str()], &[]);
    e.author_id = authors[2].clone();
    emit(&ctx, &pool, &reviewevents::COMMENTED, &e).await;

    let mut e = reviewed(reviewapi::VERDICT_APPROVE, &[]);
    e.author_id = authors[3].clone();
    emit(&ctx, &pool, &reviewevents::REVIEWED, &e).await;

    let closed = reviewevents::Closed {
        merge_request_id: "mr-1".into(),
        repository: "repo-1".into(),
        number: 3,
        title: "Add the thing".into(),
        author_id: authors[4].clone(),
        actor_id: REVIEWER.into(),
        actor_handle: "Reviewer#0002".into(),
    };
    emit(&ctx, &pool, &reviewevents::CLOSED, &closed).await;

    let reopened = reviewevents::Reopened {
        merge_request_id: "mr-1".into(),
        repository: "repo-1".into(),
        number: 3,
        title: "Add the thing".into(),
        author_id: authors[5].clone(),
        actor_id: REVIEWER.into(),
        actor_handle: "Reviewer#0002".into(),
    };
    emit(&ctx, &pool, &reviewevents::REOPENED, &reopened).await;

    let merged = reviewevents::Merged {
        merge_request_id: "mr-1".into(),
        repository: "repo-1".into(),
        number: 3,
        title: "Add the thing".into(),
        author_id: authors[6].clone(),
        target_branch: "main".into(),
        source_branch: "feature".into(),
        description: "Details".into(),
        source_head: "s".into(),
        target_head: "t".into(),
        merged_by_id: None,
        merged_by_handle: String::new(),
        into_default_branch: true,
        merge_revision: String::new(),
    };
    emit(&ctx, &pool, &reviewevents::MERGED, &merged).await;

    transport.deliver_all().await.unwrap();

    let expected = [
        ("review.opened", opened_reviewer.as_str(), KIND_REVIEW_REQUESTED),
        ("review.updated", ready_reviewer.as_str(), KIND_REVIEW_REQUESTED),
        ("review.commented", authors[2].as_str(), KIND_REVIEW_COMMENTED),
        ("review.reviewed", authors[3].as_str(), KIND_REVIEW_APPROVED),
        ("review.closed", authors[4].as_str(), KIND_REVIEW_CLOSED),
        ("review.reopened", authors[5].as_str(), KIND_REVIEW_REOPENED),
        ("review.merged", authors[6].as_str(), KIND_REVIEW_MERGED),
    ];
    for (topic, recipient, kind) in expected {
        let rows: Vec<(String, i64)> = review_rows(&pool, recipient)
            .await
            .into_iter()
            .map(|r| (r.0, r.6))
            .collect();
        assert_eq!(
            rows,
            vec![(kind.to_string(), 3)],
            "{topic} is wired to the inbox and stores the number"
        );
    }
    for (i, author) in authors[..2].iter().enumerate() {
        assert!(
            review_rows(&pool, author).await.is_empty(),
            "author {i} acted and gets nothing"
        );
    }
    assert!(
        review_rows(&pool, &commenter).await.is_empty(),
        "the commenter gets nothing"
    );
    assert!(
        review_rows(&pool, &edited_reviewer).await.is_empty(),
        "an edit writes no row"
    );

    let mut users: Vec<&str> = authors.iter().map(String::as_str).collect();
    users.extend([
        opened_reviewer.as_str(),
        ready_reviewer.as_str(),
        commenter.as_str(),
        edited_reviewer.as_str(),
    ]);
    cleanup(&pool, &users).await;
    for author in &authors {
        let _ = asyncevents::testing::cleanup_events(&pool, "author_id", author).await;
    }
}
