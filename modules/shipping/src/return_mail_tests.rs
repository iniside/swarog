use mailevents::SendRequested;
use opsapi::{Identity, Status};
use shippingapi::ShipmentStatus;
use sqlx::PgPool;
use storeapi::Order;
use storeevents::PartialRefundOutcome::{self, Failed, Made};
use storeevents::{CardShare, PartialRefundSettled, RefundReason};
use testdb::test_pool;

use crate::mail_job::Outcome;
use crate::order_mail::ClaimedMail;
use crate::order_mail_tests::{forget, limited, mailing, reversed, set, SHOP};
use crate::projection;
use crate::return_mail::ClaimedReturnMail;
use crate::return_notice::ClaimedNotice;
use crate::return_refunds::RefundAmounts;
use crate::return_refunds_tests::{quiet, state};
use crate::returns_operator::{Moved, ReturnMove, SeenReturn};
use crate::returns_tests::{ask, bought, put, read, store_has};
use crate::tests::*;

pub(crate) struct Asked {
    pub(crate) id: String,
    pub(crate) order_id: String,
}

/// A return worth 150 of a delivered order whose delivery cost 20 and which has an email.
pub(crate) async fn asked_return(k: &Kit, owner: &Identity, language: Option<&str>) -> Asked {
    let order_id = order(k, owner);
    set(k, owner, &order_id, language).await.unwrap();
    record(k, &order_id, ShipmentStatus::Shipped, "", "k1").await.unwrap();
    record(k, &order_id, ShipmentStatus::Delivered, "", "k2").await.unwrap();
    store_has(k, &order_id, Ok(bought(&order_id, owner)));
    let made = ask(k, owner, &order_id, &[(0, 1), (1, 1)]).await.unwrap();
    sqlx::query("UPDATE shipping.returns SET delivery_price = 20 WHERE id = $1")
        .bind(&made.id)
        .execute(&k.pool)
        .await
        .unwrap();
    Asked { id: made.id, order_id }
}

pub(crate) async fn step(k: &Kit, r: &Asked, what: ReturnMove, text: Option<&str>) -> Form {
    let (from, changes) = state(&k.pool, &r.id).await;
    let seen = Form { from, changes };
    let moved = seen.press(k, r, what, text).await;
    assert!(matches!(moved, Moved::Done { .. }), "{moved:?}");
    seen
}

/// The form of a move, which can be sent again.
pub(crate) struct Form {
    from: String,
    changes: i32,
}

impl Form {
    pub(crate) async fn press(&self, k: &Kit, r: &Asked, what: ReturnMove, text: Option<&str>) -> Moved {
        let seen = SeenReturn {
            id: &r.id,
            state: &self.from,
            changes: self.changes,
        };
        k.svc.move_return(what, &seen, "ola", text).await.unwrap()
    }
}

/// A return whose parcel came back.
pub(crate) async fn received(k: &Kit, owner: &Identity, language: Option<&str>) -> Asked {
    let r = asked_return(k, owner, language).await;
    step(k, &r, ReturnMove::Accept, Some("Box 7")).await;
    step(k, &r, ReturnMove::Receive, None).await;
    r
}

/// Presses the refund and answers its key.
pub(crate) async fn refund(k: &Kit, r: &Asked, lines: i64, delivery: i64, text: Option<&str>) -> String {
    let (from, changes) = state(&k.pool, &r.id).await;
    let seen = SeenReturn {
        id: &r.id,
        state: &from,
        changes,
    };
    let amounts = RefundAmounts { lines, delivery };
    let moved = k.svc.press_refund(&seen, amounts, "ola", text).await.unwrap();
    assert!(matches!(moved, Moved::Done { .. }), "{moved:?}");
    sqlx::query_scalar(
        "SELECT request_key FROM shipping.return_refunds WHERE return_id = $1 ORDER BY press DESC LIMIT 1",
    )
    .bind(&r.id)
    .fetch_one(&k.pool)
    .await
    .unwrap()
}

