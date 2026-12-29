use opsapi::{Error, Identity, Status};
use shippingapi::{
    OrderReturn, OrderReturns, ReturnPieces, ReturnReason, ReturnRequest, ReturnState, ShipmentStatus,
    MAX_RETURNS_PER_DAY, MAX_RETURN_LINES, MAX_RETURN_NOTE_BYTES,
};
use sqlx::PgPool;
use storeapi::{Order, OrderLine, OrderState, ProductKind};
use testdb::test_pool;

use crate::projection;
use crate::returns::{parse_return_days, DEFAULT_RETURN_DAYS};
use crate::tests::*;

/// An order of 2 pieces of line 0 at 100 and 1 piece of line 1 at 50, as store answers it.
pub(crate) fn bought(order_id: &str, owner: &Identity) -> Order {
    let line = |index, quantity, unit_price| OrderLine {
        index,
        product_id: format!("p{index}"),
        kind: ProductKind::Physical,
        external_ref: format!("SKU-{index}"),
        title: format!("Pan {index}"),
        quantity,
        unit_price,
        list_price: None,
        set: None,
        price_before_set: None,
        net_price: None,
        net_total: None,
        extras: Vec::new(),
    };
    Order {
        id: order_id.into(),
        user_id: uid(owner),
        source: "own".into(),
        state: OrderState::Fulfilled,
        currency: "PLN".into(),
        total: 250,
        lines_total: Some(250),
        extras_total: None,
        lines: vec![line(0, 2, 100), line(1, 1, 50)],
        delivery: None,
        number: None,
        attention: Vec::new(),
        created_at: "2026-12-01T10:00:00Z".into(),
        payable_until: None,
        paid_at: Some("2026-12-01T10:05:00Z".into()),
        paid_provider: Some("fake".into()),
        paid_method: None,
        cancelled_at: None,
        refund_requested_at: None,
        refunded_at: None,
        charged_back_at: None,
        refunded_in_parts: None,
        code: None,
        sets: Vec::new(),
        stock_choice: None,
        open_stock_choices: None,
        mismatched_payments: Vec::new(),
        vat: None,
        company: None,
        approval_id: None,
        recurring: None,
        card: None,
    }
}

pub(crate) fn store_has(k: &Kit, order_id: &str, order: Result<Order, Error>) {
    k.orders.found.lock().unwrap().insert(order_id.into(), order);
}

/// A delivered order of `owner`.
pub(crate) async fn delivered(k: &Kit, owner: &Identity) -> String {
    let id = shipment(k, owner).await;
    record(k, &id, ShipmentStatus::Shipped, "T-1", "k1").await.unwrap();
    record(k, &id, ShipmentStatus::Delivered, "", "k2").await.unwrap();
    store_has(k, &id, Ok(bought(&id, owner)));
    id
}

pub(crate) fn request(pieces: &[(u32, i64)]) -> ReturnRequest {
    ReturnRequest {
        lines: pieces
            .iter()
            .map(|&(index, quantity)| ReturnPieces { index, quantity })
            .collect(),
        reason: ReturnReason::TooSmall,
        note: None,
    }
}

pub(crate) async fn ask(k: &Kit, who: &Identity, order_id: &str, pieces: &[(u32, i64)]) -> Result<OrderReturn, Error> {
    k.delivery
        .ask_return(who.clone(), order_id.into(), request(pieces))
        .await
}

pub(crate) async fn withdraw(k: &Kit, who: &Identity, return_id: &str) -> Result<OrderReturn, Error> {
    k.delivery.withdraw_return(who.clone(), return_id.into()).await
}

pub(crate) async fn read(k: &Kit, who: &Identity, order_id: &str) -> OrderReturns {
    k.delivery.my_returns(who.clone(), order_id.into()).await.unwrap()
}

/// The status and the message of a refusal.
fn refused<T: std::fmt::Debug>(answer: Result<T, Error>) -> (Status, String) {
    let e = answer.unwrap_err();
    (e.status, e.msg)
}

fn states(r: &OrderReturn) -> Vec<ReturnState> {
    r.changes.iter().map(|c| c.state).collect()
}

