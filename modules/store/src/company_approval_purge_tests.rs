use std::sync::Arc;

use bus::{AnyTx, Delivery, StartPosition, TxHandler};
use lifecycle::{Context, Module};
use opsapi::Status;
use storeapi::{
    ApprovalState, ApprovalVerdict, CHECKOUT_KEY_USED, COMPANY_APPROVALS_NOT_ALLOWED, COMPANY_APPROVAL_CHANGED,
    COMPANY_NOT_ALLOWED,
};

use super::{empty_ended_on, purge_user, REQUESTS_PER_FIRE, USER_DELETED_SUB};
use crate::checkout_code_tests::{conflict, pid, wait_blocked_by};
use crate::company_approval_decisions::tests::{decide, give_roles, MANAGER};
use crate::company_approvals::changes_tests::{again, wait_queued};
use crate::company_approvals::tests::setup;
use crate::company_approvals::ApprovalRequest;
use crate::company_checkout::tests::anna;
use crate::company_prices::tests::{provide, told, BUYER, COMPANY};
use crate::delivery::tests::CURRENCY;
use crate::media::tests::fire;
use crate::order_tests::line;
use crate::ratings::tests::Subscribed;
use crate::vat::tests::Kit;
use crate::StoreModule;

const DAY: f64 = 86_400.0;

/// What the module does with `user.deleted`.
fn on_deleted(k: &Kit) -> Arc<dyn TxHandler> {
    let transport = Arc::new(Subscribed::default());
    let ctx = Context::with_db_and_transport(k.pool.clone(), transport.clone());
    let m = StoreModule::new();
    m.register(&ctx).unwrap();
    provide(&ctx);
    m.init(&ctx).unwrap();
    let subscribed = transport.0.lock().unwrap();
    let (spec, _, handler) = subscribed
        .iter()
        .find(|(_, topic, _)| topic == "user.deleted")
        .expect("store reads the deleted accounts");
    assert_eq!(spec.id, USER_DELETED_SUB.id);
    assert!(matches!(spec.start, StartPosition::Genesis));
    handler.clone()
}

