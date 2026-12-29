//! The modules of store-svc against a live edge of `payments`: the order of a subscription is charged and paid over it, and
//! an older peer or none at all leaves the charge open and does not make the process unready.

use std::sync::{Arc, Mutex};

use lifecycle::{Context, ProcessWiring};
use opsapi::Error;
use paymentsapi::{CancelAnswer, Charge, ChargeAnswer, ChargeState, Charges, NewCharge, RefundAnswer};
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

fn peer(bank: Option<Arc<Bank>>) -> edge::RunningServer {
    let mut server = edge::Server::new();
    if let Some(bank) = bank {
        paymentsrpc::charges_rpc::register_server(&mut server, bank);
    }
    let ca = edge::shared_dev_ca().unwrap();
    server.listen("127.0.0.1:0".parse().unwrap(), &ca).unwrap()
}

async fn orders(pool: &sqlx::PgPool, payments: String) -> Arc<dyn RecurringOrders> {
    let modules = store_svc::modules(&ProcessWiring::new().with_peer("payments", payments));
    let transport = asyncevents::testing::transport(pool.clone());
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
    ctx.registry().require(storeapi::recurring_orders_rpc::REGISTRY_KEY)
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
    let database: String = sqlx::query_scalar("SELECT 'store_svc_test_' || replace(gen_random_uuid()::text, '-', '')")
        .fetch_one(&shared)
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {database}")))
        .execute(&shared)
        .await
        .unwrap();
    let options = testdb::dsn().parse::<sqlx::postgres::PgConnectOptions>().unwrap();
    let pool = sqlx::PgPool::connect_with(options.database(&database)).await.unwrap();
    let plane = asyncevents::Plane::new(pool.clone(), testdb::dsn().to_string()).unwrap();
    plane.migrate().await.unwrap();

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

    pool.close().await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP DATABASE {database}")))
        .execute(&shared)
        .await
        .unwrap();
}
