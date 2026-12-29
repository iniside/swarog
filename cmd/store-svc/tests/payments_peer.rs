//! The modules of store-svc against a live edge of `payments`: the order of a subscription is charged and paid over it, and
//! an older peer or none at all leaves the charge open and does not make the process unready. A payout told by the event is
//! copied over it, and an older peer leaves that waiting.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use lifecycle::{Context, Module, ProcessWiring};
use opsapi::Error;
use paymentsapi::{
    CancelAnswer, Charge, ChargeAnswer, ChargeState, Charges, Handed, NewCharge, Payout, PayoutCharge, PayoutLine,
    PayoutLineKind, PayoutLinePage, PayoutLinesAnswer, PayoutLook, PayoutState, Payouts, RefundAnswer,
};
use storeapi::{RecurringCharge, RecurringOrders};

/// Takes every charge, which is paid when it is read.
#[derive(Default)]
struct Bank(Mutex<Vec<NewCharge>>);

fn charge(new: &NewCharge, state: ChargeState) -> Charge {
    Charge {
        id: "charge".into(),
        state,
        decline_reason: None,
        method_id: new.method_id.clone(),
        amount: new.amount,
        currency: new.currency.clone(),
        provider: "bank".into(),
        payment_ref: None,
        paid_late: false,
        returned: None,
        refunds: None,
        disputes: None,
    }
}

#[async_trait::async_trait]
impl Charges for Bank {
    async fn charge(&self, new: NewCharge) -> Result<ChargeAnswer, Error> {
        self.0.lock().unwrap().push(new.clone());
        Ok(ChargeAnswer::Charge(charge(&new, ChargeState::Waiting)))
    }

    async fn charge_by_key(&self, _: String, key: String) -> Result<Option<Charge>, Error> {
        let asked = self.0.lock().unwrap();
        let found = asked.iter().find(|new| new.key == key);
        Ok(found.map(|new| charge(new, ChargeState::Succeeded)))
    }

    async fn cancel_charge(&self, _: String, _: String) -> Result<CancelAnswer, Error> {
        Ok(CancelAnswer::NoSuchCharge)
    }

    async fn refund_charge(&self, _: String, _: String, _: String, _: i64) -> Result<RefundAnswer, Error> {
        unreachable!("store gives no charge back yet")
    }
}

/// One closed payout with a line for the charge of the order.
struct Till(String);

#[async_trait::async_trait]
impl Payouts for Till {
    async fn payout(&self, id: String) -> Result<Option<Payout>, Error> {
        Ok(Some(Payout {
            id,
            provider: "bank".into(),
            reference: "po".into(),
            currency: "PLN".into(),
            net: 1_200,
            arrives_on: "2027-01-31".into(),
            state: PayoutState::Closed,
            reason: None,
            detail: None,
            closed_at: Some("2027-01-30T10:00:00.000Z".into()),
            failed_at: None,
        }))
    }

    async fn payout_lines(&self, _: String, _: Option<i64>, _: u32) -> Result<PayoutLinesAnswer, Error> {
        let line = PayoutLine {
            reference: "line".into(),
            kind: PayoutLineKind::Payment,
            provider_kind: "charge".into(),
            amount: 1_230,
            fee: 30,
            net: 1_200,
            own_amount: Some(1_230),
            own_currency: Some("PLN".into()),
            payment_ref: Some("pay".into()),
            refund_ref: None,
            charge: Some(PayoutCharge {
                id: "charge".into(),
                caller: "store".into(),
                key: self.0.clone(),
            }),
            made_at: "2027-01-29T10:00:00.000Z".into(),
        };
        Ok(PayoutLinesAnswer::Lines(PayoutLinePage {
            lines: vec![line],
            next: None,
        }))
    }

    async fn payout_looks(&self) -> Result<Vec<PayoutLook>, Error> {
        unreachable!("nobody opens the page here")
    }

    async fn pretend(&self, _: Vec<Handed>, _: bool) -> Result<Vec<String>, Error> {
        unreachable!("nobody presses the button here")
    }
}

