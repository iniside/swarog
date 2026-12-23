use mailevents::SendRequested;
use sqlx::PgPool;
use storeapi::Order;
use storeevents::PartialRefundOutcome::{Failed, Made};
use testdb::test_pool;

use crate::order_mail_tests::{limited, mailing};
use crate::projection;
use crate::return_mail_tests::{asked_return, clear, drain, mails, make_due, received, refund, settled, step, Asked};
use crate::return_notice::ClaimedNotice;
use crate::return_refunds_tests::state;
use crate::returns_operator::{Moved, ReturnMove};
use crate::returns_tests::{bought, store_has};
use crate::tests::*;

/// Kind, state and reason of the return's notices, oldest turn first.
async fn notices(pool: &PgPool, r: &Asked) -> Vec<(String, String, Option<String>)> {
    sqlx::query_as(
        "SELECT kind, state, last_error FROM shipping.return_notice_jobs WHERE return_id = $1 ORDER BY kind, turn",
    )
    .bind(&r.id)
    .fetch_all(pool)
    .await
    .unwrap()
}

fn row(kind: &str, state: &str, reason: Option<&str>) -> (String, String, Option<String>) {
    (kind.into(), state.into(), reason.map(str::to_owned))
}

fn kinds(sent: &[SendRequested]) -> Vec<&str> {
    sent.iter().map(|m| m.kind.as_str()).collect()
}

/// A return whose refund was made and mailed, and the refund's key.
async fn refunded(k: &Kit, owner: &opsapi::Identity) -> (Asked, String) {
    let r = received(k, owner, None).await;
    let key = refund(k, &r, 150, 20, None).await;
    settled(k, &r, &key, Made, 150, 20).await;
    drain(k).await;
    assert_eq!(kinds(&mails(&k.pool, &r).await), ["return-refunded"]);
    (r, key)
}

