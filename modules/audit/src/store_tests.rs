//! Live-Postgres tests of the audit log readers (the local DB is the test DB, via
//! `testdb`): the per-topic derivation of every logged topic and of malformed payloads
//! (H11) and both time formats (H12); the pages are in `store_page_tests.rs`. Every
//! fixture carries a per-test-unique marker and deletes its own rows, so rows other runs
//! or a dev fleet left in the shared `audit.log` never change an assertion.

use std::collections::HashSet;

use serde_json::{json, Value};
use sqlx::PgPool;

use controlplane::events::AdminAction;
use serde::Serialize;

use super::*;
use crate::{Audit, Context, Module};

#[path = "store_page_tests.rs"]
mod pages;

/// A fixture payload as the producer writes it: the contract struct serialized, so a
/// renamed contract field breaks the derivation here instead of drawing "—" on the page.
fn payload(event: impl Serialize) -> Value {
    serde_json::to_value(event).expect("a contract event serializes")
}

fn admin(actor: &str, action: &str, target: &str, detail: &str) -> Value {
    payload(AdminAction {
        actor: actor.into(),
        action: action.into(),
        target: target.into(),
        detail: detail.into(),
    })
}

fn wallet(user_id: &str, currency: &str, delta: i64, balance_after: i64, reason: &str, ledger_id: &str) -> Value {
    payload(walletevents::Changed {
        user_id: user_id.into(),
        currency: currency.into(),
        delta,
        balance_after,
        reason: reason.into(),
        ledger_id: ledger_id.into(),
    })
}

async fn test_pool() -> Option<PgPool> {
    let pool = testdb::test_pool().await?;
    Audit::new()
        .migrate(&Context::with_db(pool.clone()))
        .await
        .expect("migrate audit schema");
    Some(pool)
}

/// A per-test-unique marker, placed in every fixture's ids so a search finds only them.
async fn marker(pool: &PgPool) -> String {
    sqlx::query_scalar("SELECT 'mk' || replace(gen_random_uuid()::text, '-', '')")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Inserts one ledger row `age_s` seconds old and returns its id.
async fn insert(pool: &PgPool, topic: &str, payload: &Value, age_s: f64) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO audit.log (topic, payload, at) \
         VALUES ($1, $2::jsonb, now() - make_interval(secs => $3)) RETURNING id",
    )
    .bind(topic)
    .bind(payload.to_string())
    .bind(age_s)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn delete(pool: &PgPool, ids: &[i64]) {
    sqlx::query("DELETE FROM audit.log WHERE id = ANY($1)")
        .bind(ids)
        .execute(pool)
        .await
        .unwrap();
}

