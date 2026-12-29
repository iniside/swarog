use opsapi::{Error, Identity, Status};
use shippingapi::{OrderReturn, ReturnState};
use sqlx::PgPool;
use storeapi::{Order, OrderCode, OrderCompany, PartialRefundAnswer, PartialRefundState, RefundPieces, RefundRefusal};
use storeevents::{OrderRefunded, PartialRefundOutcome, PartialRefundSettled, RefundReason};
use testdb::test_pool;
use PartialRefundOutcome::{Failed, Made};

use crate::projection;
use crate::return_refund_worker::{refusal_word, Claim, ClaimedRefund};
use crate::return_refunds::RefundAmounts;
use crate::returns_operator::{Moved, Opened, SeenReturn};
use crate::returns_tests::{ask, bought, delivered, put, read, request, store_has, withdraw};
use crate::service::lock_user;
use crate::tests::*;

/// Puts off the refunds other tests left due: a worker of one test would take them to its own store.
pub(crate) async fn quiet(pool: &PgPool) {
    sqlx::query("UPDATE shipping.return_refunds SET next_attempt_at = 'infinity'")
        .execute(pool)
        .await
        .unwrap();
}

/// A received return of one piece of each line, worth 150, of an order whose delivery cost 20.
pub(crate) async fn received(k: &Kit, owner: &Identity) -> OrderReturn {
    let order = delivered(k, owner).await;
    let made = ask(k, owner, &order, &[(0, 1), (1, 1)]).await.unwrap();
    sqlx::query("UPDATE shipping.returns SET state = 'received', delivery_price = 20 WHERE id = $1")
        .bind(&made.id)
        .execute(&k.pool)
        .await
        .unwrap();
    made
}

async fn press_as(
    k: &Kit,
    id: &str,
    changes: i32,
    lines: i64,
    delivery: i64,
    text: Option<&str>,
) -> Result<Moved, Error> {
    let seen = SeenReturn {
        id,
        state: "received",
        changes,
    };
    k.svc
        .press_refund(&seen, RefundAmounts { lines, delivery }, "ola", text)
        .await
}

/// Presses the refund of all of it and answers the key.
pub(crate) async fn press(k: &Kit, id: &str) -> String {
    let (_, changes) = state(&k.pool, id).await;
    assert_eq!(
        press_as(k, id, changes, 150, 20, None).await.unwrap(),
        Moved::Done { user_gone: false }
    );
    sqlx::query_scalar(
        "SELECT request_key FROM shipping.return_refunds WHERE return_id = $1 ORDER BY press DESC LIMIT 1",
    )
    .bind(id)
    .fetch_one(&k.pool)
    .await
    .unwrap()
}