#[tokio::test(flavor = "multi_thread")]
async fn each_closing_is_mailed_once_with_its_own_reason() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = mailing(&pool).await;
    for (language, reason, failed) in [
        (Some("pl"), "Powód", "zwróciliśmy 1,70 PLN"),
        (None, "Reason", "had refunded 1.70 PLN"),
    ] {
        let r = received(&k, &user(), language).await;
        let key = refund(&k, &r, 150, 20, None).await;
        settled(&k, &r, &key, Failed, 150, 20).await;
        let form = step(&k, &r, ReturnMove::Close, Some("first")).await;
        let again = form.press(&k, &r, ReturnMove::Close, Some("other")).await;
        assert!(matches!(again, Moved::Stale { .. }), "{again:?}");
        for _ in 0..2 {
            drain(&k).await;
            make_due(&pool, &r).await;
        }
        assert_eq!(kinds(&mails(&pool, &r).await), ["return-closed"]);

        // The provider made the refund after all and then took it back, so the operator closes the return again.
        settled(&k, &r, &key, Made, 150, 20).await;
        drain(&k).await;
        settled(&k, &r, &key, Failed, 150, 20).await;
        drain(&k).await;
        assert_eq!(state(&pool, &r.id).await.0, "received");
        step(&k, &r, ReturnMove::Close, Some("second")).await;
        drain(&k).await;

        let sent = mails(&pool, &r).await;
        let (closed, told, no) = ("return-closed", "return-refunded", "return-refund-failed");
        assert_eq!(kinds(&sent), [closed, told, no, closed]);
        assert!(
            sent[0].body.contains(&format!("{reason}:\nfirst\n")),
            "{}",
            sent[0].body
        );
        assert!(sent[2].body.contains(failed), "{}", sent[2].body);
        assert!(
            sent[3].body.contains(&format!("{reason}:\nsecond\n")),
            "{}",
            sent[3].body
        );
        assert_ne!(sent[0].idempotency_key, sent[3].idempotency_key);
        assert!(sent.iter().all(|m| m.to == "jan@shop.example"));
        clear(&pool, &r).await;
    }
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closing_that_was_undone_before_its_mail_is_not_told() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = mailing(&pool).await;
    let r = received(&k, &user(), None).await;
    let key = refund(&k, &r, 150, 20, None).await;
    settled(&k, &r, &key, Failed, 150, 20).await;
    step(&k, &r, ReturnMove::Close, Some("first")).await;
    settled(&k, &r, &key, Made, 150, 20).await;
    settled(&k, &r, &key, Failed, 150, 20).await;
    step(&k, &r, ReturnMove::Close, Some("second")).await;
    drain(&k).await;

    let undone = row("closed", "closed", Some("the return has moved on"));
    assert_eq!(notices(&pool, &r).await, [undone, row("closed", "sent", None)]);
    let sent = mails(&pool, &r).await;
    assert_eq!(kinds(&sent), ["return-closed"]);
    assert!(sent[0].body.contains("second"), "{}", sent[0].body);
    clear(&pool, &r).await;
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_customer_is_told_where_a_refund_stands_when_it_differs_from_the_last_mail() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = mailing(&pool).await;
    let (r, key) = refunded(&k, &user()).await;
    for outcome in [Failed, Made, Failed] {
        settled(&k, &r, &key, outcome, 150, 20).await;
    }
    drain(&k).await;
    let (told, no) = ("return-refunded", "return-refund-failed");
    assert_eq!(kinds(&mails(&pool, &r).await), [told, no]);

    // Made and failed again between two mails: the last one still holds.
    settled(&k, &r, &key, Made, 150, 20).await;
    settled(&k, &r, &key, Failed, 150, 20).await;
    drain(&k).await;
    assert_eq!(kinds(&mails(&pool, &r).await), [told, no]);

    settled(&k, &r, &key, Made, 150, 20).await;
    drain(&k).await;
    settled(&k, &r, &key, Failed, 150, 20).await;
    drain(&k).await;
    let sent = mails(&pool, &r).await;
    assert_eq!(kinds(&sent), [told, no, told, no]);
    let keys: std::collections::BTreeSet<&str> = sent.iter().map(|m| m.idempotency_key.as_str()).collect();
    assert_eq!(keys.len(), 4);
    clear(&pool, &r).await;
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failure_the_customer_was_never_told_the_opposite_of_is_not_mailed() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = mailing(&pool).await;
    let r = received(&k, &user(), None).await;
    drain(&k).await;
    let key = refund(&k, &r, 150, 20, None).await;
    settled(&k, &r, &key, Made, 150, 20).await;
    settled(&k, &r, &key, Failed, 150, 20).await;
    drain(&k).await;
    assert!(notices(&pool, &r).await.is_empty());
    assert!(mails(&pool, &r).await.is_empty());
    clear(&pool, &r).await;
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_refund_is_not_told_once_the_whole_payment_went_back() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = mailing(&pool).await;
    let owner = user();
    let (r, key) = refunded(&k, &owner).await;
    settled(&k, &r, &key, Failed, 150, 20).await;
    let returned = Order {
        charged_back_at: Some("2026-12-23T00:00:00Z".into()),
        ..bought(&r.order_id, &owner)
    };
    store_has(&k, &r.order_id, Ok(returned));
    drain(&k).await;
    let held = row("refund_failed", "closed", Some("the payment was returned"));
    assert_eq!(notices(&pool, &r).await, [held]);
    assert_eq!(mails(&pool, &r).await.len(), 1);
    clear(&pool, &r).await;
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn without_the_shops_address_no_notice_is_queued() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let on = mailing(&pool).await;
    let off = kit(&pool).await;
    let (r, key) = refunded(&on, &user()).await;
    settled(&off, &r, &key, Failed, 150, 20).await;
    step(&off, &r, ReturnMove::Close, Some("used")).await;
    assert!(notices(&pool, &r).await.is_empty());
    clear(&pool, &r).await;
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_user_gets_no_notice_and_none_stays() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = mailing(&pool).await;
    let (gone, stays) = (user(), user());
    let (waiting, key) = refunded(&k, &gone).await;
    let (later, later_key) = refunded(&k, &gone).await;
    let (other, other_key) = refunded(&k, &stays).await;
    for (r, key) in [(&waiting, &key), (&other, &other_key)] {
        settled(&k, r, key, Failed, 150, 20).await;
        step(&k, r, ReturnMove::Close, Some("used")).await;
        assert_eq!(notices(&pool, r).await.len(), 2);
    }

    let mut deletion = pool.begin().await.unwrap();
    projection::plant_purged_user(&mut deletion, &uid(&gone)).await.unwrap();
    deletion.commit().await.unwrap();
    settled(&k, &later, &later_key, Failed, 150, 20).await;
    step(&k, &later, ReturnMove::Close, None).await;
    assert!(notices(&pool, &later).await.is_empty());
    drain(&k).await;
    let held = |kind| row(kind, "closed", Some("the user is deleted"));
    assert_eq!(notices(&pool, &waiting).await, [held("closed"), held("refund_failed")]);
    assert_eq!(mails(&pool, &waiting).await.len(), 1);
    assert_eq!(mails(&pool, &other).await.len(), 3);

    fire(&k.svc, &pool, projection::PURGE_SCHEDULE_NAME).await;
    assert!(notices(&pool, &waiting).await.is_empty());
    assert_eq!(notices(&pool, &other).await.len(), 2);
    for r in [waiting, later, other] {
        clear(&pool, &r).await;
    }
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn notices_wait_for_the_hourly_limit_of_the_other_mails() {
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
    let park = async || {
        for table in ["order_mail_jobs", "return_mail_jobs", "return_notice_jobs"] {
            let park = format!("UPDATE shipping.{table} SET next_attempt_at = 'infinity' WHERE state = 'pending'");
            sqlx::query(sqlx::AssertSqlSafe(park)).execute(&pool).await.unwrap();
        }
    };
    let owner = user();
    let accepted = asked_return(&k, &owner, None).await;
    let closed = asked_return(&k, &owner, None).await;
    step(&k, &closed, ReturnMove::Accept, Some("Box 7")).await;
    park().await;
    new_hour().await;
    step(&k, &accepted, ReturnMove::Accept, Some("Box 7")).await;
    step(&k, &closed, ReturnMove::Close, Some("never came")).await;
    drain(&k).await;
    assert_eq!(mails(&pool, &accepted).await.len(), 1);
    assert_eq!(notices(&pool, &closed).await, [row("closed", "pending", None)]);

    new_hour().await;
    k.svc.drain_mails::<ClaimedNotice>(usize::MAX).await.unwrap();
    assert_eq!(kinds(&mails(&pool, &closed).await), ["return-closed"]);
    for r in [accepted, closed] {
        clear(&pool, &r).await;
    }
    drop_database(&shared, database, pool).await;
}