/// Delivers store's word on a refund twice.
pub(crate) async fn settled(k: &Kit, r: &Asked, key: &str, outcome: PartialRefundOutcome, lines: i64, delivery: i64) {
    settled_on_card(k, r, key, outcome, [lines, delivery], None).await;
}

/// The same with the share of the lines and of the delivery on the gift card.
async fn settled_on_card(
    k: &Kit,
    r: &Asked,
    key: &str,
    outcome: PartialRefundOutcome,
    [lines, delivery]: [i64; 2],
    on_card: Option<[i64; 2]>,
) {
    for _ in 0..2 {
        let mut tx = k.pool.begin().await.unwrap();
        let e = PartialRefundSettled {
            refund_id: "refund-1".into(),
            key: key.into(),
            order_id: r.order_id.clone(),
            user_id: "u".into(),
            outcome,
            currency: "PLN".into(),
            lines_amount: lines,
            delivery_amount: delivery,
            lines: Vec::new(),
            card_share: on_card.map(|[lines_amount, delivery_amount]| CardShare {
                lines_amount,
                delivery_amount,
                extras_amount: None,
            }),
            extras_amount: None,
        };
        k.svc.on_refund_settled(&mut tx, &e).await.unwrap();
        tx.commit().await.unwrap();
    }
}

pub(crate) async fn mails(pool: &PgPool, r: &Asked) -> Vec<SendRequested> {
    let rows: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT payload FROM asyncevents.events WHERE topic = 'mail.send_requested' \
            AND payload->>'idempotency_key' LIKE 'shipping-return-%' || $1 || '%' ORDER BY producer_xid, tie_breaker",
    )
    .bind(&r.id)
    .fetch_all(pool)
    .await
    .unwrap();
    rows.into_iter().map(|p| serde_json::from_value(p).unwrap()).collect()
}

/// Kind, press, state and reason of the return's jobs.
async fn jobs(pool: &PgPool, r: &Asked) -> Vec<(String, i32, String, Option<String>)> {
    sqlx::query_as(
        "SELECT kind, press, state, last_error FROM shipping.return_mail_jobs WHERE return_id = $1 ORDER BY kind, press",
    )
    .bind(&r.id)
    .fetch_all(pool)
    .await
    .unwrap()
}

fn row(kind: &str, press: i32, state: &str, reason: Option<&str>) -> (String, i32, String, Option<String>) {
    (kind.into(), press, state.into(), reason.map(str::to_owned))
}

pub(crate) async fn make_due(pool: &PgPool, r: &Asked) {
    for table in ["return_mail_jobs", "return_notice_jobs"] {
        let due = format!("UPDATE shipping.{table} SET next_attempt_at = now() WHERE return_id = $1");
        sqlx::query(sqlx::AssertSqlSafe(due))
            .bind(&r.id)
            .execute(pool)
            .await
            .unwrap();
    }
}

pub(crate) async fn drain(k: &Kit) {
    k.svc.drain_mails::<ClaimedReturnMail>(usize::MAX).await.unwrap();
    k.svc.drain_mails::<ClaimedNotice>(usize::MAX).await.unwrap();
}