fn listening(server: edge::Server) -> edge::RunningServer {
    let ca = edge::shared_dev_ca().unwrap();
    server.listen("127.0.0.1:0".parse().unwrap(), &ca).unwrap()
}

fn peer(bank: Option<Arc<Bank>>) -> edge::RunningServer {
    let mut server = edge::Server::new();
    if let Some(bank) = bank {
        paymentsrpc::charges_rpc::register_server(&mut server, bank);
    }
    listening(server)
}

/// The modules of the process, wired and not started.
async fn wired(
    pool: &sqlx::PgPool,
    payments: String,
    transport: &asyncevents::testing::TestTransport,
) -> (Vec<Box<dyn Module>>, Context) {
    let modules = store_svc::modules(&ProcessWiring::new().with_peer("payments", payments));
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    for module in &modules {
        module.register(&ctx).unwrap();
    }
    let store = modules.iter().find(|module| module.name() == "store").unwrap();
    store.migrate(&ctx).await.unwrap();
    for module in &modules {
        module.init(&ctx).unwrap();
    }
    let checks = ctx.contributions::<httpmw::ReadyCheck>(httpmw::READINESS_SLOT);
    assert!(checks.iter().all(|check| check.name() != "stub:payments"));
    (modules, ctx)
}

async fn orders(pool: &sqlx::PgPool, payments: String) -> Arc<dyn RecurringOrders> {
    let transport = asyncevents::testing::transport(pool.clone());
    let (_, ctx) = wired(pool, payments, &transport).await;
    ctx.registry().require(storeapi::recurring_orders_rpc::REGISTRY_KEY)
}

/// A database of its own with the event plane: its name, its DSN and a pool.
async fn own_database(shared: &sqlx::PgPool) -> (String, String, sqlx::PgPool) {
    let database: String = sqlx::query_scalar("SELECT 'store_svc_test_' || replace(gen_random_uuid()::text, '-', '')")
        .fetch_one(shared)
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {database}")))
        .execute(shared)
        .await
        .unwrap();
    let own = testdb::dsn();
    let (base, query) = own.split_once('?').unwrap_or((&own, ""));
    let (server, _) = base.rsplit_once('/').unwrap();
    let dsn = format!("{server}/{database}?{query}");
    let pool = sqlx::PgPool::connect(&dsn).await.unwrap();
    let plane = asyncevents::Plane::new(pool.clone(), dsn.clone()).unwrap();
    plane.migrate().await.unwrap();
    (database, dsn, pool)
}

async fn drop_database(shared: &sqlx::PgPool, database: &str, pool: sqlx::PgPool) {
    pool.close().await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP DATABASE {database}")))
        .execute(shared)
        .await
        .unwrap();
}