/// Puts a return in `state` without counting a change.
pub(crate) async fn put(pool: &PgPool, return_id: &str, state: &str) {
    sqlx::query("UPDATE shipping.returns SET state = $2 WHERE id = $1")
        .bind(return_id)
        .bind(state)
        .execute(pool)
        .await
        .unwrap();
}

/// Moves the first 'delivered' record so many days back.
pub(crate) async fn delivered_days_ago(pool: &PgPool, order_id: &str, days: i32) {
    sqlx::query(
        "UPDATE shipping.status_records SET created_at = now() - make_interval(days => $2) \
          WHERE order_id = $1 AND status = 'delivered'",
    )
    .bind(order_id)
    .bind(days)
    .execute(pool)
    .await
    .unwrap();
}

/// Waits until a statement waits for a lock of the backend `holder`.
pub(crate) async fn wait_blocked_by(pool: &PgPool, holder: i32) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let blocked: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1 = ANY (pg_blocking_pids(pid)))")
                .bind(holder)
                .fetch_one(pool)
                .await
                .unwrap();
        if blocked {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "nothing waited for the held lock");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

pub(crate) async fn count(pool: &PgPool, order_id: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM shipping.returns WHERE order_id = $1")
        .bind(order_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_customer_asks_reads_and_withdraws() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = delivered(&k, &owner).await;

    let before = read(&k, &owner, &id).await;
    assert!(before.can_ask && before.held.is_empty() && before.returns.is_empty());
    let want: String = sqlx::query_scalar("SELECT ((now() AT TIME ZONE 'UTC')::date + 30)::text")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(before.last_day, Some(want));

    let mut asked = request(&[(1, 1), (0, 1)]);
    asked.note = Some("  too small\nfor us ".into());
    let made = k.delivery.ask_return(owner.clone(), id.clone(), asked).await.unwrap();
    assert_eq!(
        (made.state, made.reason),
        (ReturnState::Requested, ReturnReason::TooSmall)
    );
    assert_eq!(made.order_id, id);
    assert_eq!(made.lines, request(&[(0, 1), (1, 1)]).lines);
    assert_eq!(states(&made), [ReturnState::Requested]);
    assert_eq!(made.changes[0].text.as_deref(), Some("too small\nfor us"));
    assert!(made.changes[0].at.ends_with('Z'));

    let open = read(&k, &owner, &id).await;
    assert!(!open.can_ask);
    assert_eq!(open.held, made.lines);
    assert_eq!(open.returns, std::slice::from_ref(&made));
    let priced: Vec<(i32, i64, String)> = sqlx::query_as(
        "SELECT line_index, unit_price, title FROM shipping.return_lines WHERE return_id = $1 ORDER BY line_index",
    )
    .bind(&made.id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(priced, [(0, 100, "Pan 0".into()), (1, 50, "Pan 1".into())]);

    let gone = withdraw(&k, &owner, &made.id).await.unwrap();
    assert_eq!(states(&gone), [ReturnState::Requested, ReturnState::Withdrawn]);
    assert_eq!(
        withdraw(&k, &owner, &made.id).await.unwrap(),
        gone,
        "a repeat changes nothing"
    );
    let after = read(&k, &owner, &id).await;
    assert!(after.can_ask && after.held.is_empty());
    assert_eq!(after.returns, [gone]);
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_an_unanswered_return_is_withdrawn() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = delivered(&k, &owner).await;
    let made = ask(&k, &owner, &id, &[(0, 1)]).await.unwrap();
    for state in [
        "accepted",
        "received",
        "refund_asked",
        "refunded",
        "rejected",
        "closed",
        "stopped",
    ] {
        put(&pool, &made.id, state).await;
        assert_eq!(
            refused(withdraw(&k, &owner, &made.id).await).0,
            Status::Conflict,
            "{state}"
        );
    }
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM shipping.return_changes WHERE return_id = $1")
        .bind(&made.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 1);
    cleanup(&pool, &id).await;
}

/// Another user's order or return answers exactly what an unknown one does.
#[tokio::test(flavor = "multi_thread")]
async fn a_foreign_order_or_return_looks_like_an_unknown_one() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = delivered(&k, &owner).await;
    let made = ask(&k, &owner, &id, &[(0, 1)]).await.unwrap();
    let eve = user();

    for pieces in [&[(0, 1)][..], &[(0, 99)], &[(7, 1)]] {
        let foreign = refused(ask(&k, &eve, &id, pieces).await);
        assert_eq!(foreign.0, Status::NotFound);
        for unknown in [uuid(), "not-an-id".into()] {
            assert_eq!(foreign, refused(ask(&k, &eve, &unknown, pieces).await));
        }
    }
    let foreign = refused(withdraw(&k, &eve, &made.id).await);
    assert_eq!(foreign.0, Status::NotFound);
    let foreign_read = refused(k.delivery.my_returns(eve.clone(), id.clone()).await);
    assert_eq!(foreign_read.0, Status::NotFound);
    for unknown in [uuid(), "not-an-id".into()] {
        assert_eq!(foreign, refused(withdraw(&k, &eve, &unknown).await));
        assert_eq!(foreign_read, refused(k.delivery.my_returns(eve.clone(), unknown).await));
    }
    let kept = read(&k, &owner, &id).await;
    assert_eq!(kept.returns, [made]);
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_return_waits_for_the_delivery_and_ends_with_the_last_day() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = shipment(&k, &owner).await;
    store_has(&k, &id, Ok(bought(&id, &owner)));
    record(&k, &id, ShipmentStatus::Shipped, "T-1", "k1").await.unwrap();
    let early = refused(ask(&k, &owner, &id, &[(0, 1)]).await);
    assert_eq!(early, (Status::Conflict, "the order is not delivered".into()));
    let shown = read(&k, &owner, &id).await;
    assert_eq!((shown.last_day, shown.can_ask), (None, false));

    record(&k, &id, ShipmentStatus::Delivered, "", "k2").await.unwrap();
    delivered_days_ago(&pool, &id, DEFAULT_RETURN_DAYS + 1).await;
    // A corrected tracking number adds a second, newer 'delivered' record, which moves nothing.
    record(&k, &id, ShipmentStatus::Delivered, "T-2", "k3").await.unwrap();
    let late = refused(ask(&k, &owner, &id, &[(0, 1)]).await);
    assert_eq!(
        late,
        (Status::Conflict, "the last day to ask for a return has passed".into())
    );
    let shown = read(&k, &owner, &id).await;
    assert!(shown.last_day.is_some() && !shown.can_ask);

    sqlx::query("DELETE FROM shipping.status_records WHERE order_id = $1 AND idempotency_key = 'k3'")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    delivered_days_ago(&pool, &id, DEFAULT_RETURN_DAYS).await;
    assert!(read(&k, &owner, &id).await.can_ask, "the last day itself counts");
    ask(&k, &owner, &id, &[(0, 1)]).await.unwrap();
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pieces_are_counted_across_the_returns_of_an_order() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = delivered(&k, &owner).await;
    let too_many = (Status::Conflict, "more pieces than are left to return".to_string());

    assert_eq!(refused(ask(&k, &owner, &id, &[(0, 3)]).await), too_many);
    let first = ask(&k, &owner, &id, &[(0, 1)]).await.unwrap();
    for open in ["requested", "accepted", "received", "refund_asked"] {
        put(&pool, &first.id, open).await;
        let second = refused(ask(&k, &owner, &id, &[(1, 1)]).await);
        assert_eq!(
            second,
            (Status::Conflict, "the order has an open return".into()),
            "{open}"
        );
    }

    put(&pool, &first.id, "refunded").await;
    assert_eq!(refused(ask(&k, &owner, &id, &[(0, 2)]).await), too_many);
    let second = ask(&k, &owner, &id, &[(0, 1), (1, 1)]).await.unwrap();
    put(&pool, &second.id, "refunded").await;
    let shown = read(&k, &owner, &id).await;
    assert_eq!(shown.held, request(&[(0, 2), (1, 1)]).lines);
    assert_eq!(refused(ask(&k, &owner, &id, &[(1, 1)]).await), too_many);

    for freed in ["rejected", "withdrawn", "closed"] {
        put(&pool, &second.id, freed).await;
        assert_eq!(read(&k, &owner, &id).await.held, first.lines, "{freed}");
    }
    let third = ask(&k, &owner, &id, &[(0, 1), (1, 1)]).await.unwrap();
    let shown = read(&k, &owner, &id).await;
    let ids: Vec<&str> = shown.returns.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, [&third.id, &second.id, &first.id], "the newest first");
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_customer_asks_a_few_times_a_day() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = delivered(&k, &owner).await;
    for _ in 0..MAX_RETURNS_PER_DAY {
        let made = ask(&k, &owner, &id, &[(0, 1)]).await.unwrap();
        withdraw(&k, &owner, &made.id).await.unwrap();
    }
    let (status, text) = refused(ask(&k, &owner, &id, &[(0, 1)]).await);
    assert_eq!(status, Status::Conflict);
    assert!(text.contains("24 hours"), "{text}");
    assert_eq!(count(&pool, &id).await, MAX_RETURNS_PER_DAY);

    sqlx::query(
        "UPDATE shipping.returns SET created_at = now() - interval '25 hours' \
          WHERE id = (SELECT id FROM shipping.returns WHERE order_id = $1 LIMIT 1)",
    )
    .bind(&id)
    .execute(&pool)
    .await
    .unwrap();
    ask(&k, &owner, &id, &[(0, 1)]).await.unwrap();
    cleanup(&pool, &id).await;
}

