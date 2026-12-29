//! The real subscriptions-svc binary against an empty database of its own, started twice: it migrates, gets ready once it
//! reaches the edges of its `store`, `payments`, `shipping` and `accounts`, answers over its own edge, as gateway-svc and
//! admin-svc call it, brings a start that was taken and a later change to its schedule in `payments` and two periods to their paid orders, and takes the
//! deletion of an account from the log, one from before its first start too.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bus::AnyTx;
use controlplane::{ControlPlane, InvokeCall, InvokeOutcome, PanelQuery};
use lifecycle::Context;
use opsapi::{Caller, Identity, Status};
use paymentsapi::{HeldMethodState, ScheduleState};
use subscriptionsapi::{Keeping, NewSubscription, Offers, Subscribing, MAX_ASKED_PRODUCTS, METHOD_UNUSABLE};

#[path = "../../../modules/subscriptions/src/fake_shop.rs"]
mod fake_shop;
use fake_shop::FakeShop;
#[allow(dead_code)]
#[path = "../../../modules/subscriptions/src/fake_payments.rs"]
mod fake_payments;
use fake_payments::FakePayments;
#[allow(dead_code)]
#[path = "../../../modules/subscriptions/src/fake_person.rs"]
mod fake_person;
use fake_person::FakePerson;
#[allow(dead_code)]
#[path = "../../../modules/subscriptions/src/fake_orders.rs"]
mod fake_orders;
use fake_orders::FakeOrders;

const ANN: &str = "00000000-0000-4000-8000-00000000000a";
const BOB: &str = "00000000-0000-4000-8000-00000000000b";
const CAT: &str = "00000000-0000-4000-8000-00000000000c";
const PRODUCT: &str = "00000000-0000-4000-8000-000000000001";
const BOOT_HANG_GUARD: Duration = Duration::from_secs(60);

struct SvcProcess {
    child: Child,
    log: PathBuf,
}

impl SvcProcess {
    fn log_text(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_else(|e| format!("<unreadable log: {e}>"))
    }
}

impl Drop for SvcProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn free_tcp_port() -> u16 {
    let probe = std::net::TcpListener::bind("127.0.0.1:0").expect("probe tcp port");
    probe.local_addr().expect("tcp local addr").port()
}

fn free_udp_port() -> u16 {
    let probe = std::net::UdpSocket::bind("127.0.0.1:0").expect("probe udp port");
    probe.local_addr().expect("udp local addr").port()
}

fn spawn_svc(dir: &Path, http_port: u16, edge_port: u16, shop: SocketAddr, dsn: &str) -> SvcProcess {
    let log = dir.join("subscriptions.log");
    let out = std::fs::File::create(&log).expect("create log");
    let err = out.try_clone().expect("clone log handle");
    let child = Command::new(env!("CARGO_BIN_EXE_subscriptions-svc"))
        .env_remove("ORCHESTRATOR_URL")
        .env("PORT", format!("127.0.0.1:{http_port}"))
        .env("EDGE_ADDR", format!("127.0.0.1:{edge_port}"))
        .env("EDGE_CA_CERT", dir.join("ca.pem"))
        .env("EDGE_CA_KEY", dir.join("ca.key"))
        .env("STORE_EDGE_ADDR", shop.to_string())
        .env("PAYMENTS_EDGE_ADDR", shop.to_string())
        .env("SHIPPING_EDGE_ADDR", shop.to_string())
        .env("ACCOUNTS_EDGE_ADDR", shop.to_string())
        .env("SUBSCRIPTIONS_SHOP_BASE_URL", "https://shop.example/kovan/")
        .env("DATABASE_URL", dsn)
        .env("DATABASE_POOL_MAX_CONNECTIONS", "2")
        .stdin(Stdio::null())
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .spawn()
        .expect("spawn subscriptions-svc binary");
    SvcProcess { child, log }
}