/// The derived `(time, actor, topic, action, target, detail)` of one row, through the
/// same SQL the readers use.
async fn derived(pool: &PgPool, id: i64) -> (String, String, String, String, String, String) {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT at_text, actor, topic, action, target, detail FROM ({}) r WHERE id = $1",
        derived_rows()
    )))
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn utc_today(pool: &PgPool) -> String {
    sqlx::query_scalar("SELECT (now() AT TIME ZONE 'UTC')::date::text")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[test]
fn topic_options_are_the_logged_topics() {
    assert_eq!(topic_options(), DURABLE_TOPICS);
    assert_eq!(topic_options().len(), 35);
}

#[test]
fn contains_pattern_takes_the_needle_literally() {
    assert_eq!(contains_pattern("ab"), "%ab%");
    assert_eq!(contains_pattern(r"a%b_c\d"), r"%a\%b\_c\\d%");
}

/// H11: each logged topic derives actor, action, target and detail from its payload
/// (field names from `api/*/events` and `controlplane::events::AdminAction`); the config
/// value never shows.
#[tokio::test(flavor = "multi_thread")]
async fn derives_every_logged_topic() {
    let Some(pool) = test_pool().await else { return };
    let m = marker(&pool).await;
    let p = format!("p-{m}");
    let cases: Vec<(&str, Value, [String; 4])> = vec![
        (
            "admin.action",
            admin(&format!("op-{m}"), "wallet.credit", &format!("user:{p}"), "ok"),
            [
                format!("op-{m}"),
                "wallet.credit".into(),
                format!("user:{p}"),
                "ok".into(),
            ],
        ),
        (
            "character.created",
            payload(charactersevents::Created {
                character_id: format!("c-{m}"),
                user_id: p.clone(),
                name: "Aria".into(),
                class: "mage".into(),
            }),
            [
                SYSTEM_ACTOR.into(),
                "created".into(),
                format!("character:c-{m}"),
                "Aria · mage".into(),
            ],
        ),
        (
            "character.deleted",
            payload(charactersevents::Deleted {
                character_id: format!("c-{m}"),
                user_id: p.clone(),
            }),
            [
                SYSTEM_ACTOR.into(),
                "deleted".into(),
                format!("character:c-{m}"),
                format!("user:{p}"),
            ],
        ),
        (
            "user.registered",
            payload(accountsevents::UserRegistered {
                user_id: p.clone(),
                display_name: "Neo".into(),
                provider: "guest".into(),
            }),
            [
                SYSTEM_ACTOR.into(),
                "registered".into(),
                format!("user:{p}"),
                "Neo · guest".into(),
            ],
        ),
        (
            "user.promoted",
            payload(accountsevents::UserPromoted {
                user_id: p.clone(),
                from_provider: "guest".into(),
                to_provider: "epic".into(),
            }),
            [
                SYSTEM_ACTOR.into(),
                "promoted".into(),
                format!("user:{p}"),
                "guest → epic".into(),
            ],
        ),
        (
            "user.deleted",
            payload(accountsevents::UserDeleted {
                user_id: p.clone(),
                handle: "Neo#1234".into(),
            }),
            [
                SYSTEM_ACTOR.into(),
                "deleted".into(),
                format!("user:{p}"),
                "Neo#1234".into(),
            ],
        ),
        (
            "config.changed",
            payload(configevents::Changed {
                namespace: format!("ns-{m}"),
                key: "motd".into(),
                value: Some("SECRET-VALUE".into()),
                operation: "update".into(),
                revision: 42,
            }),
            [
                SYSTEM_ACTOR.into(),
                "changed".into(),
                format!("ns-{m}/motd"),
                "update · rev 42".into(),
            ],
        ),
        (
            "match.finished",
            payload(matchevents::Finished {
                match_id: format!("mt-{m}"),
                winner: "red".into(),
                loser: "blue".into(),
            }),
            [
                SYSTEM_ACTOR.into(),
                "finished".into(),
                format!("match:mt-{m}"),
                "winner red · loser blue".into(),
            ],
        ),
        (
            "wallet.changed",
            wallet(&p, "gold", 50, 150, "quest", "l1"),
            [
                SYSTEM_ACTOR.into(),
                "changed".into(),
                format!("user:{p}"),
                "+50 gold · quest".into(),
            ],
        ),
        (
            "friend.requested",
            payload(friendsevents::Requested {
                edge_id: format!("e-{m}"),
                requester_id: p.clone(),
                requester_handle: "A#1".into(),
                addressee_id: "q".into(),
                addressee_handle: "B#2".into(),
            }),
            [
                SYSTEM_ACTOR.into(),
                "requested".into(),
                format!("friendship:e-{m}"),
                "A#1 → B#2".into(),
            ],
        ),
        (
            "friend.accepted",
            payload(friendsevents::Accepted {
                edge_id: format!("e-{m}"),
                requester_id: p.clone(),
                requester_handle: "A#1".into(),
                addressee_id: "q".into(),
                addressee_handle: "B#2".into(),
            }),
            [
                SYSTEM_ACTOR.into(),
                "accepted".into(),
                format!("friendship:e-{m}"),
                "A#1 → B#2".into(),
            ],
        ),
        (
            "friend.removed",
            payload(friendsevents::Removed {
                edge_id: format!("e-{m}"),
                actor_id: p.clone(),
                actor_handle: "A#1".into(),
                other_id: "q".into(),
                other_handle: "B#2".into(),
                reason: friendsevents::REASON_UNFRIENDED.into(),
            }),
            [
                SYSTEM_ACTOR.into(),
                "removed".into(),
                format!("friendship:e-{m}"),
                "unfriended · A#1 → B#2".into(),
            ],
        ),
        (
            "group.created",
            payload(groupsevents::Created {
                group_id: format!("g-{m}"),
                name: "Guild".into(),
                creator_id: p.clone(),
                join_policy: "open".into(),
            }),
            [
                SYSTEM_ACTOR.into(),
                "created".into(),
                format!("group:g-{m}"),
                "Guild · open".into(),
            ],
        ),
        (
            "group.member_joined",
            payload(groupsevents::MemberJoined {
                group_id: format!("g-{m}"),
                user_id: p.clone(),
                role: "member".into(),
            }),
            [
                SYSTEM_ACTOR.into(),
                "member_joined".into(),
                format!("group:g-{m}"),
                format!("user:{p} · member"),
            ],
        ),
        (
            "group.member_left",
            payload(groupsevents::MemberLeft {
                group_id: format!("g-{m}"),
                user_id: p.clone(),
                actor_id: p.clone(),
                reason: "left".into(),
            }),
            [
                SYSTEM_ACTOR.into(),
                "member_left".into(),
                format!("group:g-{m}"),
                format!("user:{p} · left"),
            ],
        ),
        (
            "group.role_changed",
            payload(groupsevents::RoleChanged {
                group_id: format!("g-{m}"),
                user_id: p.clone(),
                role: "officer".into(),
                actor_kind: "operator".into(),
                actor_id: "op".into(),
            }),
            [
                SYSTEM_ACTOR.into(),
                "role_changed".into(),
                format!("group:g-{m}"),
                format!("user:{p} → officer"),
            ],
        ),
        (
            "lorehub.branch_pushed",
            payload(lorehubevents::BranchPushed {
                repository: format!("r-{m}"),
                branch: "b1".into(),
                branch_name: "main".into(),
                previous_head: "h1".into(),
                head: "h2".into(),
                pushed_by: Some(p.clone()),
                revision_number: Some(3),
                first_push: false,
                revisions: Vec::new(),
                revisions_truncated: false,
                on_default_branch: false,
            }),
            [
                SYSTEM_ACTOR.into(),
                "branch_pushed".into(),
                format!("repository:r-{m}"),
                "main → h2".into(),
            ],
        ),
        (
            "lorehub.branch_created",
            payload(lorehubevents::BranchCreated {
                repository: format!("r-{m}"),
                branch: "b1".into(),
                branch_name: "main".into(),
                head: "h1".into(),
                pushed_by: None,
                seeded: false,
                revisions: Vec::new(),
                revisions_truncated: false,
                on_default_branch: false,
            }),
            [
                SYSTEM_ACTOR.into(),
                "branch_created".into(),
                format!("repository:r-{m}"),
                "main · h1".into(),
            ],
        ),
        (
            "lorehub.branch_deleted",
            payload(lorehubevents::BranchDeleted {
                repository: format!("r-{m}"),
                branch: "b1".into(),
                branch_name: "feature".into(),
                last_head: "h3".into(),
            }),
            [
                SYSTEM_ACTOR.into(),
                "branch_deleted".into(),
                format!("repository:r-{m}"),
                "feature · h3".into(),
            ],
        ),
        (
            "lorehub.lock_changed",
            payload(lorehubevents::LockChanged {
                repository: format!("r-{m}"),
                branch: "b1".into(),
                path: "a/b.umap".into(),
                hash: "h4".into(),
                owner: p.clone(),
                locked: true,
            }),
            [
                SYSTEM_ACTOR.into(),
                "lock_changed".into(),
                format!("repository:r-{m}"),
                format!("locked · a/b.umap · {p}"),
            ],
        ),
        (
            "lorehub.lock_changed",
            payload(lorehubevents::LockChanged {
                repository: format!("r-{m}"),
                branch: "b1".into(),
                path: "a/b.umap".into(),
                hash: "h4".into(),
                owner: p.clone(),
                locked: false,
            }),
            [
                SYSTEM_ACTOR.into(),
                "lock_changed".into(),
                format!("repository:r-{m}"),
                format!("unlocked · a/b.umap · {p}"),
            ],
        ),
        (
            "lorehub.repository_changed",
            payload(lorehubevents::RepositoryChanged {
                repository: format!("r-{m}"),
                name: "game".into(),
                change: lorehubevents::CHANGE_UNREGISTERED.into(),
                by: p.clone(),
            }),
            [
                SYSTEM_ACTOR.into(),
                "repository_changed".into(),
                format!("repository:r-{m}"),
                format!("unregistered · game · {p}"),
            ],
        ),
        (
            "review.opened",
            payload(reviewevents::Opened {
                merge_request_id: format!("mr-{m}"),
                repository: format!("r-{m}"),
                number: 3,
                source_branch: "b1".into(),
                target_branch: "b2".into(),
                title: "Forest".into(),
                description: "Trees".into(),
                author_id: p.clone(),
                author_handle: "Ann#0001".into(),
                draft: 0,
                reviewer_ids: vec![],
            }),
            [
                SYSTEM_ACTOR.into(),
                "opened".into(),
                format!("merge_request:mr-{m}"),
                "Forest · Ann#0001".into(),
            ],
        ),
        (
            "review.updated",
            payload(reviewevents::Updated {
                merge_request_id: format!("mr-{m}"),
                change: reviewevents::Change::Ready,
                repository: format!("r-{m}"),
                number: 3,
                title: "Forest".into(),
                author_id: p.clone(),
                actor_id: p.clone(),
                actor_handle: "Ann#0001".into(),
                draft: 0,
                reviewer_ids: vec![],
                added_reviewer_ids: vec![],
                description: "Trees".into(),
            }),
            [
                SYSTEM_ACTOR.into(),
                "updated".into(),
                format!("merge_request:mr-{m}"),
                "ready · Ann#0001".into(),
            ],
        ),
        (
            "review.commented",
            payload(reviewevents::Commented {
                merge_request_id: format!("mr-{m}"),
                repository: format!("r-{m}"),
                number: 3,
                title: "Forest".into(),
                author_id: p.clone(),
                comment_id: "c1".into(),
                thread_root: String::new(),
                actor_id: p.clone(),
                actor_handle: "Bob#0002".into(),
                body: "nice".into(),
                file: "a.txt".into(),
                line: 3,
                revision: "h1".into(),
                draft: 0,
                reviewer_ids: Vec::new(),
                mentioned_ids: Vec::new(),
                side: "new".into(),
                review_id: String::new(),
            }),
            [
                SYSTEM_ACTOR.into(),
                "commented".into(),
                format!("merge_request:mr-{m}"),
                "Bob#0002 · Forest".into(),
            ],
        ),
        (
            "review.reviewed",
            payload(reviewevents::Reviewed {
                merge_request_id: format!("mr-{m}"),
                repository: format!("r-{m}"),
                number: 3,
                title: "Forest".into(),
                author_id: p.clone(),
                actor_id: p.clone(),
                actor_handle: "Bob#0002".into(),
                verdict: "approve".into(),
                body: String::new(),
                comment_id: String::new(),
                mentioned_ids: Vec::new(),
                review_id: "rv1".into(),
                comment_count: 0,
                reviewer_ids: Vec::new(),
            }),
            [
                SYSTEM_ACTOR.into(),
                "reviewed".into(),
                format!("merge_request:mr-{m}"),
                "approve · Bob#0002".into(),
            ],
        ),
        (
            "review.closed",
            payload(reviewevents::Closed {
                merge_request_id: format!("mr-{m}"),
                repository: format!("r-{m}"),
                number: 3,
                title: "Forest".into(),
                author_id: p.clone(),
                actor_id: p.clone(),
                actor_handle: "Bob#0002".into(),
            }),
            [
                SYSTEM_ACTOR.into(),
                "closed".into(),
                format!("merge_request:mr-{m}"),
                "Bob#0002 · Forest".into(),
            ],
        ),
        (
            "review.reopened",
            payload(reviewevents::Reopened {
                merge_request_id: format!("mr-{m}"),
                repository: format!("r-{m}"),
                number: 3,
                title: "Forest".into(),
                author_id: p.clone(),
                actor_id: p.clone(),
                actor_handle: "Ann#0001".into(),
            }),
            [
                SYSTEM_ACTOR.into(),
                "reopened".into(),
                format!("merge_request:mr-{m}"),
                "Ann#0001 · Forest".into(),
            ],
        ),
        (
            "review.merged",
            payload(reviewevents::Merged {
                merge_request_id: format!("mr-{m}"),
                repository: format!("r-{m}"),
                number: 3,
                title: "Forest".into(),
                author_id: p.clone(),
                target_branch: "b2".into(),
                source_branch: "b1".into(),
                description: "Trees".into(),
                source_head: "h1".into(),
                target_head: "h2".into(),
                merged_by_id: None,
                merged_by_handle: String::new(),
                into_default_branch: true,
                merge_revision: String::new(),
            }),
            [
                SYSTEM_ACTOR.into(),
                "merged".into(),
                format!("merge_request:mr-{m}"),
                "Forest · h2".into(),
            ],
        ),
        (
            "store.order_paid",
            payload(storeevents::OrderPaid {
                order_id: format!("o-{m}"),
                user_id: p.clone(),
                currency: "EUR".into(),
                total: 4200,
                lines: Vec::new(),
                delivery: None,
                company_id: None,
            }),
            [
                SYSTEM_ACTOR.into(),
                "order_paid".into(),
                format!("order:o-{m}"),
                "4200 EUR".into(),
            ],
        ),
        (
            "store.order_refunded",
            payload(storeevents::OrderRefunded {
                order_id: format!("o-{m}"),
                reason: storeevents::RefundReason::Chargeback,
                lines: Vec::new(),
            }),
            [
                SYSTEM_ACTOR.into(),
                "order_refunded".into(),
                format!("order:o-{m}"),
                "chargeback".into(),
            ],
        ),
        (
            "store.partial_refund_settled",
            payload(storeevents::PartialRefundSettled {
                refund_id: format!("pr-{m}"),
                key: format!("k-{m}"),
                order_id: format!("o-{m}"),
                user_id: p.clone(),
                outcome: storeevents::PartialRefundOutcome::Made,
                currency: "EUR".into(),
                lines_amount: 4200,
                delivery_amount: 500,
                lines: Vec::new(),
                card_share: None,
                extras_amount: None,
            }),
            [
                SYSTEM_ACTOR.into(),
                "partial_refund_settled".into(),
                format!("order:o-{m}"),
                "made · 4200 + 500 EUR".into(),
            ],
        ),
        (
            "store.company_approval_changed",
            payload(storeevents::CompanyApprovalChanged {
                approval_id: format!("a-{m}"),
                company_id: format!("c-{m}"),
                user_id: p.clone(),
                revision: 2,
                state: storeevents::CompanyApprovalState::Waiting,
            }),
            [
                SYSTEM_ACTOR.into(),
                "company_approval_changed".into(),
                format!("approval:a-{m}"),
                format!("waiting · rev 2 · user:{p}"),
            ],
        ),
        (
            "store.order_short_of_stock",
            payload(storeevents::OrderShortOfStock {
                order_id: format!("o-{m}"),
                user_id: p.clone(),
            }),
            [
                SYSTEM_ACTOR.into(),
                "order_short_of_stock".into(),
                format!("order:o-{m}"),
                format!("user:{p}"),
            ],
        ),
        (
            "shipping.status_changed",
            payload(shippingevents::StatusChanged {
                order_id: format!("o-{m}"),
                user_id: p.clone(),
                status: shippingevents::Status::Shipped,
                tracking: "TRK1".into(),
            }),
            [
                SYSTEM_ACTOR.into(),
                "status_changed".into(),
                format!("order:o-{m}"),
                "shipped · TRK1".into(),
            ],
        ),
        (
            "opinions.totals_changed",
            payload(opinionsevents::TotalsChanged {
                product_id: format!("p-{m}"),
                revision: 3,
                stars_1: 1,
                stars_2: 0,
                stars_3: 0,
                stars_4: 2,
                stars_5: 12,
            }),
            [
                SYSTEM_ACTOR.into(),
                "totals_changed".into(),
                format!("product:p-{m}"),
                "stars 1 · 0 · 0 · 2 · 12".into(),
            ],
        ),
    ];
    let covered: HashSet<&str> = cases.iter().map(|(t, _, _)| *t).collect();
    let logged: HashSet<&str> = DURABLE_TOPICS.iter().copied().collect();
    assert_eq!(covered, logged, "every logged topic has a derivation case");

    let mut ids = Vec::new();
    for (topic, payload, _) in &cases {
        ids.push(insert(&pool, topic, payload, 0.0).await);
    }
    // A negative wallet delta keeps its own sign.
    let debit = wallet(&p, "gems", -20, 0, "shop", "l2");
    let debit_id = insert(&pool, "wallet.changed", &debit, 0.0).await;
    let mut got = Vec::new();
    for id in &ids {
        got.push(derived(&pool, *id).await);
    }
    let debit_row = derived(&pool, debit_id).await;
    ids.push(debit_id);
    delete(&pool, &ids).await;

    for ((topic, _, want), (_, actor, got_topic, action, target, detail)) in cases.iter().zip(&got) {
        assert_eq!(got_topic, topic);
        assert_eq!(
            [actor, action, target, detail],
            [&want[0], &want[1], &want[2], &want[3]],
            "{topic}"
        );
        assert!(
            !target.contains("SECRET") && !detail.contains("SECRET"),
            "{topic} leaks the config value"
        );
    }
    assert_eq!(debit_row.5, "-20 gems · shop");
}

/// D7: a `friend.removed` with `reason = "operator-removed"` reads "removed by operator" and
/// names both users (neither acted); every other reason keeps `<reason> · <actor> → <other>`.
#[tokio::test(flavor = "multi_thread")]
async fn friend_removed_operator_reason_names_both_users() {
    assert_eq!(
        OPERATOR_REMOVED,
        friendsevents::REASON_OPERATOR_REMOVED,
        "audit's literal drifted"
    );
    let Some(pool) = test_pool().await else { return };
    let m = marker(&pool).await;
    let removed = |reason: &str| {
        payload(friendsevents::Removed {
            edge_id: format!("e-{m}"),
            actor_id: "p1".into(),
            actor_handle: "A#1".into(),
            other_id: "p2".into(),
            other_handle: "B#2".into(),
            reason: reason.into(),
        })
    };
    let operator = insert(
        &pool,
        "friend.removed",
        &removed(friendsevents::REASON_OPERATOR_REMOVED),
        0.0,
    )
    .await;
    let unfriended = insert(&pool, "friend.removed", &removed(friendsevents::REASON_UNFRIENDED), 0.0).await;
    let (operator_row, unfriended_row) = (derived(&pool, operator).await, derived(&pool, unfriended).await);
    delete(&pool, &[operator, unfriended]).await;

    assert_eq!(operator_row.5, "removed by operator · A#1 ↔ B#2");
    assert_eq!(operator_row.3, "removed");
    assert_eq!(operator_row.4, format!("friendship:e-{m}"));
    assert_eq!(unfriended_row.5, "unfriended · A#1 → B#2");
}

/// H11: a payload missing its keys, with empty keys, or not an object at all derives "—"
/// for each missing value instead of failing the read; a topic with no derivation arm
/// shows "—" target and detail.
#[tokio::test(flavor = "multi_thread")]
async fn malformed_payloads_derive_dashes() {
    let Some(pool) = test_pool().await else { return };
    let m = marker(&pool).await;
    let shapes = [json!({}), json!([1, 2]), json!("text"), json!(null), json!(7)];
    let mut ids = Vec::new();
    for topic in DURABLE_TOPICS {
        for shape in &shapes {
            ids.push((*topic, insert(&pool, topic, shape, 0.0).await));
        }
    }
    let unknown = format!("test.{m}");
    ids.push((
        unknown.as_str(),
        insert(&pool, &unknown, &json!({"user_id": "x"}), 0.0).await,
    ));
    let empty_admin = admin("", "", "", "");
    ids.push(("admin.action", insert(&pool, "admin.action", &empty_admin, 0.0).await));
    let mut got = Vec::new();
    for (topic, id) in &ids {
        got.push((*topic, derived(&pool, *id).await));
    }
    delete(&pool, &ids.iter().map(|(_, id)| *id).collect::<Vec<_>>()).await;

    for (topic, (_, actor, _, action, target, detail)) in got {
        assert_eq!(target, MISSING, "{topic}");
        // A summary keeps its separators and literal words; every payload value is "—".
        assert!(detail.contains(MISSING), "{topic}: {detail}");
        for word in detail.split([' ', '·', '→']).filter(|w| !w.is_empty()) {
            assert!(
                [MISSING, "rev", "winner", "loser", "+", "stars"].contains(&word),
                "{topic}: unexpected {word:?} in {detail:?}"
            );
        }
        if topic == "admin.action" {
            assert_eq!(
                (actor.as_str(), action.as_str(), detail.as_str()),
                (MISSING, MISSING, MISSING)
            );
        } else {
            assert_eq!(actor, SYSTEM_ACTOR, "{topic}");
            assert_eq!(action, topic.split_once('.').unwrap().1, "{topic}");
        }
    }
}

/// H12: a row of today's UTC day shows `HH:MM:SS`, an older one `Mon DD HH:MM`, both
/// UTC. Retried when the UTC day turns during the test, so no real-clock race decides it.
#[tokio::test(flavor = "multi_thread")]
async fn time_shows_clock_today_and_date_before() {
    let Some(pool) = test_pool().await else { return };
    let m = marker(&pool).await;
    for _ in 0..3 {
        let day = utc_today(&pool).await;
        let payload = admin(&format!("op-{m}"), "a", "t", "d");
        let today = insert(&pool, "admin.action", &payload, 0.0).await;
        let older = insert(&pool, "admin.action", &payload, 3.0 * 86400.0).await;
        let (today_text, older_text) = (derived(&pool, today).await.0, derived(&pool, older).await.0);
        let want: (String, String) = sqlx::query_as(
            "SELECT (SELECT to_char(at AT TIME ZONE 'UTC', 'HH24:MI:SS') FROM audit.log WHERE id = $1), \
                    (SELECT to_char(at AT TIME ZONE 'UTC', 'Mon DD HH24:MI') FROM audit.log WHERE id = $2)",
        )
        .bind(today)
        .bind(older)
        .fetch_one(&pool)
        .await
        .unwrap();
        let turned = utc_today(&pool).await != day;
        delete(&pool, &[today, older]).await;
        if turned {
            continue;
        }
        assert_eq!((today_text.clone(), older_text.clone()), want);
        let clock = |s: &str| {
            s.len() == 8
                && s.chars()
                    .enumerate()
                    .all(|(i, c)| if i == 2 || i == 5 { c == ':' } else { c.is_ascii_digit() })
        };
        assert!(clock(&today_text), "{today_text}");
        let (mon, rest) = older_text.split_at(3);
        assert!(mon.chars().all(|c| c.is_ascii_alphabetic()), "{older_text}");
        assert_eq!(rest.len(), 9, "{older_text}");
        return;
    }
    panic!("the UTC day turned on every attempt");
}