/// The function takes an operator for whom neither the last day nor the daily limit counts, but the pieces do.
#[tokio::test(flavor = "multi_thread")]
async fn an_operator_opens_a_return_after_the_last_day() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = delivered(&k, &owner).await;
    delivered_days_ago(&pool, &id, 200).await;
    let open = |quantity: i64| {
        sqlx::query_scalar::<_, String>(
            "SELECT outcome FROM shipping.ask_return($1, $2, 'op', 30, 0, 'other', NULL, 'PLN', 0, \
             ARRAY[0], ARRAY[$3], ARRAY[2::bigint], ARRAY[100::bigint], ARRAY['Pan'])",
        )
        .bind(uid(&owner))
        .bind(id.clone())
        .bind(quantity)
        .fetch_one(&pool)
    };
    assert_eq!(open(3).await.unwrap(), "pieces");
    assert_eq!(open(2).await.unwrap(), "opened");
    let by: (String, Option<String>) = sqlx::query_as(
        "SELECT c.made_by, c.operator FROM shipping.return_changes c JOIN shipping.returns r ON r.id = c.return_id \
          WHERE r.order_id = $1",
    )
    .bind(&id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(by, ("operator".into(), Some("op".into())));
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_requests_at_one_moment_open_one_return() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = delivered(&k, &owner).await;
    // Both calls are under way before either decides.
    let mut gate = pool.begin().await.unwrap();
    crate::service::lock_user(&mut gate, &uid(&owner)).await.unwrap();
    let pieces = [(0, 2)];
    let (a, b, ()) = tokio::join!(ask(&k, &owner, &id, &pieces), ask(&k, &owner, &id, &pieces), async {
        wait_parked(&pool, &owner, 2, || false).await;
        gate.commit().await.unwrap();
    });
    let (won, lost) = if a.is_ok() { (a, b) } else { (b, a) };
    won.unwrap();
    assert_eq!(refused(lost).0, Status::Conflict);
    assert_eq!(count(&pool, &id).await, 1);
    cleanup(&pool, &id).await;
}