/// An open order of a subscription, and the same after its question is due again.
async fn order(pool: &sqlx::PgPool) -> String {
    sqlx::query_scalar(
        "WITH o AS (INSERT INTO store.orders (id, user_id, idempotency_key, source, state, currency, total, expires_at) \
                    VALUES (gen_random_uuid()::text, 'anna', gen_random_uuid()::text, 'feed', 'pending', 'PLN', 1230, \
                            now() + interval '35 minutes') RETURNING id) \
         INSERT INTO store.recurring_orders (order_id, percent, list_price) SELECT id, 0, 1230 FROM o RETURNING order_id",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn due(pool: &sqlx::PgPool, order_id: &str) {
    sqlx::query("UPDATE store.recurring_charges SET next_attempt_at = now() WHERE order_id = $1")
        .bind(order_id)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn store_svc_charges_an_order_over_its_payments_peer() {
    let Some(shared) = testdb::test_pool().await else {
        return;
    };
    let (database, _, pool) = own_database(&shared).await;

    let nobody = std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let store = orders(&pool, nobody.to_string()).await;
    let id = order(&pool).await;
    let ask = |store: Arc<dyn RecurringOrders>| {
        let id = id.clone();
        async move { store.charge_recurring_order(id, "card".into()).await.unwrap() }
    };
    assert_eq!(ask(store).await, RecurringCharge::Charging);

    let older = peer(None);
    let store = orders(&pool, older.local_addr().to_string()).await;
    due(&pool, &id).await;
    assert_eq!(
        ask(store).await,
        RecurringCharge::Charging,
        "a call it does not know is no refusal"
    );

    let bank = Arc::new(Bank::default());
    let payments = peer(Some(bank.clone()));
    let store = orders(&pool, payments.local_addr().to_string()).await;
    due(&pool, &id).await;
    assert_eq!(ask(store.clone()).await, RecurringCharge::Charging);
    due(&pool, &id).await;
    assert_eq!(ask(store).await, RecurringCharge::Paid);
    let asked = bank.0.lock().unwrap().clone();
    assert_eq!(asked.len(), 1);
    assert_eq!((asked[0].key.as_str(), asked[0].amount), (id.as_str(), 1_230));
    drop_database(&shared, &database, pool).await;
}

/// Runs the worker of the process until `done` answers true.
async fn work_until(pool: &sqlx::PgPool, modules: &[Box<dyn Module>], ctx: &Context, done: &'static str) {
    let store = modules.iter().find(|module| module.name() == "store").unwrap();
    store.start(ctx).await.unwrap();
    let reached = async {
        while !sqlx::query_scalar::<_, bool>(done).fetch_one(pool).await.unwrap() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let in_time = tokio::time::timeout(Duration::from_secs(60), reached).await;
    store.stop(ctx).await.unwrap();
    assert!(in_time.is_ok(), "never came true: {done}");
}

#[tokio::test(flavor = "multi_thread")]
async fn store_svc_copies_a_payout_it_hears_of_over_its_payments_peer() {
    let Some(shared) = testdb::test_pool().await else {
        return;
    };
    let (database, dsn, pool) = own_database(&shared).await;
    let transport = asyncevents::testing::transport_with_dsn(pool.clone(), dsn.clone());
    let older = peer(None);
    let (modules, ctx) = wired(&pool, older.local_addr().to_string(), &transport).await;
    let id = order(&pool).await;
    sqlx::query(
        "UPDATE store.orders SET state = 'paid', paid_provider = 'payments', payment_ref = id, paid_at = now()",
    )
    .execute(&pool)
    .await
    .unwrap();
    let event = paymentsevents::PayoutChanged {
        payout_id: "p".into(),
        provider: "bank".into(),
        state: paymentsevents::PayoutState::Closed,
    };
    let mut tx = pool.begin().await.unwrap();
    ctx.bus()
        .emit_tx(bus::AnyTx::new(&mut *tx), &paymentsevents::PAYOUT_CHANGED, &event)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    // A transaction open elsewhere in the cluster can defer the event.
    let delivered = async {
        while transport.deliver_all().await.unwrap() == 0 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(60), delivered).await.unwrap();
    let waits = "SELECT EXISTS (SELECT 1 FROM store.payouts WHERE last_error IS NOT NULL AND state IS NULL \
                                AND next_attempt_at IS NOT NULL)";
    work_until(&pool, &modules, &ctx, waits).await;

    let mut server = edge::Server::new();
    paymentsrpc::payouts_rpc::register_server(&mut server, Arc::new(Till(id.clone())));
    let payments = listening(server);
    let transport = asyncevents::testing::transport_with_dsn(pool.clone(), dsn);
    let (modules, ctx) = wired(&pool, payments.local_addr().to_string(), &transport).await;
    let copied = "SELECT copied_at IS NOT NULL FROM store.payouts WHERE id = 'p'";
    work_until(&pool, &modules, &ctx, copied).await;
    let line: (String, Option<String>, Option<String>) =
        sqlx::query_as("SELECT line_ref, order_id, difference FROM store.payout_lines")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(line, ("line".to_owned(), Some(id), None));
    drop_database(&shared, &database, pool).await;
}