async fn delete(k: &Kit, handler: &Arc<dyn TxHandler>, user: &str) {
    let event = accountsevents::UserDeleted {
        user_id: user.into(),
        handle: "Gone#0000".into(),
    };
    let mut tx = k.pool.begin().await.unwrap();
    let delivery = Delivery {
        event_id: "test",
        tx: AnyTx::new(&mut *tx),
    };
    handler
        .call(delivery, serde_json::to_vec(&event).unwrap())
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

fn noted(r: &ApprovalRequest, note: &str) -> ApprovalRequest {
    ApprovalRequest {
        note: Some(note.into()),
        ..again(r)
    }
}

impl Kit {
    /// The note and the comment as they are stored, of the newest revision.
    async fn texts(&self, id: &str) -> (Option<String>, Option<String>) {
        sqlx::query_as(
            "SELECT note, comment FROM store.company_approval_revisions WHERE approval_id = $1 \
              ORDER BY revision DESC LIMIT 1",
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    /// Moves everything about the request into the past.
    async fn age(&self, id: &str, seconds: f64) {
        for sql in [
            "UPDATE store.company_approvals SET updated_at = updated_at - make_interval(secs => $2), \
                    created_at = created_at - make_interval(secs => $2), \
                    expires_at = expires_at - make_interval(secs => $2) WHERE id = $1",
            "UPDATE store.company_approval_revisions SET asked_at = asked_at - make_interval(secs => $2) \
              WHERE approval_id = $1",
            "UPDATE store.company_approval_orders SET created_at = created_at - make_interval(secs => $2) \
              WHERE approval_id = $1",
        ] {
            sqlx::query(sql)
                .bind(id)
                .bind(seconds)
                .execute(&self.pool)
                .await
                .unwrap();
        }
    }
}

fn some(text: &str) -> Option<String> {
    Some(text.to_owned())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_account_leaves_no_words_and_no_open_request() {
    use ApprovalVerdict::{Approved, ChangesWanted, Rejected};
    let Some((k, companies)) = setup().await else { return };
    companies.limit(Some((1, CURRENCY)));
    give_roles(&companies);
    let svc = k.s.svc();
    let handler = on_deleted(&k);
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    let good = k.over(&[line(&pan, 1)]).await;
    let mut ids = Vec::new();
    for verdict in [
        None,
        Some(ChangesWanted),
        Some(Approved),
        Some(Approved),
        Some(Rejected),
    ] {
        let id = k.ask(&noted(&good, "Mine")).await.unwrap().id;
        if let Some(verdict) = verdict {
            decide(svc, MANAGER, &id, 1, verdict, Some("Theirs")).await.unwrap();
        }
        ids.push(id);
    }
    k.tie(&ids[3], &pan).await;
    let events = k.waits_told().await.len();

    delete(&k, &handler, MANAGER).await;
    for (id, comment) in ids.iter().zip([None, some(""), some(""), some(""), some("")]) {
        assert_eq!(k.texts(id).await, (some("Mine"), comment));
    }
    let shown = k.one(COMPANY, &ids[1]).await.unwrap();
    assert_eq!(shown.state, ApprovalState::ChangesWanted, "the request is of the buyer");
    assert_eq!(shown.decision.unwrap().comment, None);
    let late = decide(svc, MANAGER, &ids[0], 1, Approved, None).await;
    assert_eq!(
        told(late),
        (Status::Forbidden, COMPANY_APPROVALS_NOT_ALLOWED.to_owned())
    );

    for _ in 0..2 {
        delete(&k, &handler, BUYER).await;
        let states = [
            ApprovalState::Withdrawn,
            ApprovalState::Withdrawn,
            ApprovalState::Withdrawn,
            ApprovalState::Ordered,
            ApprovalState::Rejected,
        ];
        for (id, state) in ids.iter().zip(states) {
            let now = k.one(COMPANY, id).await.unwrap();
            assert_eq!((now.state, now.note), (state, None));
            assert_eq!(k.texts(id).await.0, some(""));
        }
    }
    assert_eq!(k.waits_told().await.len(), events, "nothing of it is told");
    let not_allowed = (Status::Forbidden, COMPANY_NOT_ALLOWED.to_owned());
    assert_eq!(told(k.ask(&again(&good)).await), not_allowed);
    let seen = Some(ApprovalState::Waiting);
    let revised = svc.revise_company_approval(anna(), COMPANY.into(), ids[0].clone(), seen, 1, again(&good));
    assert_eq!(told(revised.await), not_allowed);
    assert_eq!(k.sent().await, 5);
    k.close().await;
}

/// The writes of one account queue behind `store.lock_approvals_of`, so the order they get in is the order here.
#[tokio::test(flavor = "multi_thread")]
async fn a_write_and_the_deletion_of_its_account_leave_nothing_in_either_order() {
    let Some((k, companies)) = setup().await else { return };
    companies.limit(Some((1, CURRENCY)));
    give_roles(&companies);
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    let good = k.over(&[line(&pan, 1)]).await;
    let waiting = [
        k.ask(&again(&good)).await.unwrap().id,
        k.ask(&again(&good)).await.unwrap().id,
    ];
    for (user, deleted_first) in [(MANAGER, false), (MANAGER, true), (BUYER, false), (BUYER, true)] {
        // As if the account were not deleted yet.
        sqlx::query("DELETE FROM store.purged_users")
            .execute(&k.pool)
            .await
            .unwrap();
        let id = waiting[usize::from(deleted_first)].clone();
        let mut tx = k.pool.begin().await.unwrap();
        let holder = pid(&mut tx).await;
        sqlx::query("SELECT store.lock_approvals_of($1)")
            .bind(user)
            .execute(&mut *tx)
            .await
            .unwrap();
        let write = || {
            let (svc, request, id) = (k.s.svc().clone(), noted(&good, "Late"), id.clone());
            tokio::spawn(async move {
                if user == MANAGER {
                    decide(&svc, MANAGER, &id, 1, ApprovalVerdict::Approved, Some("Late")).await
                } else {
                    svc.ask_company_approval(anna(), COMPANY.into(), request).await
                }
            })
        };
        let purge = || {
            let pool = k.pool.clone();
            tokio::spawn(async move { purge_user(&mut pool.acquire().await.unwrap(), user).await.unwrap() })
        };
        let (written, purged) = if deleted_first {
            let purged = purge();
            wait_blocked_by(&k.pool, holder).await;
            (write(), purged)
        } else {
            let written = write();
            wait_blocked_by(&k.pool, holder).await;
            (written, purge())
        };
        wait_queued(&k, 2).await;
        tx.commit().await.unwrap();
        purged.await.unwrap();
        let written = written.await.unwrap();
        assert_eq!(written.is_err(), deleted_first, "{user}");
        if let Err(e) = written {
            assert_eq!(e.status, Status::Forbidden);
        }
        let (words, open): (i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM store.company_approval_revisions WHERE note <> '' OR comment <> ''), \
                    (SELECT count(*) FROM store.company_approvals WHERE user_id = $1 AND state <> 'withdrawn')",
        )
        .bind(user)
        .fetch_one(&k.pool)
        .await
        .unwrap();
        assert_eq!((words, open), (0, 0), "{user} {deleted_first}");
    }
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_words_of_a_request_go_ninety_days_after_it_ended() {
    use ApprovalVerdict::{Approved, Rejected};
    let Some((k, companies)) = setup().await else { return };
    companies.limit(Some((1, CURRENCY)));
    give_roles(&companies);
    let svc = k.s.svc();
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    let good = k.over(&[line(&pan, 1)]).await;
    let sent = noted(&good, "Mine");
    let rejected = k.ask(&sent).await.unwrap().id;
    decide(svc, MANAGER, &rejected, 1, Rejected, Some("Theirs"))
        .await
        .unwrap();
    let withdrawn = k.ask(&noted(&good, "Mine")).await.unwrap().id;
    k.put(&withdrawn, "withdrawn", 0.0).await;
    let expired = k.ask(&noted(&good, "Mine")).await.unwrap().id;
    k.put(&expired, "waiting", 0.0).await;
    let ordered = k.ask(&noted(&good, "Mine")).await.unwrap().id;
    // It would run out a week later, but it ended with the order.
    decide(svc, MANAGER, &ordered, 1, Approved, None).await.unwrap();
    k.tie(&ordered, &pan).await;
    let open = k.ask(&noted(&good, "Mine")).await.unwrap().id;
    k.put(&open, "changes_wanted", 200.0 * DAY).await;

    let sweep = || async {
        let mut tx = k.pool.begin().await.unwrap();
        fire(&mut tx).await;
        tx.commit().await.unwrap();
    };
    let ended = [&rejected, &withdrawn, &expired, &ordered];
    for id in ended.into_iter().chain([&open]) {
        k.age(id, 90.0 * DAY - 600.0).await;
    }
    sweep().await;
    for id in ended {
        assert_eq!(k.texts(id).await.0, some("Mine"), "a few minutes early");
    }
    for id in ended.into_iter().chain([&open]) {
        k.age(id, 700.0).await;
    }
    // One that is being read under its lock is left for the next fire.
    let mut tx = k.pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM store.company_approvals WHERE id = $1 FOR UPDATE")
        .bind(&withdrawn)
        .execute(&mut *tx)
        .await
        .unwrap();
    sweep().await;
    tx.commit().await.unwrap();
    assert_eq!(k.texts(&withdrawn).await.0, some("Mine"));
    sweep().await;
    assert_eq!(k.texts(&rejected).await, (some(""), some("")));
    for id in [&withdrawn, &expired, &ordered] {
        assert_eq!(k.texts(id).await, (some(""), None));
    }
    assert_eq!(k.texts(&open).await.0, some("Mine"));

    // The key still answers its request, and only with the contents that can be compared.
    let again_sent = k.ask(&sent).await.unwrap();
    assert_eq!((again_sent.id.as_str(), again_sent.note), (rejected.as_str(), None));
    let mut other = sent.clone();
    other.lines = vec![line(&pan, 2)];
    assert_eq!(told(k.ask(&other).await), conflict(CHECKOUT_KEY_USED));
    let repeated = decide(svc, MANAGER, &rejected, 1, Rejected, Some("Theirs")).await;
    assert_eq!(repeated.unwrap().state, ApprovalState::Rejected);
    let another = decide(svc, MANAGER, &rejected, 1, Approved, Some("Theirs")).await;
    assert_eq!(told(another), conflict(COMPANY_APPROVAL_CHANGED));
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backlog_of_old_requests_drains_over_several_fires() {
    let Some((k, _)) = setup().await else { return };
    sqlx::query(
        "WITH made AS (INSERT INTO store.company_approvals (id, company_id, user_id, state, revision, expires_at, updated_at) \
                       SELECT 'old-' || n, $1, $2, 'rejected', 1, now(), now() - interval '91 days' \
                         FROM generate_series(1, $3) n RETURNING id) \
         INSERT INTO store.company_approval_revisions \
                (approval_id, revision, user_id, idempotency_key, currency, total, net_total, limit_amount, \
                 limit_currency, note, asked_at) \
         SELECT id, 1, $2, id, 'PLN', 1, 1, 0, 'PLN', 'Mine', now() - interval '92 days' FROM made",
    )
    .bind(COMPANY)
    .bind(BUYER)
    .bind(REQUESTS_PER_FIRE + 1)
    .execute(&k.pool)
    .await
    .unwrap();
    let mut conn = k.pool.acquire().await.unwrap();
    for emptied in [REQUESTS_PER_FIRE, 1, 0] {
        assert_eq!(empty_ended_on(&mut conn).await.unwrap(), emptied);
    }
    drop(conn);
    k.close().await;
}