/// The refund event holds the order's row while the customer asks: the request sees the refund.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_beside_the_refund_of_the_order_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = delivered(&k, &owner).await;
    let mut refund = pool.begin().await.unwrap();
    let e = storeevents::OrderRefunded {
        order_id: id.clone(),
        reason: storeevents::RefundReason::Refund,
        lines: Vec::new(),
    };
    k.svc.on_order_refunded(&mut refund, &e).await.unwrap();
    let holder: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *refund)
        .await
        .unwrap();
    let pieces = [(0, 1)];
    let (asked, ()) = tokio::join!(ask(&k, &owner, &id, &pieces), async {
        wait_blocked_by(&pool, holder).await;
        refund.commit().await.unwrap();
    });
    assert_eq!(
        refused(asked),
        (Status::Conflict, "the payment for this order was given back".into())
    );
    assert_eq!(count(&pool, &id).await, 0);
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refund_or_a_chargeback_of_the_order_stops_an_open_return() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    for (reason, cause) in [
        (storeevents::RefundReason::Refund, "refund"),
        (storeevents::RefundReason::Chargeback, "chargeback"),
    ] {
        for (state, stops) in [
            ("requested", true),
            ("accepted", true),
            ("received", true),
            ("refund_asked", true),
            ("refunded", false),
            ("rejected", false),
        ] {
            let owner = user();
            let id = delivered(&k, &owner).await;
            let made = ask(&k, &owner, &id, &[(0, 1)]).await.unwrap();
            put(&pool, &made.id, state).await;
            // The event is delivered twice.
            for _ in 0..2 {
                let mut tx = pool.begin().await.unwrap();
                let e = storeevents::OrderRefunded {
                    order_id: id.clone(),
                    reason,
                    lines: Vec::new(),
                };
                k.svc.on_order_refunded(&mut tx, &e).await.unwrap();
                tx.commit().await.unwrap();
            }
            let causes: Vec<String> = sqlx::query_scalar(
                "SELECT cause FROM shipping.return_changes WHERE return_id = $1 AND state = 'stopped' AND made_by = 'store'",
            )
            .bind(&made.id)
            .fetch_all(&pool)
            .await
            .unwrap();
            let shown = read(&k, &owner, &id).await;
            assert!(!shown.can_ask);
            assert_eq!(shown.returns[0].state == ReturnState::Stopped, stops, "{state} {cause}");
            assert_eq!(causes, vec![cause; usize::from(stops)], "{state}");
            cleanup(&pool, &id).await;
        }
    }
}

