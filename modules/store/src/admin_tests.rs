use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::SystemTime;

use sqlx::PgPool;
use testdb::test_pool;

use super::*;
use crate::delivery::tests::forget;
use crate::order_delivery::tests::{request, shop, PRICE, UNIT};
use crate::order_tests::{cleanup, fed_product, line, paid_order, user, wired};
use crate::secret_tests::{kek, KEK_A};
use crate::tests::{unique, DB_LOCK};

pub(crate) fn call(action: &str, item: Option<&str>, input: &[(&str, &str)]) -> InvokeCall {
    InvokeCall {
        module: MODULE.into(),
        action: action.into(),
        entity: None,
        input: input.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        expected_revision: None,
        reason: None,
        operator: "tester".into(),
        item: item.map(String::from),
        items: Vec::new(),
        request_id: None,
    }
}

pub(crate) fn prepare_call(action: &str, item: &str) -> PrepareCall {
    PrepareCall {
        module: MODULE.into(),
        action: action.into(),
        entity: None,
        item: Some(item.into()),
        items: Vec::new(),
        operator: "tester".into(),
    }
}

pub(crate) fn query(contribution: &str, search: Option<&str>, queue_state: Option<&str>) -> PanelQuery {
    PanelQuery {
        module: MODULE.into(),
        contribution: contribution.into(),
        entity: None,
        search: search.map(String::from),
        cursor: None,
        before: None,
        queue_state: queue_state.map(String::from),
        range: None,
        params: BTreeMap::new(),
        refs: Vec::new(),
    }
}

pub(crate) fn admin(svc: &Arc<Service>, pool: &PgPool, kek: Option<Kek>) -> StoreAdmin {
    StoreAdmin::new(
        svc.clone(),
        Arc::new(FakeProvider::unkeyed(pool.clone(), "")),
        Arc::new(StripeProvider::new()),
        kek,
    )
}

pub(crate) fn table(body: PanelBody) -> DataTable {
    match body.primitive {
        Primitive::DataTable(t) => t,
        other => panic!("expected a data table, got {other:?}"),
    }
}

async fn refund_jobs(pool: &PgPool, provider: &str, payment_ref: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM store.payment_jobs WHERE kind = 'refund' AND provider = $1 AND ref = $2")
        .bind(provider)
        .bind(payment_ref)
        .fetch_one(pool)
        .await
        .unwrap()
}