pub(crate) async fn clear(pool: &PgPool, r: &Asked) {
    for mail in mails(pool, r).await {
        asyncevents::testing::cleanup_events(pool, "idempotency_key", &mail.idempotency_key)
            .await
            .unwrap();
    }
    for table in ["return_mail_jobs", "return_notice_jobs"] {
        let gone = format!("DELETE FROM shipping.{table} WHERE return_id = $1");
        sqlx::query(sqlx::AssertSqlSafe(gone))
            .bind(&r.id)
            .execute(pool)
            .await
            .unwrap();
    }
    forget(pool, &r.order_id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn each_move_is_mailed_once_in_the_language_of_the_order() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = mailing(&pool).await;
    for (language, accepted, rejected, refunded, lower) in [
        (
            Some("pl"),
            "wysłać paczkę:\nBox 7\n2nd floor\n",
            "Powód:\nused\n",
            "Zwróciliśmy 1,10 PLN",
            "z dostawą. Powód:\nworn\n",
        ),
        (
            None,
            "send the parcel:\nBox 7\n2nd floor\n",
            "Reason:\nused\n",
            "We have refunded 1.10 PLN",
            "delivery cost. Reason:\nworn\n",
        ),
    ] {
        let owner = user();
        let r = asked_return(&k, &owner, language).await;
        let form = step(&k, &r, ReturnMove::Accept, Some("Box 7\n2nd floor")).await;
        drain(&k).await;
        let again = form.press(&k, &r, ReturnMove::Accept, Some("Box 8")).await;
        assert_eq!(again, Moved::Stale { changes: 2 });
        step(&k, &r, ReturnMove::Receive, None).await;
        let key = refund(&k, &r, 100, 20, Some("worn")).await;
        drain(&k).await;
        assert_eq!(mails(&pool, &r).await.len(), 1, "a refund asked for is not made");
        // Store confirms another amount than was asked for.
        settled(&k, &r, &key, Made, 90, 20).await;
        drain(&k).await;
        make_due(&pool, &r).await;
        drain(&k).await;
        let sent = mails(&pool, &r).await;
        let of: Vec<&str> = sent.iter().map(|m| m.kind.as_str()).collect();
        assert_eq!(of, ["return-accepted", "return-refunded"]);
        assert_eq!(sent[1].idempotency_key, format!("shipping-return-refunded-{}-1", r.id));
        assert!(sent[0].body.contains(accepted), "{}", sent[0].body);
        assert!(sent[1].body.contains(refunded), "{}", sent[1].body);
        assert!(sent[1].body.contains(lower), "{}", sent[1].body);
        let link = format!("{SHOP}#/orders/{}\n", r.order_id);
        assert!(sent
            .iter()
            .all(|m| m.to == "jan@shop.example" && m.body.contains(&link)));

        let no = asked_return(&k, &owner, language).await;
        step(&k, &no, ReturnMove::Reject, Some("used")).await;
        drain(&k).await;
        let sent = mails(&pool, &no).await;
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].kind, "return-rejected");
        assert!(sent[0].body.contains(rejected), "{}", sent[0].body);
        for r in [r, no] {
            clear(&pool, &r).await;
        }
    }
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refund_of_everything_gives_no_reason_and_one_without_the_delivery_does() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = mailing(&pool).await;
    for (delivery, reasoned) in [(20, false), (0, true)] {
        let r = received(&k, &user(), None).await;
        let key = refund(&k, &r, 150, delivery, Some("as agreed")).await;
        settled(&k, &r, &key, Made, 150, delivery).await;
        drain(&k).await;
        let sent = mails(&pool, &r).await;
        let told = &sent.iter().find(|m| m.kind == "return-refunded").unwrap().body;
        assert_eq!(told.contains("as agreed"), reasoned, "{told}");
        clear(&pool, &r).await;
    }
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn each_press_is_mailed_with_its_own_amount_and_reason() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = mailing(&pool).await;
    let r = received(&k, &user(), None).await;
    drain(&k).await;
    let first = refund(&k, &r, 100, 20, Some("first reason")).await;
    settled(&k, &r, &first, Made, 100, 20).await;
    drain(&k).await;
    settled(&k, &r, &first, Failed, 100, 20).await;
    let second = refund(&k, &r, 60, 0, Some("second reason")).await;
    settled(&k, &r, &second, Made, 60, 0).await;
    drain(&k).await;
    // The first one stands at the provider after all.
    settled(&k, &r, &first, Made, 100, 20).await;
    drain(&k).await;

    let sent = mails(&pool, &r).await;
    let of: Vec<&str> = sent.iter().map(|m| m.kind.as_str()).collect();
    let refunded = "return-refunded";
    assert_eq!(of, [refunded, refunded, "return-refund-failed", refunded]);
    for (mail, amount, reason) in [
        (&sent[0], "1.20 PLN", "first reason"),
        (&sent[1], "0.60 PLN", "second reason"),
        (&sent[3], "1.20 PLN", "first reason"),
    ] {
        assert!(
            mail.body.contains(amount) && mail.body.contains(reason),
            "{}",
            mail.body
        );
    }
    // The second refund stands, so the failure of the first does not read as if nothing was paid.
    assert!(sent[2].body.contains("had refunded 1.20 PLN"), "{}", sent[2].body);
    assert!(sent[2].body.contains("also refunded 0.60 PLN"), "{}", sent[2].body);
    let keys: std::collections::BTreeSet<&str> = sent.iter().map(|m| m.idempotency_key.as_str()).collect();
    assert_eq!(keys.len(), sent.len());
    clear(&pool, &r).await;
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_refund_leaves_its_share_on_the_card_and_the_next_one_gives_the_rest() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = mailing(&pool).await;
    let owner = user();
    let r = received(&k, &owner, None).await;
    let refunded = async || read(&k, &owner, &r.order_id).await.returns.remove(0).refunded;
    let first = refund(&k, &r, 150, 20, None).await;
    settled_on_card(&k, &r, &first, Made, [150, 20], Some([40, 5])).await;
    assert_eq!(refunded().await, Some(170), "the share is a part of it");
    drain(&k).await;
    settled_on_card(&k, &r, &first, Failed, [150, 20], Some([40, 5])).await;
    assert_eq!(refunded().await, Some(45));
    drain(&k).await;

    let (from, changes) = state(&pool, &r.id).await;
    assert_eq!(from, "received");
    let seen = SeenReturn {
        id: &r.id,
        state: &from,
        changes,
    };
    for (lines, delivery) in [(111, 0), (110, 16)] {
        let above = k
            .svc
            .press_refund(&seen, RefundAmounts { lines, delivery }, "ola", None)
            .await;
        assert_eq!(above.unwrap_err().status, Status::Invalid, "{lines} {delivery}");
    }
    // It is all that is left, so it needs no reason.
    let second = refund(&k, &r, 110, 15, None).await;
    settled(&k, &r, &second, Made, 110, 15).await;
    assert_eq!(refunded().await, Some(170));
    drain(&k).await;

    let sent = mails(&pool, &r).await;
    let split = "0.45 PLN goes back to your gift card and 1.25 PLN to the payment method";
    assert!(sent
        .iter()
        .any(|m| m.kind == "return-refunded" && m.body.contains(split)));
    let failed = sent.iter().find(|m| m.kind == "return-refund-failed").unwrap();
    for part in [
        "had refunded 1.70 PLN",
        "0.45 PLN stays on your gift card",
        "1.25 PLN will not reach",
    ] {
        assert!(failed.body.contains(part), "{part}: {}", failed.body);
    }
    // The first one was made after all: nothing of it is counted twice.
    settled_on_card(&k, &r, &first, Made, [150, 20], Some([40, 5])).await;
    assert_eq!(refunded().await, Some(295));
    clear(&pool, &r).await;
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refund_that_failed_before_its_mail_is_not_told_until_it_is_made() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = mailing(&pool).await;
    let r = received(&k, &user(), None).await;
    let key = refund(&k, &r, 150, 20, None).await;
    settled(&k, &r, &key, Made, 150, 20).await;
    settled(&k, &r, &key, Failed, 150, 20).await;
    drain(&k).await;
    let closed = row("refunded", 1, "closed", Some("the refund was not made"));
    assert_eq!(jobs(&pool, &r).await[1], closed);
    assert!(mails(&pool, &r).await.is_empty());

    settled(&k, &r, &key, Made, 150, 20).await;
    drain(&k).await;
    assert_eq!(jobs(&pool, &r).await[1], row("refunded", 1, "sent", None));
    let sent = mails(&pool, &r).await;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].kind, "return-refunded");
    clear(&pool, &r).await;
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refund_made_again_while_a_worker_closes_its_job_is_mailed() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = mailing(&pool).await;
    let r = received(&k, &user(), None).await;
    drain(&k).await;
    let key = refund(&k, &r, 150, 20, None).await;
    settled(&k, &r, &key, Made, 150, 20).await;
    let mut lease = None;
    while let Some(job) = k.svc.claim_mail::<ClaimedReturnMail>(i32::MAX).await.unwrap() {
        if job.return_id == r.id {
            lease = Some(job);
        }
    }
    let job = lease.expect("the refund's job is due");
    settled(&k, &r, &key, Failed, 150, 20).await;
    let decided = k.svc.send_mail(k.svc.order_mail.get().unwrap(), &job).await.unwrap();
    assert_eq!(decided, Outcome::Closed("the refund was not made"));
    settled(&k, &r, &key, Made, 150, 20).await;
    k.svc.put_off(&job, &decided).await.unwrap();

    drain(&k).await;
    let sent = mails(&pool, &r).await;
    assert_eq!(sent.len(), 1, "{:?}", jobs(&pool, &r).await);
    assert_eq!(sent[0].kind, "return-refunded");
    clear(&pool, &r).await;
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_accepted_return_that_moved_on_asks_for_no_parcel() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = mailing(&pool).await;
    let owner = user();
    let closed = asked_return(&k, &owner, None).await;
    let stopped = asked_return(&k, &owner, None).await;
    let known_to_store = asked_return(&k, &owner, None).await;
    for r in [&closed, &stopped, &known_to_store] {
        step(&k, r, ReturnMove::Accept, Some("Box 7")).await;
    }
    step(&k, &closed, ReturnMove::Close, Some("never came")).await;
    reversed(&k, &stopped.order_id, RefundReason::Chargeback).await;
    let returned = Order {
        charged_back_at: Some("2026-12-23T00:00:00Z".into()),
        ..bought(&known_to_store.order_id, &owner)
    };
    store_has(&k, &known_to_store.order_id, Ok(returned));
    drain(&k).await;
    for (r, reason, told) in [
        (closed, "the return has moved on", 1),
        (stopped, "the return has moved on", 0),
        (known_to_store, "the payment was returned", 0),
    ] {
        assert_eq!(jobs(&pool, &r).await, [row("accepted", 0, "closed", Some(reason))]);
        let sent = mails(&pool, &r).await;
        assert_eq!(sent.len(), told);
        assert!(sent.iter().all(|m| m.kind == "return-closed"));
        clear(&pool, &r).await;
    }
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn without_the_shops_address_no_mail_is_queued() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let k = kit(&pool).await;
    quiet(&pool).await;
    let owner = user();
    let r = received(&k, &owner, None).await;
    let key = refund(&k, &r, 150, 20, None).await;
    settled(&k, &r, &key, Made, 150, 20).await;
    let no = asked_return(&k, &owner, None).await;
    step(&k, &no, ReturnMove::Reject, Some("used")).await;
    for r in [r, no] {
        assert!(jobs(&pool, &r).await.is_empty());
        clear(&pool, &r).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_user_gets_no_mail_and_no_job_stays() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = mailing(&pool).await;
    let (gone, stays) = (user(), user());
    let r = received(&k, &gone, None).await;
    let second = asked_return(&k, &gone, None).await;
    let other = received(&k, &stays, None).await;
    let key = refund(&k, &r, 150, 20, None).await;

    // The mail is under way when the deletion commits.
    let mut deletion = pool.begin().await.unwrap();
    projection::plant_purged_user(&mut deletion, &uid(&gone)).await.unwrap();
    // Back in 'accepted', so only the deletion holds the mail back.
    put(&pool, &r.id, "accepted").await;
    let svc = k.svc.clone();
    let worker = tokio::spawn(async move { svc.drain_mails::<ClaimedReturnMail>(usize::MAX).await });
    wait_parked(&pool, &gone, 1, || worker.is_finished()).await;
    deletion.commit().await.unwrap();
    worker.await.unwrap().unwrap();
    let closed = row("accepted", 0, "closed", Some("the user is deleted"));
    assert_eq!(jobs(&pool, &r).await, [closed]);

    fire(&k.svc, &pool, projection::PURGE_SCHEDULE_NAME).await;
    settled(&k, &r, &key, Made, 150, 20).await;
    assert_eq!(state(&pool, &r.id).await.0, "refunded");
    step(&k, &second, ReturnMove::Reject, Some("used")).await;
    for r in [&r, &second] {
        assert!(jobs(&pool, r).await.is_empty());
        assert!(mails(&pool, r).await.is_empty());
    }
    assert_eq!(jobs(&pool, &other).await.len(), 1);
    for r in [r, second, other] {
        clear(&pool, &r).await;
    }
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_lease_sends_none() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = mailing(&pool).await;
    let settings = k.svc.order_mail.get().unwrap();
    let r = asked_return(&k, &user(), None).await;
    step(&k, &r, ReturnMove::Accept, Some("Box 7")).await;
    let mut leases: Vec<ClaimedReturnMail> = Vec::new();
    for _ in 0..2 {
        make_due(&pool, &r).await;
        while let Some(job) = k.svc.claim_mail::<ClaimedReturnMail>(i32::MAX).await.unwrap() {
            leases.extend((job.return_id == r.id).then_some(job));
        }
    }
    let [old, new] = leases.as_slice() else {
        panic!("two leases of one job: {leases:?}")
    };
    assert_eq!(k.svc.run_mail(settings, old).await.unwrap(), Outcome::Lost);
    assert_eq!(k.svc.run_mail(settings, new).await.unwrap(), Outcome::Sent);
    assert_eq!(k.svc.run_mail(settings, new).await.unwrap(), Outcome::Lost);
    assert_eq!(mails(&pool, &r).await.len(), 1);
    clear(&pool, &r).await;
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_mails_of_orders_and_returns_share_one_hourly_limit() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = limited(&pool, 1).await;
    let new_hour = async || {
        sqlx::query("UPDATE shipping.order_mail_quota SET window_started_at = now() - interval '61 minutes'")
            .execute(&pool)
            .await
            .unwrap();
    };
    // Whatever other tests left due would take the only mail of the hour.
    for table in ["order_mail_jobs", "return_mail_jobs", "return_notice_jobs"] {
        let park = format!("UPDATE shipping.{table} SET next_attempt_at = 'infinity' WHERE state = 'pending'");
        sqlx::query(sqlx::AssertSqlSafe(park)).execute(&pool).await.unwrap();
    }
    new_hour().await;
    let owner = user();
    let r = asked_return(&k, &owner, None).await;
    step(&k, &r, ReturnMove::Accept, Some("Box 7")).await;
    k.svc.drain_mails::<ClaimedMail>(usize::MAX).await.unwrap();
    drain(&k).await;
    assert!(mails(&pool, &r).await.is_empty(), "an order mail took the hour");
    assert_eq!(jobs(&pool, &r).await[0].2, "pending");

    new_hour().await;
    make_due(&pool, &r).await;
    drain(&k).await;
    assert_eq!(mails(&pool, &r).await.len(), 1);
    let order_mails: i64 =
        sqlx::query_scalar("SELECT count(*) FROM shipping.order_mail_jobs WHERE order_id = $1 AND state = 'sent'")
            .bind(&r.order_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(order_mails, 1, "of the two order mails one went out in the first hour");
    for kind in ["shipped", "delivered"] {
        let key = format!("shipping-order-{kind}-{}", r.order_id);
        asyncevents::testing::cleanup_events(&pool, "idempotency_key", &key)
            .await
            .unwrap();
    }
    clear(&pool, &r).await;
    drop_database(&shared, database, pool).await;
}