pub(crate) async fn state(pool: &PgPool, id: &str) -> (String, i32) {
    sqlx::query_as("SELECT state, changes FROM shipping.returns WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The states of the presses of a return with store's last word on each.
async fn presses(pool: &PgPool, id: &str) -> Vec<(String, Option<String>)> {
    sqlx::query_as("SELECT state, last_answer FROM shipping.return_refunds WHERE return_id = $1 ORDER BY press")
        .bind(id)
        .fetch_all(pool)
        .await
        .unwrap()
}

fn row(state: &str, answer: Option<&str>) -> (String, Option<String>) {
    (state.into(), answer.map(str::to_owned))
}

/// The causes of the changes nobody pressed.
async fn causes(pool: &PgPool, id: &str) -> Vec<(String, String)> {
    sqlx::query_as(
        "SELECT state, cause FROM shipping.return_changes WHERE return_id = $1 AND made_by = 'store' ORDER BY seq",
    )
    .bind(id)
    .fetch_all(pool)
    .await
    .unwrap()
}

/// Runs the worker with the refund due now.
pub(crate) async fn work(k: &Kit, key: &str) {
    sqlx::query("UPDATE shipping.return_refunds SET next_attempt_at = now() WHERE request_key = $1")
        .bind(key)
        .execute(&k.pool)
        .await
        .unwrap();
    k.svc.drain_return_refunds(8).await.unwrap();
}

async fn claimed(k: &Kit) -> ClaimedRefund {
    match k.svc.claim_return_refund().await.unwrap() {
        Claim::Refund(refund) => refund,
        other => panic!("expected a claimed refund, got {other:?}"),
    }
}

/// Delivers store's event twice.
pub(crate) async fn settle(k: &Kit, order_id: &str, key: &str, outcome: PartialRefundOutcome) {
    for _ in 0..2 {
        let mut tx = k.pool.begin().await.unwrap();
        let e = PartialRefundSettled {
            refund_id: "refund-1".into(),
            key: key.into(),
            order_id: order_id.into(),
            user_id: "u".into(),
            outcome,
            currency: "PLN".into(),
            lines_amount: 150,
            delivery_amount: 20,
            lines: Vec::new(),
            card_share: None,
            extras_amount: None,
        };
        k.svc.on_refund_settled(&mut tx, &e).await.unwrap();
        tx.commit().await.unwrap();
    }
}

async fn give_back(k: &Kit, order_id: &str, reason: RefundReason) {
    let mut tx = k.pool.begin().await.unwrap();
    let e = OrderRefunded {
        order_id: order_id.into(),
        reason,
        lines: Vec::new(),
    };
    k.svc.on_order_refunded(&mut tx, &e).await.unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_return_is_worth_what_was_paid_with_the_promo_code() {
    let Some(pool) = test_pool().await else { return };
    let _guard = DB_LOCK.lock().await;
    let k = kit(&pool).await;
    quiet(&pool).await;
    let owner = user();
    let order = delivered(&k, &owner).await;
    // 15 % off 100 and 50.
    let mut o = Order {
        total: 213,
        lines_total: Some(213),
        code: Some(OrderCode {
            code: "FIFTEEN".into(),
            percent: 15,
            taken_off: 37,
        }),
        ..bought(&order, &owner)
    };
    for (line, paid) in o.lines.iter_mut().zip([85, 43]) {
        line.list_price = Some(line.unit_price);
        line.unit_price = paid;
    }
    store_has(&k, &order, Ok(o));
    let made = ask(&k, &owner, &order, &[(0, 1), (1, 1)]).await.unwrap();
    put(&pool, &made.id, "received").await;
    let above = press_as(&k, &made.id, 1, 129, 0, None).await.unwrap_err();
    assert_eq!(above.status, Status::Invalid, "the list price was not paid");
    let whole = press_as(&k, &made.id, 1, 128, 0, None).await.unwrap();
    assert_eq!(whole, Moved::Done { user_gone: false });
    cleanup(&pool, &order).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_return_of_a_company_is_worth_the_gross_it_paid() {
    let Some(pool) = test_pool().await else { return };
    let _guard = DB_LOCK.lock().await;
    let k = kit(&pool).await;
    quiet(&pool).await;
    let owner = user();
    let order = delivered(&k, &owner).await;
    let mut o = Order {
        company: Some(OrderCompany {
            id: "c1".into(),
            name: "Bistro".into(),
            ..OrderCompany::default()
        }),
        ..bought(&order, &owner)
    };
    for line in &mut o.lines {
        line.net_price = Some(line.unit_price * 100 / 123);
        line.net_total = Some(line.unit_price * line.quantity * 100 / 123);
    }
    store_has(&k, &order, Ok(o));
    let made = ask(&k, &owner, &order, &[(0, 1), (1, 1)]).await.unwrap();
    put(&pool, &made.id, "received").await;
    let above = press_as(&k, &made.id, 1, 151, 0, None).await.unwrap_err();
    assert_eq!(above.status, Status::Invalid);
    let whole = press_as(&k, &made.id, 1, 150, 0, None).await.unwrap();
    assert_eq!(whole, Moved::Done { user_gone: false });
    cleanup(&pool, &order).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_piece_of_a_split_line_is_worth_what_was_paid_for_it() {
    let Some(pool) = test_pool().await else { return };
    let _guard = DB_LOCK.lock().await;
    let k = kit(&pool).await;
    quiet(&pool).await;
    let owner = user();
    // Three pieces of one product, the first of them in a set, and the other part of the set.
    for (index, worth) in [(0, 90), (1, 100)] {
        let order = delivered(&k, &owner).await;
        let mut o = bought(&order, &owner);
        let mut in_set = o.lines[0].clone();
        in_set.quantity = 1;
        in_set.unit_price = 90;
        in_set.set = Some("s1".into());
        in_set.price_before_set = Some(100);
        o.lines.insert(0, in_set);
        for (at, line) in (0..).zip(&mut o.lines) {
            line.index = at;
        }
        o.total = 340;
        o.lines_total = Some(340);
        store_has(&k, &order, Ok(o));
        let more = ask(&k, &owner, &order, &[(0, 2)]).await.unwrap_err();
        assert_eq!(more.status, Status::Conflict, "the set has one piece");
        let made = ask(&k, &owner, &order, &[(index, 1)]).await.unwrap();
        put(&pool, &made.id, "received").await;
        let above = press_as(&k, &made.id, 1, worth + 1, 0, None).await.unwrap_err();
        assert_eq!(above.status, Status::Invalid);
        let whole = press_as(&k, &made.id, 1, worth, 0, None).await.unwrap();
        assert_eq!(whole, Moved::Done { user_gone: false });
        cleanup(&pool, &order).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_received_return_is_refunded_once_store_says_so() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let owner = user();
    let r = received(&k, &owner).await;

    let short = press_as(&k, &r.id, 1, 149, 20, None).await.unwrap_err();
    assert_eq!(short.status, Status::Invalid, "a lower amount needs a reason");
    assert_eq!(state(&pool, &r.id).await, ("received".into(), 1));
    assert!(presses(&pool, &r.id).await.is_empty());
    for (lines, delivery) in [(151, 0), (150, 21), (-1, 20), (150, -1), (0, 0), (i64::MAX, i64::MAX)] {
        let e = press_as(&k, &r.id, 1, lines, delivery, Some("x")).await.unwrap_err();
        assert_eq!(e.status, Status::Invalid, "{lines} {delivery}");
    }

    let moved = press_as(&k, &r.id, 1, 100, 20, Some("worn")).await.unwrap();
    assert_eq!(moved, Moved::Done { user_gone: false });
    assert_eq!(state(&pool, &r.id).await, ("refund_asked".into(), 2));
    // The same form sent again asks for nothing.
    let again = press_as(&k, &r.id, 1, 100, 20, Some("worn")).await.unwrap();
    assert_eq!(again, Moved::Stale { changes: 2 });
    assert_eq!(presses(&pool, &r.id).await, [row("asking", None)]);
    assert!(k.refunds.asked_for(&r.order_id).is_empty(), "the press calls nobody");

    let key = format!("return:{}:1", r.id);
    work(&k, &key).await;
    let asked = k.refunds.asked_for(&r.order_id);
    let piece = |index| RefundPieces { index, quantity: 1 };
    assert_eq!(
        asked,
        [Asked {
            order_id: r.order_id.clone(),
            key: key.clone(),
            lines: vec![piece(0), piece(1)],
            lines_amount: 100,
            delivery_amount: 20,
        }]
    );
    assert_eq!(presses(&pool, &r.id).await, [row("asked", Some("asked"))]);
    assert_eq!(state(&pool, &r.id).await.0, "refund_asked", "accepted is not made");

    settle(&k, &r.order_id, &key, Made).await;
    assert_eq!(state(&pool, &r.id).await, ("refunded".into(), 3));
    let sums: (i64, i64) =
        sqlx::query_as("SELECT lines_amount, delivery_amount FROM shipping.return_refunds WHERE request_key = $1")
            .bind(&key)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(sums, (150, 20), "the amounts are the ones store confirmed");
    let shown = read(&k, &owner, &r.order_id).await.returns.remove(0);
    let texts: Vec<_> = shown.changes.iter().map(|c| (c.state, c.text.as_deref())).collect();
    assert_eq!(
        texts,
        [
            (ReturnState::Requested, None),
            (ReturnState::RefundAsked, Some("worn")),
            (ReturnState::Refunded, None)
        ]
    );
    cleanup(&pool, &r.order_id).await;
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_answer_is_asked_for_under_the_same_key() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let r = received(&k, &user()).await;
    let key = press(&k, &r.id).await;

    // Store takes the request and its answer is lost; then a worker dies with the answer in hand.
    let down = (Status::Unavailable, true);
    k.refunds.down.lock().unwrap().insert(r.order_id.clone(), down);
    work(&k, &key).await;
    assert_eq!(presses(&pool, &r.id).await, [row("asking", None)]);
    k.refunds.down.lock().unwrap().clear();
    sqlx::query("UPDATE shipping.return_refunds SET next_attempt_at = now() WHERE request_key = $1")
        .bind(&key)
        .execute(&pool)
        .await
        .unwrap();
    let dead = claimed(&k).await;
    let late = k.svc.ask_store(&dead).await;
    assert_eq!(k.svc.claim_return_refund().await.unwrap(), Claim::Idle, "it is leased");

    work(&k, &key).await;
    let asked = k.refunds.asked_for(&r.order_id);
    assert_eq!(asked.len(), 3);
    assert!(asked.iter().all(|a| *a == asked[0]), "{asked:?}");
    assert_eq!(k.refunds.held.lock().unwrap().len(), 1);
    assert_eq!(presses(&pool, &r.id).await, [row("asked", Some("asked"))]);

    // The answer of the lost claim changes nothing.
    settle(&k, &r.order_id, &key, Failed).await;
    k.svc.record_told(&dead, late).await.unwrap();
    assert_eq!(presses(&pool, &r.id).await, [row("failed", Some("failed"))]);
    cleanup(&pool, &r.order_id).await;
    drop_database(&shared, database, pool).await;
}

/// An older store refuses no refund of an order with a gift card and does not take it either.
#[tokio::test(flavor = "multi_thread")]
async fn a_refund_store_put_off_goes_on_once_store_takes_it() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let r = received(&k, &user()).await;
    let key = press(&k, &r.id).await;
    let not_yet = (Status::Conflict, false);
    k.refunds.down.lock().unwrap().insert(r.order_id.clone(), not_yet);
    for _ in 0..12 {
        work(&k, &key).await;
    }
    assert_eq!(presses(&pool, &r.id).await, [row("asking", None)]);
    assert_eq!(state(&pool, &r.id).await.0, "refund_asked");

    k.refunds.down.lock().unwrap().clear();
    work(&k, &key).await;
    assert_eq!(presses(&pool, &r.id).await, [row("asked", Some("asked"))]);
    let asked = k.refunds.asked_for(&r.order_id);
    assert!(asked.iter().all(|a| *a == asked[0]), "{asked:?}");
    settle(&k, &r.order_id, &key, Made).await;
    assert_eq!(state(&pool, &r.id).await.0, "refunded");
    cleanup(&pool, &r.order_id).await;
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_store_that_does_not_answer_refuses_nothing_and_blocks_nobody() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    // An older store answers `NotFound` to a method it does not know.
    for status in [Status::Unavailable, Status::NotFound, Status::Internal, Status::Invalid] {
        let (stuck, next) = (received(&k, &user()).await, received(&k, &user()).await);
        let keys = (press(&k, &stuck.id).await, press(&k, &next.id).await);
        k.refunds
            .down
            .lock()
            .unwrap()
            .insert(stuck.order_id.clone(), (status, false));
        k.svc.drain_return_refunds(8).await.unwrap();
        assert_eq!(state(&pool, &stuck.id).await.0, "refund_asked", "{status:?}");
        assert_eq!(presses(&pool, &stuck.id).await, [row("asking", None)]);
        assert_eq!(presses(&pool, &next.id).await, [row("asked", Some("asked"))]);
        let (error, later): (Option<String>, bool) = sqlx::query_as(
            "SELECT last_error, next_attempt_at > now() FROM shipping.return_refunds WHERE request_key = $1",
        )
        .bind(&keys.0)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!((error.as_deref(), later), (Some("scripted answer"), true));

        k.refunds.down.lock().unwrap().clear();
        work(&k, &keys.0).await;
        assert_eq!(presses(&pool, &stuck.id).await, [row("asked", Some("asked"))]);
        quiet(&pool).await;
        cleanup(&pool, &stuck.order_id).await;
        cleanup(&pool, &next.order_id).await;
    }
    drop_database(&shared, database, pool).await;
}

/// The states of the order's return as its customer reads them.
async fn told_states(k: &Kit, owner: &Identity, order_id: &str) -> Vec<ReturnState> {
    let told = read(k, owner, order_id).await.returns.remove(0);
    told.changes.iter().map(|c| c.state).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_takes_the_return_back_and_a_new_press_has_a_new_key() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let answers = [
        (PartialRefundAnswer::UnknownOrder, "unknown_order"),
        (
            PartialRefundAnswer::Refused(RefundRefusal::Amount),
            refusal_word(RefundRefusal::Amount),
        ),
        (
            PartialRefundAnswer::Refused(RefundRefusal::WholeRefund),
            refusal_word(RefundRefusal::WholeRefund),
        ),
    ];
    for (answer, why) in answers {
        let owner = user();
        let r = received(&k, &owner).await;
        press_as(&k, &r.id, 1, 150, 0, Some("a worn handle")).await.unwrap();
        let first = format!("return:{}:1", r.id);
        k.refunds.answers.lock().unwrap().insert(r.order_id.clone(), answer);
        work(&k, &first).await;
        assert_eq!(state(&pool, &r.id).await, ("received".into(), 3));
        assert_eq!(presses(&pool, &r.id).await, [row("refused", Some(why))]);
        assert_eq!(
            causes(&pool, &r.id).await,
            [("received".to_string(), "refund_refused".to_string())]
        );
        // The customer is told of no refund: neither on the page nor by mail.
        let told = read(&k, &owner, &r.order_id).await.returns.remove(0);
        assert_eq!(told.state, ReturnState::Received);
        assert_eq!(told.changes, r.changes);
        let mails = "SELECT count(*) FROM shipping.return_mail_jobs WHERE return_id = $1";
        let mails: i64 = sqlx::query_scalar(mails).bind(&r.id).fetch_one(&pool).await.unwrap();
        assert_eq!(mails, 0);
        // A refused key is never asked for again.
        work(&k, &first).await;
        assert_eq!(k.refunds.asked_for(&r.order_id).len(), 1);

        k.refunds.answers.lock().unwrap().clear();
        let second = press(&k, &r.id).await;
        assert_ne!(first, second);
        work(&k, &second).await;
        // A refund that failed at the provider is told, before and after a refusal.
        settle(&k, &r.order_id, &second, Failed).await;
        let failed = [ReturnState::Requested, ReturnState::RefundAsked, ReturnState::Received];
        assert_eq!(told_states(&k, &owner, &r.order_id).await, failed);
        let third = press(&k, &r.id).await;
        let refused = PartialRefundAnswer::Refused(RefundRefusal::LinesAmount);
        k.refunds.answers.lock().unwrap().insert(r.order_id.clone(), refused);
        work(&k, &third).await;
        assert_eq!(told_states(&k, &owner, &r.order_id).await, failed);
        k.refunds.answers.lock().unwrap().clear();
        let fourth = press(&k, &r.id).await;
        settle(&k, &r.order_id, &fourth, Made).await;
        assert_eq!(state(&pool, &r.id).await, ("refunded".into(), 9));
        cleanup(&pool, &r.order_id).await;
    }
    drop_database(&shared, database, pool).await;
}

/// Every word of store counts whenever it comes: before the worker asked, while its answer is on the way, after it.
#[tokio::test(flavor = "multi_thread")]
async fn the_last_event_decides_whenever_it_comes() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    #[derive(Debug, PartialEq)]
    enum When {
        BeforeAsking,
        BeforeTheAnswer,
        After,
    }
    let words = [
        vec![Made],
        vec![Failed],
        vec![Made, Failed],
        vec![Failed, Made],
        vec![Made, Failed, Made],
    ];
    for when in [When::BeforeAsking, When::BeforeTheAnswer, When::After] {
        for told in &words {
            let r = received(&k, &user()).await;
            let key = press(&k, &r.id).await;
            let mut on_its_way = None;
            match when {
                When::BeforeAsking => {}
                When::BeforeTheAnswer => {
                    let claim = claimed(&k).await;
                    let answer = k.svc.ask_store(&claim).await;
                    on_its_way = Some((claim, answer));
                }
                When::After => work(&k, &key).await,
            }
            for outcome in told {
                settle(&k, &r.order_id, &key, *outcome).await;
            }
            if let Some((claim, answer)) = on_its_way {
                k.svc.record_told(&claim, answer).await.unwrap();
            }
            work(&k, &key).await;
            let (want, press_state) = match told.last() {
                Some(Made) => ("refunded", "made"),
                _ => ("received", "failed"),
            };
            assert_eq!(
                state(&pool, &r.id).await,
                (want.to_string(), 2 + told.len() as i32),
                "{when:?} {told:?}"
            );
            assert_eq!(presses(&pool, &r.id).await, [row(press_state, Some(press_state))]);
            let asked = k.refunds.asked_for(&r.order_id).len();
            assert_eq!(asked, usize::from(when != When::BeforeAsking));
            cleanup(&pool, &r.order_id).await;
        }
    }
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failure_after_refunded_takes_the_return_back_beside_a_newer_open_one() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let owner = user();
    let r = received(&k, &owner).await;
    let first = press(&k, &r.id).await;
    work(&k, &first).await;
    settle(&k, &r.order_id, &first, Made).await;
    let newer = ask(&k, &owner, &r.order_id, &[(0, 1)]).await.unwrap();

    settle(&k, &r.order_id, &first, Failed).await;
    assert_eq!(state(&pool, &r.id).await, ("received".into(), 4));
    assert_eq!(state(&pool, &newer.id).await, ("requested".into(), 1));
    assert_eq!(
        causes(&pool, &r.id).await.last().unwrap(),
        &("received".to_string(), "refund_failed".to_string())
    );

    let second = press(&k, &r.id).await;
    work(&k, &second).await;
    settle(&k, &r.order_id, &second, Made).await;
    assert_eq!(state(&pool, &r.id).await.0, "refunded");
    // The first one made and failed once more takes nothing back: the second was made.
    settle(&k, &r.order_id, &first, Made).await;
    settle(&k, &r.order_id, &first, Failed).await;
    assert_eq!(state(&pool, &r.id).await.0, "refunded");
    assert_eq!(state(&pool, &newer.id).await, ("requested".into(), 1));
    cleanup(&pool, &r.order_id).await;
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_customer_reads_an_amount_only_while_store_says_it_is_made() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let owner = user();
    let r = received(&k, &owner).await;
    assert_eq!((r.refunded, r.opened_by_shop), (None, Some(false)));
    let refunded = async || read(&k, &owner, &r.order_id).await.returns.remove(0).refunded;

    // An amount lower than the one store then confirms.
    press_as(&k, &r.id, 1, 100, 0, Some("worn")).await.unwrap();
    let first = format!("return:{}:1", r.id);
    assert_eq!(refunded().await, None, "asked for");
    work(&k, &first).await;
    k.refunds.stands(&first, PartialRefundState::Made);
    work(&k, &first).await;
    assert_eq!(presses(&pool, &r.id).await, [row("asked", Some("made"))]);
    assert_eq!(refunded().await, None, "the event did not come yet");
    settle(&k, &r.order_id, &first, Made).await;
    assert_eq!(refunded().await, Some(170));
    settle(&k, &r.order_id, &first, Failed).await;
    assert_eq!(refunded().await, None, "it failed after it was made");

    let second = press(&k, &r.id).await;
    assert_eq!(refunded().await, None);
    settle(&k, &r.order_id, &second, Made).await;
    assert_eq!(refunded().await, Some(170), "the failed one does not count");
    cleanup(&pool, &r.order_id).await;
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_customer_reads_that_the_shop_opened_the_return() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let order = delivered(&k, &owner).await;
    let asked = request(&[(0, 1)]);
    let opened = k.svc.open_for_customer(&order, 0, &asked, "ola").await.unwrap();
    assert!(matches!(opened, Opened::Done(r) if r.opened_by_shop == Some(true)));
    // What happens later does not change who opened it.
    let id = read(&k, &owner, &order).await.returns.remove(0).id;
    let shown = withdraw(&k, &owner, &id).await.unwrap();
    assert_eq!(shown.opened_by_shop, Some(true));
    cleanup(&pool, &order).await;
}

/// Store finds that the provider made a refund it had taken as failed, after the operator went on.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_refund_that_was_made_after_all_counts() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let r = received(&k, &user()).await;
    let first = press(&k, &r.id).await;
    work(&k, &first).await;
    settle(&k, &r.order_id, &first, Failed).await;
    let second = press(&k, &r.id).await;
    settle(&k, &r.order_id, &first, Made).await;
    assert_eq!(state(&pool, &r.id).await.0, "refunded");
    let refused = PartialRefundAnswer::Refused(RefundRefusal::Quantity);
    k.refunds.answers.lock().unwrap().insert(r.order_id.clone(), refused);
    work(&k, &second).await;
    assert_eq!(state(&pool, &r.id).await.0, "refunded");
    assert_eq!(
        presses(&pool, &r.id).await,
        [row("made", Some("made")), row("refused", Some("quantity"))]
    );
    cleanup(&pool, &r.order_id).await;

    let closed = received(&k, &user()).await;
    let key = press(&k, &closed.id).await;
    settle(&k, &closed.order_id, &key, Failed).await;
    put(&pool, &closed.id, "closed").await;
    settle(&k, &closed.order_id, &key, Made).await;
    assert_eq!(state(&pool, &closed.id).await.0, "refunded");
    cleanup(&pool, &closed.order_id).await;
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_whole_refund_or_a_chargeback_settles_a_return_in_refund_asked() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    for (reason, cause) in [
        (RefundReason::Refund, "refund"),
        (RefundReason::Chargeback, "chargeback"),
    ] {
        // Never asked for: store is not called at all.
        let r = received(&k, &user()).await;
        let key = press(&k, &r.id).await;
        give_back(&k, &r.order_id, reason).await;
        assert_eq!(state(&pool, &r.id).await, ("stopped".into(), 3));
        assert_eq!(causes(&pool, &r.id).await, [("stopped".to_string(), cause.to_string())]);
        work(&k, &key).await;
        assert!(k.refunds.asked_for(&r.order_id).is_empty());
        assert_eq!(presses(&pool, &r.id).await, [row("refused", Some("given_back"))]);
        assert_eq!(state(&pool, &r.id).await, ("stopped".into(), 3));
        cleanup(&pool, &r.order_id).await;

        // The request is on its way: store took the whole refund first and refuses it.
        let r = received(&k, &user()).await;
        press(&k, &r.id).await;
        let claim = claimed(&k).await;
        give_back(&k, &r.order_id, reason).await;
        let refused = PartialRefundAnswer::Refused(RefundRefusal::WholeRefund);
        k.refunds.answers.lock().unwrap().insert(r.order_id.clone(), refused);
        let told = k.svc.ask_store(&claim).await;
        k.svc.record_told(&claim, told).await.unwrap();
        assert_eq!(state(&pool, &r.id).await, ("stopped".into(), 3));
        assert_eq!(presses(&pool, &r.id).await, [row("refused", Some("whole_refund"))]);
        cleanup(&pool, &r.order_id).await;

        // Its answer was lost: only store knows whether it took it, so it is asked once more.
        let r = received(&k, &user()).await;
        let key = press(&k, &r.id).await;
        let down = (Status::Unavailable, true);
        k.refunds.down.lock().unwrap().insert(r.order_id.clone(), down);
        work(&k, &key).await;
        k.refunds.down.lock().unwrap().clear();
        give_back(&k, &r.order_id, reason).await;
        work(&k, &key).await;
        assert_eq!(k.refunds.asked_for(&r.order_id).len(), 2);
        assert_eq!(presses(&pool, &r.id).await, [row("asked", Some("asked"))]);
        assert_eq!(state(&pool, &r.id).await.0, "stopped");
        settle(&k, &r.order_id, &key, Failed).await;
        assert_eq!(state(&pool, &r.id).await, ("stopped".into(), 3));
        cleanup(&pool, &r.order_id).await;

        // Made all the same: both events lead to the same end in either order.
        for made_first in [true, false] {
            let r = received(&k, &user()).await;
            let key = press(&k, &r.id).await;
            work(&k, &key).await;
            if made_first {
                settle(&k, &r.order_id, &key, Made).await;
                give_back(&k, &r.order_id, reason).await;
            } else {
                give_back(&k, &r.order_id, reason).await;
                assert_eq!(state(&pool, &r.id).await.0, "stopped");
                settle(&k, &r.order_id, &key, Made).await;
            }
            assert_eq!(state(&pool, &r.id).await.0, "refunded", "made first: {made_first}");
            settle(&k, &r.order_id, &key, Failed).await;
            assert_eq!(state(&pool, &r.id).await.0, "stopped");
            cleanup(&pool, &r.order_id).await;
        }
    }
    drop_database(&shared, database, pool).await;
}

/// An older process records that the payment was given back and leaves the return as it was.
#[tokio::test(flavor = "multi_thread")]
async fn the_press_and_the_worker_see_a_payment_given_back() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let mark = |order: String| {
        sqlx::query("UPDATE shipping.order_facts SET refunded_at = now() WHERE order_id = $1")
            .bind(order)
            .execute(&pool)
    };
    let r = received(&k, &user()).await;
    mark(r.order_id.clone()).await.unwrap();
    assert_eq!(press_as(&k, &r.id, 1, 150, 0, None).await.unwrap(), Moved::Stopped);
    assert_eq!(state(&pool, &r.id).await, ("stopped".into(), 2));
    assert!(presses(&pool, &r.id).await.is_empty());
    cleanup(&pool, &r.order_id).await;

    let r = received(&k, &user()).await;
    let key = press(&k, &r.id).await;
    mark(r.order_id.clone()).await.unwrap();
    work(&k, &key).await;
    assert_eq!(state(&pool, &r.id).await, ("stopped".into(), 3));
    assert!(k.refunds.asked_for(&r.order_id).is_empty());
    cleanup(&pool, &r.order_id).await;

    // A refund that fails before the event about the whole payment came through an older process.
    let r = received(&k, &user()).await;
    let key = press(&k, &r.id).await;
    work(&k, &key).await;
    mark(r.order_id.clone()).await.unwrap();
    settle(&k, &r.order_id, &key, Failed).await;
    assert_eq!(state(&pool, &r.id).await.0, "stopped");
    cleanup(&pool, &r.order_id).await;
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_parked_refund_waits_and_is_only_read() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let r = received(&k, &user()).await;
    let key = press(&k, &r.id).await;
    work(&k, &key).await;
    k.refunds.stands(&key, PartialRefundState::WaitingForOperator);
    work(&k, &key).await;
    assert_eq!(state(&pool, &r.id).await, ("refund_asked".into(), 2));
    assert_eq!(
        presses(&pool, &r.id).await,
        [row("parked", Some("waiting_for_operator"))]
    );
    // An outage in between leaves it as it is.
    k.refunds
        .down
        .lock()
        .unwrap()
        .insert(r.order_id.clone(), (Status::Unavailable, false));
    work(&k, &key).await;
    assert_eq!(presses(&pool, &r.id).await[0].0, "parked");
    k.refunds.down.lock().unwrap().clear();
    k.refunds.stands(&key, PartialRefundState::Asked);
    work(&k, &key).await;
    assert_eq!(presses(&pool, &r.id).await, [row("asked", Some("asked"))]);
    // What a read says of the end waits for the event, which tells it in order.
    k.refunds.stands(&key, PartialRefundState::Made);
    work(&k, &key).await;
    assert_eq!(state(&pool, &r.id).await.0, "refund_asked");
    assert_eq!(k.refunds.asked_for(&r.order_id).len(), 1);
    settle(&k, &r.order_id, &key, Made).await;
    assert_eq!(state(&pool, &r.id).await, ("refunded".into(), 3));
    cleanup(&pool, &r.order_id).await;
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refund_of_a_deleted_user_finishes_without_a_text() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let owner = user();
    let r = received(&k, &owner).await;
    assert!(press_as(&k, &r.id, 1, 100, 0, Some("worn")).await.is_ok());
    let key = format!("return:{}:1", r.id);
    let mut purge = pool.begin().await.unwrap();
    projection::plant_purged_user(&mut purge, &uid(&owner)).await.unwrap();
    purge.commit().await.unwrap();
    fire(&k.svc, &pool, projection::PURGE_SCHEDULE_NAME).await;

    work(&k, &key).await;
    settle(&k, &r.order_id, &key, Made).await;
    assert_eq!(state(&pool, &r.id).await.0, "refunded");
    settle(&k, &r.order_id, &key, Failed).await;
    let moved = press_as(&k, &r.id, 4, 90, 0, Some("Jan Kowalski")).await.unwrap();
    assert_eq!(moved, Moved::Done { user_gone: true });
    settle(&k, &r.order_id, &format!("return:{}:2", r.id), Made).await;
    assert_eq!(state(&pool, &r.id).await.0, "refunded");
    let texts: i64 = sqlx::query_scalar("SELECT count(*) FROM shipping.return_texts WHERE return_id = $1")
        .bind(&r.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(texts, 0);
    cleanup(&pool, &r.order_id).await;
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_operators_ask_for_one_refund_and_two_workers_claim_it_once() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let owner = user();
    let r = received(&k, &owner).await;
    let mut gate = pool.begin().await.unwrap();
    lock_user(&mut gate, &uid(&owner)).await.unwrap();
    let (a, b, ()) = tokio::join!(
        press_as(&k, &r.id, 1, 150, 0, None),
        press_as(&k, &r.id, 1, 150, 20, None),
        async {
            wait_parked(&pool, &owner, 2, || false).await;
            gate.commit().await.unwrap();
        }
    );
    let done = [a.unwrap(), b.unwrap()];
    assert!(done.contains(&Moved::Done { user_gone: false }) && done.contains(&Moved::Stale { changes: 2 }));
    assert_eq!(presses(&pool, &r.id).await.len(), 1);

    let (a, b) = tokio::join!(k.svc.claim_return_refund(), k.svc.claim_return_refund());
    let claims = [a.unwrap(), b.unwrap()];
    let won = claims.iter().filter(|c| matches!(c, Claim::Refund(_))).count();
    assert_eq!(won, 1, "{claims:?}");
    cleanup(&pool, &r.order_id).await;
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_event_of_another_order_or_key_moves_nothing() {
    let Some(pool) = test_pool().await else { return };
    let _guard = DB_LOCK.lock().await;
    let k = kit(&pool).await;
    quiet(&pool).await;
    let r = received(&k, &user()).await;
    let key = press(&k, &r.id).await;
    settle(&k, &uuid(), &key, Made).await;
    settle(&k, &r.order_id, "admin:form-1", Made).await;
    assert_eq!(state(&pool, &r.id).await, ("refund_asked".into(), 2));
    assert_eq!(presses(&pool, &r.id).await, [row("asking", None)]);
    cleanup(&pool, &r.order_id).await;
}