pub(crate) async fn payment_ref_of(pool: &PgPool, order_id: &str) -> String {
    sqlx::query_scalar("SELECT payment_ref FROM store.orders WHERE id = $1")
        .bind(order_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

pub(crate) async fn pending_order(svc: &Service, pool: &PgPool) -> String {
    let (p, _) = fed_product(svc, pool, &unique("f"), 5).await;
    svc.start_checkout(user(), vec![line(&p, 1)], unique("k-"))
        .await
        .unwrap()
        .id
}

pub(crate) async fn mismatch(pool: &PgPool, order_id: &str) -> String {
    let payment_ref = unique("fp_m");
    sqlx::query(
        "INSERT INTO store.payment_mismatches (provider, payment_ref, order_id, amount, currency) \
         VALUES ('fake', $1, $2, 101, 'PLN')",
    )
    .bind(&payment_ref)
    .bind(order_id)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO store.order_attention (order_id, reason) VALUES ($1, 'payment_mismatch') ON CONFLICT DO NOTHING",
    )
    .bind(order_id)
    .execute(pool)
    .await
    .unwrap();
    payment_ref
}

#[test]
fn every_invoked_action_needs_more_than_viewer() {
    let m = manifest();
    for a in m.actions.iter().filter(|a| a.then.invokes()) {
        assert!(a.min_role > Role::Viewer, "{} is open to viewers", a.id);
    }
    let role = |id: &str| m.actions.iter().find(|a| a.id == id).unwrap().min_role;
    assert_eq!(role(SET_SECRET), Role::Admin);
    for id in [REFUND, REFUND_PAYMENT, REFUND_BY_REF] {
        assert_eq!(role(id), Role::Operator, "{id}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn refund_of_a_paid_order_queues_its_payment() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let a = admin(&w.svc, &pool, None);
    let (p, _) = fed_product(&w.svc, &pool, &unique("f"), 5).await;
    let o = paid_order(&w.svc, vec![line(&p, 1)]).await;
    let payment_ref = payment_ref_of(&pool, &o.id).await;
    let Then::Confirm(c) = a.prepare(prepare_call(REFUND, &o.id)).await.unwrap() else {
        panic!("refund prepares a confirm");
    };
    assert_eq!(c.title, format!("Refund payment {payment_ref}?"));
    let out = a.invoke(call(REFUND, Some(&o.id), &[])).await.unwrap();
    assert_eq!(out, done(format!("Refund of {payment_ref} requested")));
    assert_eq!(refund_jobs(&pool, "fake", &payment_ref).await, 1);
    cleanup(&pool, &o.id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_refund_buttons_refuse_an_order_refunded_in_part() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let a = admin(&w.svc, &pool, None);
    let (p, _) = fed_product(&w.svc, &pool, &unique("f"), 5).await;
    let o = paid_order(&w.svc, vec![line(&p, 2)]).await;
    let payment_ref = payment_ref_of(&pool, &o.id).await;
    let part = crate::partial_refunds::PartialRefundRequest {
        order_id: o.id.clone(),
        key: unique("rk-"),
        lines: Vec::new(),
        lines_amount: 1,
        delivery_amount: 0,
        extras_amount: None,
    };
    w.svc.request_partial_refund(&part).await.unwrap();
    let err = a.invoke(call(REFUND, Some(&o.id), &[])).await.unwrap_err();
    assert_eq!(err.status, Status::Conflict);
    let by_ref = [(FIELD_PROVIDER, "fake"), (FIELD_PAYMENT_REF, payment_ref.as_str())];
    let err = a.invoke(call(REFUND_BY_REF, None, &by_ref)).await.unwrap_err();
    assert_eq!(err.status, Status::Conflict);
    assert_eq!(refund_jobs(&pool, "fake", &payment_ref).await, 0);
    sqlx::query("DELETE FROM store.partial_refunds WHERE order_id = $1")
        .bind(&o.id)
        .execute(&pool)
        .await
        .unwrap();
    cleanup(&pool, &o.id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn refund_of_a_pending_order_takes_its_one_mismatch() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let a = admin(&w.svc, &pool, None);
    let id = pending_order(&w.svc, &pool).await;
    let first = mismatch(&pool, &id).await;

    let Then::Confirm(c) = a.prepare(prepare_call(REFUND, &id)).await.unwrap() else {
        panic!("refund prepares a confirm");
    };
    assert_eq!(c.title, format!("Refund payment {first}?"));
    assert!(c.body.contains("payment_mismatch"), "{}", c.body);
    a.invoke(call(REFUND, Some(&id), &[])).await.unwrap();
    assert_eq!(refund_jobs(&pool, "fake", &first).await, 1);

    let queue = match a
        .panel(query(ORDERS, Some(&id), Some("attention")))
        .await
        .unwrap()
        .primitive
    {
        Primitive::WorkQueue(q) => q,
        other => panic!("expected a work queue, got {other:?}"),
    };
    let item = queue
        .items
        .iter()
        .find(|i| i.id == id)
        .expect("the order is in the attention tab");
    assert_eq!(item.actions, vec![REFUND.to_string()]);

    let rows = table(a.panel(query(MISMATCHES, None, None)).await.unwrap()).rows;
    let row = rows
        .iter()
        .find(|r| r.item.as_deref() == Some(format!("fake:{first}").as_str()))
        .expect("the mismatch is listed");
    assert_eq!(row.actions, vec![REFUND_PAYMENT.to_string()]);

    mismatch(&pool, &id).await;
    let err = a.invoke(call(REFUND, Some(&id), &[])).await.unwrap_err();
    assert_eq!(err.status, Status::Conflict);

    let none = pending_order(&w.svc, &pool).await;
    let err = a.invoke(call(REFUND, Some(&none), &[])).await.unwrap_err();
    assert_eq!(err.status, Status::Conflict);
    cleanup(&pool, &id).await;
    cleanup(&pool, &none).await;
}

/// A verified refund of one of an order's two mismatched payments keeps the order's
/// `payment_mismatch` attention; refunding the second clears it.
#[tokio::test(flavor = "multi_thread")]
async fn refunding_one_of_two_mismatches_keeps_the_attention() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let id = pending_order(&w.svc, &pool).await;
    let first = mismatch(&pool, &id).await;
    let second = mismatch(&pool, &id).await;
    let left = |payment_ref: String| {
        let pool = pool.clone();
        async move {
            let n: i64 = sqlx::query_scalar("SELECT count(*) FROM store.payment_mismatches WHERE payment_ref = $1")
                .bind(&payment_ref)
                .fetch_one(&pool)
                .await
                .unwrap();
            n
        }
    };
    let flagged = |order_id: String| {
        let pool = pool.clone();
        async move {
            let n: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM store.order_attention WHERE order_id = $1 AND reason = 'payment_mismatch'",
            )
            .bind(&order_id)
            .fetch_one(&pool)
            .await
            .unwrap();
            n
        }
    };
    let refund = |payment_ref: &str| crate::VerifiedReversal {
        order_id: id.clone(),
        provider: "fake".into(),
        payment_ref: payment_ref.into(),
        reversal_ref: format!("fr_{payment_ref}"),
        reason: storeevents::RefundReason::Refund,
    };

    assert_eq!(
        w.svc.apply_reversal(&refund(&first)).await.unwrap(),
        crate::ReversalOutcome::NotThisPayment
    );
    assert_eq!(left(first.clone()).await, 0, "the refunded mismatch is gone");
    assert_eq!(left(second.clone()).await, 1, "the other mismatch stays");
    assert_eq!(
        flagged(id.clone()).await,
        1,
        "the order keeps its payment_mismatch attention"
    );

    w.svc.apply_reversal(&refund(&second)).await.unwrap();
    assert_eq!(left(second.clone()).await, 0);
    assert_eq!(
        flagged(id.clone()).await,
        0,
        "the last refunded mismatch clears the attention"
    );
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn refund_by_ref_checks_the_ref_and_lists_the_refund() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let a = admin(&w.svc, &pool, None);
    let unknown = a
        .invoke(call(
            REFUND_BY_REF,
            None,
            &[(FIELD_PROVIDER, "fake"), (FIELD_PAYMENT_REF, "fp_nothing")],
        ))
        .await
        .unwrap();
    let InvokeOutcome::FieldErrors(errors) = unknown else {
        panic!("an unknown ref is a field error, got {unknown:?}");
    };
    assert!(errors.contains_key(FIELD_PAYMENT_REF));

    let (p, _) = fed_product(&w.svc, &pool, &unique("f"), 5).await;
    let o = paid_order(&w.svc, vec![line(&p, 1)]).await;
    let payment_ref = payment_ref_of(&pool, &o.id).await;
    let out = a
        .invoke(call(
            REFUND_BY_REF,
            None,
            &[(FIELD_PROVIDER, "fake"), (FIELD_PAYMENT_REF, &payment_ref)],
        ))
        .await
        .unwrap();
    assert_eq!(out, done(format!("Refund of {payment_ref} requested")));
    assert_eq!(refund_jobs(&pool, "fake", &payment_ref).await, 1);
    let rows = table(a.panel(query(REFUNDS, None, None)).await.unwrap()).rows;
    let row = rows
        .iter()
        .find(|r| r.cells[0].value == format!("fake:{payment_ref}"))
        .expect("the refund is listed");
    assert_eq!(row.cells[1].value, o.id);
    cleanup(&pool, &o.id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_secret_is_sealed_arms_the_fake_and_is_never_shown() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    crate::secret_tests::forget(&pool).await;

    let first = unique("whsec-first-");
    let unsealed = admin(&w.svc, &pool, None);
    let err = unsealed
        .invoke(call(SET_SECRET, None, &[(FIELD_SECRET, &first)]))
        .await
        .unwrap_err();
    assert_eq!(err.status, Status::Unavailable);
    assert!(err.msg.contains("STORE_SECRETS_KEK"), "{}", err.msg);
    assert!(w.svc.provider(FAKE).is_none());

    let fake = Arc::new(FakeProvider::unkeyed(pool.clone(), ""));
    let a = StoreAdmin::new(
        w.svc.clone(),
        fake.clone(),
        Arc::new(StripeProvider::new()),
        Some(kek(KEK_A)),
    );
    let second = unique("whsec-second-");
    for (value, message) in [(&first, "Secret set"), (&second, "Secret replaced")] {
        let out = a
            .invoke(call(SET_SECRET, None, &[(FIELD_SECRET, value)]))
            .await
            .unwrap();
        assert_eq!(out, done(message));
        let InvokeOutcome::Ok { reveal, .. } = &out else {
            unreachable!()
        };
        assert!(reveal.is_none());
        assert!(!serde_json::to_string(&out).unwrap().contains(value.as_str()));
        assert!(fake.is_keyed());
        let registered = w.svc.provider(FAKE).expect("the fake is registered");
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let body =
            br#"{"event_id":"evt_x","type":"paid","order_id":"o","payment_ref":"fp_x","amount":1,"currency":"PLN"}"#;
        let signed = FakeProvider::new(pool.clone(), value.as_bytes(), "")
            .sign(body, now)
            .unwrap();
        assert!(registered.verify_webhook(&signed.headers, &signed.body).is_ok());
        for panel in [FAKE_PROVIDER, FAKE_SECRET] {
            let shown = serde_json::to_string(&a.panel(query(panel, None, None)).await.unwrap()).unwrap();
            assert!(!shown.contains(value.as_str()), "{panel} shows the secret");
        }
    }
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let body = br#"{"event_id":"evt_y","type":"paid","order_id":"o","payment_ref":"fp_y","amount":1,"currency":"PLN"}"#;
    let stale = FakeProvider::new(pool.clone(), first.as_bytes(), "")
        .sign(body, now)
        .unwrap();
    assert!(w
        .svc
        .provider(FAKE)
        .unwrap()
        .verify_webhook(&stale.headers, &stale.body)
        .is_err());
    crate::secret_tests::forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn products_search_by_ref_and_tiles() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let a = admin(&w.svc, &pool, None);
    let (_, external_ref) = fed_product(&w.svc, &pool, &unique("f"), 5).await;
    let rows = table(a.panel(query(PRODUCTS, Some(&external_ref), None)).await.unwrap()).rows;
    assert_eq!(rows.len(), 1);
    assert!(rows[0].cells.iter().any(|c| c.value == external_ref));
    match a.panel(query(TILES, None, None)).await.unwrap().primitive {
        Primitive::KpiTiles(tiles) => assert_eq!(tiles.len(), 4),
        other => panic!("expected tiles, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn stripe_registers_once_both_sealed_keys_are_set() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    sqlx::query("DELETE FROM store.secrets WHERE name IN ($1, $2)")
        .bind(STRIPE_SECRET_KEY)
        .bind(STRIPE_WEBHOOK_SECRET)
        .execute(&pool)
        .await
        .unwrap();
    let stripe = Arc::new(StripeProvider::new());
    let a = StoreAdmin::new(
        w.svc.clone(),
        Arc::new(FakeProvider::unkeyed(pool.clone(), "")),
        stripe.clone(),
        Some(kek(KEK_A)),
    );
    let out = a.invoke(call(SET_STRIPE_SECRETS, None, &[])).await.unwrap();
    assert!(matches!(out, InvokeOutcome::FieldErrors(_)), "{out:?}");

    let key = unique("sk_test_");
    let out = a
        .invoke(call(SET_STRIPE_SECRETS, None, &[(FIELD_STRIPE_KEY, &key)]))
        .await
        .unwrap();
    assert_eq!(out, done("Stripe key saved; the provider registers once both are set"));
    assert!(w.svc.provider(STRIPE).is_none());
    assert_eq!(
        a.stripe_provider().await.unwrap().tag.as_deref(),
        Some("not registered")
    );

    let hook = unique("whsec_");
    let out = a
        .invoke(call(SET_STRIPE_SECRETS, None, &[(FIELD_STRIPE_WEBHOOK, &hook)]))
        .await
        .unwrap();
    assert_eq!(out, done("Stripe keys saved; the provider is registered"));
    assert!(w.svc.provider(STRIPE).is_some());
    assert!(stripe.is_keyed());
    assert_eq!(a.stripe_provider().await.unwrap().tag.as_deref(), Some("registered"));
    let opened = secrets::load_secret(&pool, &kek(KEK_A), STRIPE_SECRET_KEY)
        .await
        .unwrap();
    assert_eq!(opened.as_deref(), Some(key.as_str()));
    let raw: Vec<u8> = sqlx::query_scalar("SELECT sealed FROM store.secrets WHERE name = $1")
        .bind(STRIPE_SECRET_KEY)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!String::from_utf8_lossy(&raw).contains(&key), "stored sealed");

    let unsealed = admin(&w.svc, &pool, None);
    let err = unsealed
        .invoke(call(SET_STRIPE_SECRETS, None, &[(FIELD_STRIPE_KEY, &key)]))
        .await
        .unwrap_err();
    assert_eq!(err.status, Status::Unavailable);
}

async fn pending_by_number(a: &StoreAdmin, number: &str) -> WorkQueue {
    let found = a.panel(query(ORDERS, Some(number), Some("pending"))).await.unwrap();
    let Primitive::WorkQueue(queue) = found.primitive else {
        panic!("expected a work queue");
    };
    queue
}

fn cells_by_column(queue: &WorkQueue) -> BTreeMap<&str, &Cell> {
    let cells = &queue.items[0].cells;
    assert_eq!(queue.columns.len(), cells.len());
    queue.columns.iter().map(|c| c.key.as_str()).zip(cells).collect()
}

fn more(cell: &Cell) -> Vec<&str> {
    cell.more.iter().map(|c| c.value.as_str()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_orders_queue_shows_number_delivery_and_total_and_finds_an_order_by_number() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let a = admin(s.svc(), &pool, None);
    let r = request(&s.product, 1, Some(&s.courier), None);
    let o = s.svc().checkout(user(), r).await.unwrap();
    let number = o.number.clone().unwrap();
    let lapsed = request(&s.product, 1, Some(&s.courier), None);
    let lapsed = s.svc().checkout(user(), lapsed).await.unwrap();
    sqlx::query("UPDATE store.orders SET expires_at = now() - interval '1 second' WHERE id = $1")
        .bind(&lapsed.id)
        .execute(&pool)
        .await
        .unwrap();

    let queue = pending_by_number(&a, &number.to_lowercase()).await;
    assert_eq!(queue.items.len(), 1);
    assert_eq!(queue.items[0].id, o.id);
    let shown = cells_by_column(&queue);
    assert_eq!(shown["number"].value, number);
    assert_eq!(
        shown["delivery"].value,
        format!("Courier, {}", money(PRICE, &o.currency))
    );
    assert_eq!(shown["total"].value, money(o.total, &o.currency));
    assert_eq!(more(shown["total"]), [format!("lines {}", money(UNIT, &o.currency))]);
    let until: String = sqlx::query_scalar(
        "SELECT to_char(expires_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') FROM store.orders WHERE id = $1",
    )
    .bind(&o.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(more(shown["created"]), [format!("payable until {until}")]);

    let queue = pending_by_number(&a, lapsed.number.as_deref().unwrap()).await;
    assert_eq!(queue.items[0].id, lapsed.id);
    assert!(more(cells_by_column(&queue)["created"]).is_empty());
    forget(&pool).await;
}