/// Store knows about a refund before its event arrives here.
#[tokio::test(flavor = "multi_thread")]
async fn the_state_of_the_order_in_store_decides() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = delivered(&k, &owner).await;
    let order = bought(&id, &owner);
    let with = |state| Order { state, ..order.clone() };
    for (case, held) in [
        ("refunded", with(OrderState::Refunded)),
        ("charged back", with(OrderState::Chargeback)),
        ("pending", with(OrderState::Pending)),
        ("cancelled", with(OrderState::Cancelled)),
        (
            "being refunded",
            Order {
                refund_requested_at: Some("2026-12-20T10:00:00Z".into()),
                ..order.clone()
            },
        ),
        (
            "refunded in parts to the last",
            Order {
                refunded_in_parts: Some(250),
                ..order.clone()
            },
        ),
    ] {
        store_has(&k, &id, Ok(held));
        assert_eq!(
            refused(ask(&k, &owner, &id, &[(0, 1)]).await).0,
            Status::Conflict,
            "{case}"
        );
    }

    // An older store answers `NotFound` to a method it does not know.
    for status in [Status::Unavailable, Status::NotFound, Status::Internal] {
        store_has(&k, &id, Err(Error::new(status, "scripted")));
        assert_eq!(
            refused(ask(&k, &owner, &id, &[(0, 1)]).await).0,
            Status::Unavailable,
            "{status:?}"
        );
    }
    assert_eq!(count(&pool, &id).await, 0);

    let partly = Order {
        state: OrderState::Paid,
        refunded_in_parts: Some(249),
        ..order
    };
    store_has(&k, &id, Ok(partly));
    ask(&k, &owner, &id, &[(0, 1)]).await.unwrap();
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_malformed_request_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = delivered(&k, &owner).await;
    let many: Vec<(u32, i64)> = (0..=MAX_RETURN_LINES as u32).map(|i| (i, 1)).collect();
    for pieces in [&[][..], &[(0, 0)], &[(0, -1)], &[(0, 1), (0, 1)], &[(7, 1)], &many] {
        let (status, text) = refused(ask(&k, &owner, &id, pieces).await);
        assert_eq!(status, Status::Invalid, "{pieces:?}: {text}");
    }
    let noted = |note: String| ReturnRequest {
        note: Some(note),
        ..request(&[(0, 1)])
    };
    for note in [
        "a".repeat(MAX_RETURN_NOTE_BYTES + 1),
        "a\u{200b}b".into(),
        "a\u{202e}b".into(),
        "a\0b".into(),
        "a\rb".into(),
    ] {
        let answer = k
            .delivery
            .ask_return(owner.clone(), id.clone(), noted(note.clone()))
            .await;
        assert_eq!(refused(answer).0, Status::Invalid, "{note:?}");
    }
    let made = k
        .delivery
        .ask_return(owner.clone(), id.clone(), noted(" \n ".into()))
        .await
        .unwrap();
    assert_eq!(made.changes[0].text, None, "a blank note is none");
    let nobody = k
        .delivery
        .ask_return(Identity::none(), id.clone(), request(&[(0, 1)]))
        .await;
    assert_eq!(refused(nobody).0, Status::Invalid);
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_user_leaves_the_return_without_its_texts() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let (gone, stays) = (user(), user());
    let mut kept = Vec::new();
    for who in [&gone, &stays] {
        let id = delivered(&k, who).await;
        let mut asked = request(&[(0, 2)]);
        asked.note = Some("call me at home".into());
        kept.push(k.delivery.ask_return(who.clone(), id, asked).await.unwrap());
    }
    let second = delivered(&k, &gone).await;

    // The request is under way when the deletion commits: nothing of it is stored.
    let mut purge = pool.begin().await.unwrap();
    projection::plant_purged_user(&mut purge, &uid(&gone)).await.unwrap();
    let pieces = [(0, 1)];
    let (asked, ()) = tokio::join!(ask(&k, &gone, &second, &pieces), async {
        wait_parked(&pool, &gone, 1, || false).await;
        purge.commit().await.unwrap();
    });
    assert_eq!(refused(asked), (Status::NotFound, "no such order".into()));
    assert_eq!(count(&pool, &second).await, 0);
    let hidden = k.delivery.my_returns(gone.clone(), kept[0].order_id.clone()).await;
    assert_eq!(refused(hidden).0, Status::NotFound);
    assert_eq!(refused(withdraw(&k, &gone, &kept[0].id).await).0, Status::NotFound);
    let state: String = sqlx::query_scalar("SELECT state FROM shipping.returns WHERE id = $1")
        .bind(&kept[0].id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(state, "requested", "a refused withdrawal changes nothing");

    fire(&k.svc, &pool, projection::PURGE_SCHEDULE_NAME).await;
    for (r, texts) in kept.iter().zip([0i64, 1]) {
        let left: (i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM shipping.return_texts WHERE return_id = $1), \
                    (SELECT count(*) FROM shipping.return_lines WHERE return_id = $1), \
                    (SELECT count(*) FROM shipping.return_changes WHERE return_id = $1 AND seq = 1)",
        )
        .bind(&r.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(left, (texts, 1, 1));
        cleanup(&pool, &r.order_id).await;
    }
    cleanup(&pool, &second).await;
    drop_database(&shared, database, pool).await;
}

#[test]
fn the_number_of_days_is_a_whole_number_within_a_year() {
    assert_eq!(parse_return_days("").unwrap(), DEFAULT_RETURN_DAYS);
    assert_eq!(parse_return_days(" 14 ").unwrap(), 14);
    assert_eq!(parse_return_days("365").unwrap(), 365);
    for bad in ["0", "-1", "366", "2.5", "month"] {
        let e = parse_return_days(bad).unwrap_err().to_string();
        assert!(e.contains("SHIPPING_RETURN_DAYS"), "{bad}: {e}");
    }
    assert_eq!(MAX_RETURN_LINES, storeapi::MAX_CART_LINES);
}