async fn wait_ready(svc: &mut SvcProcess, http_port: u16) {
    let http = reqwest::Client::new();
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    loop {
        if let Some(exit) = svc.child.try_wait().expect("poll child") {
            panic!(
                "subscriptions-svc exited before it was ready ({exit}); log:\n{}",
                svc.log_text()
            );
        }
        let last = match http.get(format!("http://127.0.0.1:{http_port}/readyz")).send().await {
            Ok(resp) if resp.status().is_success() => return,
            Ok(resp) => format!("{} {}", resp.status(), resp.text().await.unwrap_or_default()),
            Err(e) => e.to_string(),
        };
        assert!(
            Instant::now() < deadline,
            "not ready within {BOOT_HANG_GUARD:?} (last: {last}); log:\n{}",
            svc.log_text()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn subscriptions_svc_keeps_an_offer_goes_on_with_a_start_and_marks_a_deleted_account() {
    let Some(shared) = testdb::test_pool().await else {
        return;
    };
    let database: String =
        sqlx::query_scalar("SELECT 'subscriptions_svc_test_' || replace(gen_random_uuid()::text, '-', '')")
            .fetch_one(&shared)
            .await
            .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {database}")))
        .execute(&shared)
        .await
        .unwrap();
    let shared_dsn = testdb::dsn();
    let (server, _) = shared_dsn.rsplit_once('/').expect("a DSN names a database");
    let dsn = format!("{server}/{database}?sslmode=disable");

    let dir = std::env::temp_dir().join(format!("subscriptions-svc-boots-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("mk temp dir");
    let ca = edge::DevCA::generate().expect("dev ca");
    ca.write_pem(
        dir.join("ca.pem").to_str().unwrap(),
        dir.join("ca.key").to_str().unwrap(),
    )
    .expect("write dev ca");

    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect(&dsn)
        .await
        .unwrap();
    let plane = asyncevents::Plane::new(pool.clone(), dsn.clone()).unwrap();
    plane.migrate().await.unwrap();
    delete_account(&pool, ANN).await;
    // The word of mail-svc that it reads the mails.
    sqlx::query(
        "INSERT INTO asyncevents.subscriptions (subscription_id, topic, contract_version, state, cursor_generation, \
         cursor_xid, cursor_tie, spec_hash, start_kind, updated_at) \
         VALUES ('mail', 'mail.send_requested', 1, 'active', 0, '0'::xid8, 0, 'test', 'genesis', now())",
    )
    .execute(&pool)
    .await
    .unwrap();

    // The first start finds a `store` and a `payments` that know no call yet, the second one those of today.
    for (gone, answers) in [(vec![ANN], false), (vec![ANN, BOB], true)] {
        let (http_port, edge_port) = (free_tcp_port(), free_udp_port());
        let payments = Arc::new(FakePayments::new(CAT, "card"));
        let person = Arc::new(FakePerson::new("home"));
        let orders = Arc::new(FakeOrders::new(person.clone()));
        let peers = listen_as_peers(&ca, answers.then(|| (payments.clone(), person, orders.clone())));
        let mut svc = spawn_svc(&dir, http_port, edge_port, peers.local_addr(), &dsn);
        wait_ready(&mut svc, http_port).await;
        let addr = format!("127.0.0.1:{edge_port}").parse().unwrap();
        let caller: Arc<dyn Caller> = Arc::new(edge::Client::dial(addr, &ca).await.expect("dial the edge"));
        let ctx = Context::new();
        for factory in subscriptionsrpc::remote_factories() {
            factory(&ctx, caller.clone());
        }
        let offers = ctx
            .registry()
            .try_require::<dyn Offers>(subscriptionsapi::offers_rpc::REGISTRY_KEY)
            .expect("remote_factories provides the offers");
        let answer = offers.list_offers(vec![PRODUCT.into()]).await;
        let answer = answer.unwrap_or_else(|e| panic!("{e:?}; log:\n{}", svc.log_text()));
        assert_eq!(answer, []);
        let too_many = vec![PRODUCT.to_owned(); MAX_ASKED_PRODUCTS + 1];
        let refused = offers.list_offers(too_many).await.unwrap_err();
        assert_eq!(refused.status, Status::Invalid);
        let subscribing = ctx
            .registry()
            .try_require::<dyn Subscribing>(subscriptionsapi::subscribing_rpc::REGISTRY_KEY)
            .expect("remote_factories provides the starting");
        let start = subscribing.start_subscription(Identity::user(CAT), "key".into(), wish());
        // Its key names the one that was taken before the second start of the process.
        match start.await {
            Ok(known) => assert!(answers && known.method_id.as_deref() == Some("card"), "{known:?}"),
            Err(refused) => {
                let conflict = !answers && refused.status == Status::Conflict;
                assert!(conflict, "only a text nobody read is in the way: {refused:?}");
            }
        }
        offer_the_product(caller, answers).await;
        let told = offers.list_offers(vec![PRODUCT.into()]).await.unwrap();
        assert_eq!(told.len(), usize::from(answers), "{told:?}");
        if answers {
            wait_start(&pool, "active", &svc).await;
            let kept = payments.kept.lock().unwrap().clone();
            assert_eq!(kept.len(), 1, "{kept:?}");
            assert_eq!((kept[0].user_id.as_str(), kept[0].first_period), (CAT, 2));
            wait_paid(&pool, 1, &svc).await;
            // The clock of `payments` strikes; once the process sent the period's mail and its day is there it is charged too.
            sqlx::query(
                "UPDATE subscriptions.subscriptions SET next_delivery = (now() AT TIME ZONE 'Europe/Warsaw')::date + 3",
            )
            .execute(&pool)
            .await
            .unwrap();
            strike(&pool, &kept[0].reference).await;
            wait_paid(&pool, 2, &svc).await;
            let mails: Vec<String> = sqlx::query_scalar(
                "SELECT concat_ws(' ', payload->>'kind', payload->>'to', payload->>'body' LIKE '%Oil%/kovan/#/account/%') \
                 FROM asyncevents.events WHERE topic = 'mail.send_requested' ORDER BY producer_xid, tie_breaker",
            )
            .fetch_all(&pool)
            .await
            .unwrap();
            let to = "ann@example.com t";
            assert_eq!(
                mails,
                [
                    format!("subscription-started {to}"),
                    format!("subscription-coming {to}")
                ]
            );
            assert!(!svc.log_text().contains("ann@example.com"), "{}", svc.log_text());
            let made = orders.made.lock().unwrap().clone();
            let paid = |o: &fake_orders::MadeOrder| o.state == "paid" && o.address.is_some();
            assert!(made.len() == 2 && made.iter().all(paid), "{made:?}");
            let keeping = ctx
                .registry()
                .try_require::<dyn Keeping>(subscriptionsapi::keeping_rpc::REGISTRY_KEY)
                .expect("remote_factories provides the keeping");
            let cat = || Identity::user(CAT);
            payments.method_becomes("card", HeldMethodState::Removed);
            let removed = paymentsevents::MethodChanged {
                method_id: "card".into(),
                user_id: CAT.into(),
                change: paymentsevents::MethodChange::Removed,
                provider: "fake".into(),
            };
            emit(&pool, &paymentsevents::METHOD_CHANGED, &removed).await;
            let deadline = Instant::now() + BOOT_HANG_GUARD;
            let id = loop {
                let kept = keeping.my_subscriptions(cat()).await.unwrap().remove(0);
                if kept.obstacle.as_deref() == Some(METHOD_UNUSABLE) {
                    break kept.subscription.id;
                }
                assert!(
                    Instant::now() < deadline,
                    "the card is still good; log:\n{}",
                    svc.log_text()
                );
                tokio::time::sleep(Duration::from_millis(100)).await;
            };
            keeping.pause_subscription(cat(), id).await.unwrap();
            let deadline = Instant::now() + BOOT_HANG_GUARD;
            while payments.stands.lock().unwrap()[0].1.state != ScheduleState::Paused {
                assert!(Instant::now() < deadline, "not told; log:\n{}", svc.log_text());
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        } else {
            take_a_start(&pool).await;
            wait_start(&pool, "starting, not answered", &svc).await;
        }
        if gone.contains(&BOB) {
            delete_account(&pool, BOB).await;
        }
        wait_marked(&pool, &gone, &svc).await;
        if answers {
            delete_account(&pool, CAT).await;
            wait_start(&pool, "ended", &svc).await;
        }
    }

    pool.close().await;
    drop_database(&shared, &database).await;
    let _ = std::fs::remove_dir_all(&dir);
}

fn wish() -> NewSubscription {
    NewSubscription {
        product_id: PRODUCT.into(),
        quantity: 1,
        rhythm_months: 1,
        delivery_method: "courier".into(),
        address_id: "home".into(),
        method_id: "card".into(),
        language: "pl".into(),
        ..Default::default()
    }
}

/// A start as the module keeps it, for CAT, before `payments` was asked.
async fn take_a_start(pool: &sqlx::PgPool) {
    sqlx::query(
        "SELECT subscriptions.begin_subscription($1, 'key', jsonb_build_object('product_id', $2, 'quantity', 1, \
         'rhythm_months', 1, 'delivery_method', 'courier', 'address_id', 'home', 'method_id', 'card'), 10, 3300, 'PLN', \
         'pl', 'version', 'text', 'Europe/Warsaw', 3, 20, interval '0')",
    )
    .bind(CAT)
    .bind(PRODUCT)
    .execute(pool)
    .await
    .unwrap();
}

/// Waits until the job brought the start so far, asking again at once instead of after its pause.
async fn wait_start(pool: &sqlx::PgPool, expected: &str, svc: &SvcProcess) {
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    loop {
        let state: String = sqlx::query_scalar(
            "SELECT state || CASE WHEN last_error IS NULL THEN '' ELSE ', not answered' END FROM subscriptions.subscriptions",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        if state == expected {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the start is {state}; log:\n{}",
            svc.log_text()
        );
        sqlx::query(
            "UPDATE subscriptions.subscriptions SET schedule_ask_at = now(), schedule_asking_until = NULL \
             WHERE state = 'starting' AND schedule_ask_at > now()",
        )
        .execute(pool)
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// All peers behind one edge; without `peers` they know none of the calls.
fn listen_as_peers(
    ca: &edge::DevCA,
    peers: Option<(Arc<FakePayments>, Arc<FakePerson>, Arc<FakeOrders>)>,
) -> edge::RunningServer {
    let mut server = edge::Server::new();
    if let Some((payments, person, orders)) = peers {
        let shop = Arc::new(FakeShop::new());
        let product = (PRODUCT.to_owned(), "Oil".to_owned(), true);
        shop.products.lock().unwrap().push(product);
        storerpc::storefront_rpc::register_server(&mut server, shop.clone());
        paymentsrpc::providers_rpc::register_server(&mut server, shop);
        paymentsrpc::schedules_rpc::register_server(&mut server, payments.clone());
        paymentsrpc::saved_methods_rpc::register_server(&mut server, payments);
        accountsrpc::contacts_rpc::register_server(&mut server, person);
        storerpc::recurring_orders_rpc::register_server(&mut server, orders.clone());
        shippingrpc::shipments_rpc::register_server(&mut server, orders);
    }
    server
        .listen("127.0.0.1:0".parse().unwrap(), ca)
        .expect("listen as the peers")
}

/// The page of the offers as the portal in admin-svc uses it: an offer is kept only once `store` answers.
async fn offer_the_product(caller: Arc<dyn Caller>, answers: bool) {
    let portal = controlplanerpc::control_plane_rpc::Client::new(caller);
    let manifest = portal.manifests().await.expect("the control-plane face").remove(0);
    let input = [
        ("active", "true"),
        ("discount_percent", "10"),
        ("rhythms", r#"["every month"]"#),
    ];
    let call = InvokeCall {
        module: "subscriptions".into(),
        action: manifest.actions[1].id.clone(),
        entity: None,
        input: input.map(|(k, v)| (k.to_owned(), v.to_owned())).into(),
        expected_revision: Some(0),
        reason: None,
        operator: "ann".into(),
        item: Some(PRODUCT.into()),
        items: Vec::new(),
        request_id: None,
    };
    match portal.invoke(call).await {
        Ok(outcome) => assert!(answers && matches!(outcome, InvokeOutcome::Ok { .. }), "{outcome:?}"),
        Err(e) => assert!(!answers && e.status == Status::Unavailable, "{e:?}"),
    }
    let query = PanelQuery {
        module: "subscriptions".into(),
        contribution: manifest.contributions[0].id.clone(),
        entity: None,
        search: None,
        cursor: None,
        before: None,
        queue_state: None,
        range: None,
        params: Default::default(),
        refs: Vec::new(),
    };
    let body = portal.panel(query).await.expect("the panel over the edge");
    assert_eq!(format!("{body:?}").contains("Oil"), answers, "{body:?}");
}

/// Logs an event, as its owner does.
async fn emit<T: serde::Serialize + Send + Sync + 'static>(pool: &sqlx::PgPool, event: &bus::EventType<T>, told: &T) {
    let transport = asyncevents::testing::transport(pool.clone());
    let bus = bus::Bus::with_transport(transport.handle());
    let mut tx = pool.begin().await.unwrap();
    bus.emit_tx(AnyTx::new(&mut *tx), event, told).await.unwrap();
    tx.commit().await.unwrap();
}

async fn delete_account(pool: &sqlx::PgPool, user: &str) {
    let deleted = accountsevents::UserDeleted {
        user_id: user.into(),
        handle: "Gone#0000".into(),
    };
    emit(pool, &accountsevents::USER_DELETED, &deleted).await;
}

/// `payments` tells a period of the schedule.
async fn strike(pool: &sqlx::PgPool, reference: &str) {
    let due = paymentsevents::PeriodDue {
        schedule_id: "schedule".into(),
        caller: "subscriptions".into(),
        reference: reference.into(),
        user_id: CAT.into(),
        method_id: "card".into(),
        period: 2,
        day: "2027-01-31".into(),
        skipped: 0,
        next_day: "2027-02-28".into(),
        zone: "Europe/Warsaw".into(),
    };
    emit(pool, &paymentsevents::PERIOD_DUE, &due).await;
}

/// Waits until the period is paid, with its day come as soon as the process sent its mail.
async fn wait_paid(pool: &sqlx::PgPool, number: i64, svc: &SvcProcess) {
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    loop {
        let state: Option<String> = sqlx::query_scalar("SELECT state FROM subscriptions.periods WHERE number = $1")
            .bind(number)
            .fetch_optional(pool)
            .await
            .unwrap();
        if state.as_deref() == Some("paid") {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "period {number} is {state:?}; log:\n{}",
            svc.log_text()
        );
        sqlx::query(
            "UPDATE subscriptions.periods SET charge_from = now(), next_at = now() WHERE closed_at IS NULL AND charge_from > now()",
        )
        .execute(pool)
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn wait_marked(pool: &sqlx::PgPool, users: &[&str], svc: &SvcProcess) {
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    let marked = async || -> Vec<String> {
        sqlx::query_scalar("SELECT user_id FROM subscriptions.purged_users ORDER BY user_id")
            .fetch_all(pool)
            .await
            .unwrap()
    };
    while marked().await != users {
        assert!(Instant::now() < deadline, "not marked; log:\n{}", svc.log_text());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// A process that serves no subscriptions: the question fails and is never answered with "no offer".
#[tokio::test(flavor = "multi_thread")]
async fn a_peer_that_does_not_know_the_call_gives_an_error() {
    let ca = edge::DevCA::generate().expect("dev ca");
    let peer = edge::Server::new()
        .listen("127.0.0.1:0".parse().unwrap(), &ca)
        .expect("listen");
    let caller: Arc<dyn Caller> = Arc::new(edge::Client::dial(peer.local_addr(), &ca).await.expect("dial"));
    let answer = subscriptionsrpc::offers_rpc::Client::new(caller)
        .list_offers(Vec::new())
        .await;
    assert_eq!(answer.unwrap_err().status, Status::NotFound);
}

/// The sessions of the killed process end a moment after it.
async fn drop_database(shared: &sqlx::PgPool, database: &str) {
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    while let Err(e) = sqlx::query(sqlx::AssertSqlSafe(format!("DROP DATABASE {database}")))
        .execute(shared)
        .await
    {
        assert!(Instant::now() < deadline, "{database} was not dropped: {e}");
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}
