//! The real loyalty-svc binary against an empty database of its own, started twice: it migrates, gets ready, answers
//! over its own edge, as gateway-svc and admin-svc call it, and takes deletions of accounts, paid orders, deliveries and refunds from
//! the log, those from before its first start too.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bus::{AnyTx, EventType};
use controlplane::{ControlPlane, InvokeCall, InvokeOutcome};
use lifecycle::Context;
use loyaltyapi::{HistoryPage, MovementKind, OrderAnswer, OrderPoints, Points};
use opsapi::{Caller, Identity, Status};

const ANN: &str = "00000000-0000-4000-8000-00000000000a";
const BOB: &str = "00000000-0000-4000-8000-00000000000b";
const CAT: &str = "00000000-0000-4000-8000-00000000000c";
const ORDER: &str = "00000000-0000-4000-8000-000000000001";
const LATER_ORDER: &str = "00000000-0000-4000-8000-000000000002";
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

fn spawn_svc(dir: &Path, http_port: u16, edge_port: u16, dsn: &str) -> SvcProcess {
    let log = dir.join("loyalty.log");
    let out = std::fs::File::create(&log).expect("create log");
    let err = out.try_clone().expect("clone log handle");
    let child = Command::new(env!("CARGO_BIN_EXE_loyalty-svc"))
        .env_remove("ORCHESTRATOR_URL")
        .env("PORT", format!("127.0.0.1:{http_port}"))
        .env("EDGE_ADDR", format!("127.0.0.1:{edge_port}"))
        .env("EDGE_CA_CERT", dir.join("ca.pem"))
        .env("EDGE_CA_KEY", dir.join("ca.key"))
        .env("DATABASE_URL", dsn)
        .env("DATABASE_POOL_MAX_CONNECTIONS", "2")
        .stdin(Stdio::null())
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .spawn()
        .expect("spawn loyalty-svc binary");
    SvcProcess { child, log }
}

async fn wait_ready(svc: &mut SvcProcess, http_port: u16) {
    let http = reqwest::Client::new();
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    loop {
        if let Some(exit) = svc.child.try_wait().expect("poll child") {
            panic!(
                "loyalty-svc exited before it was ready ({exit}); log:\n{}",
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
async fn loyalty_svc_boots_alone_and_hears_of_orders_and_deleted_accounts() {
    let Some(shared) = testdb::test_pool().await else {
        return;
    };
    let database: String =
        sqlx::query_scalar("SELECT 'loyalty_svc_test_' || replace(gen_random_uuid()::text, '-', '')")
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

    let dir = std::env::temp_dir().join(format!("loyalty-svc-boots-{}", std::process::id()));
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
    pay_and_deliver(&pool, ORDER).await;

    for gone in [vec![ANN], vec![ANN, BOB, CAT]] {
        let (http_port, edge_port) = (free_tcp_port(), free_udp_port());
        let mut svc = spawn_svc(&dir, http_port, edge_port, &dsn);
        wait_ready(&mut svc, http_port).await;
        let addr = format!("127.0.0.1:{edge_port}").parse().unwrap();
        let caller: Arc<dyn Caller> = Arc::new(edge::Client::dial(addr, &ca).await.expect("dial the edge"));
        let ctx = Context::new();
        for factory in loyaltyrpc::remote_factories() {
            factory(&ctx, caller.clone());
        }
        let points = ctx
            .registry()
            .try_require::<dyn Points>(loyaltyapi::points_rpc::REGISTRY_KEY)
            .expect("remote_factories provides the points");
        let mine = points.my_points(Identity::user(BOB)).await;
        let mine = mine.unwrap_or_else(|e| panic!("{e:?}; log:\n{}", svc.log_text()));
        // Switched on during the first run; BOB has bought nothing.
        let standing = mine.standing.map(|s| (s.balance, s.waiting.len(), s.level));
        assert_eq!(standing, gone.contains(&BOB).then_some((0, 0, 0)));
        let order = points.order_points(Identity::user(BOB), ORDER.into()).await.unwrap();
        assert_eq!(order, OrderAnswer { points: None });
        let history = async |limit| points.my_history(Identity::user(BOB), String::new(), limit).await;
        assert_eq!(history(0).await.unwrap(), HistoryPage::default());
        assert_eq!(history(-1).await.unwrap_err().status, Status::Invalid);
        if gone.contains(&BOB) {
            delete_account(&pool, BOB).await;
        }
        wait_marked(&pool, &gone, &svc).await;
        if !gone.contains(&BOB) {
            // Paid while points were switched off, and then one more after they are switched on.
            wait_order(&pool, ORDER, (None, Some(31)), &svc).await;
            switch_on(caller.clone()).await;
            pay_and_deliver(&pool, LATER_ORDER).await;
            wait_order(&pool, LATER_ORDER, (Some(199), Some(31)), &svc).await;
            give_a_part_back(&pool, LATER_ORDER).await;
            wait_points(&pool, LATER_ORDER, vec![199, -50], &svc).await;
            reads(points.as_ref()).await;
            let whole = storeevents::OrderRefunded {
                order_id: LATER_ORDER.into(),
                reason: storeevents::RefundReason::Refund,
                lines: Vec::new(),
            };
            emit(&pool, &storeevents::ORDER_REFUNDED, &whole).await;
            wait_points(&pool, LATER_ORDER, vec![199, -50, -149], &svc).await;
            delete_account(&pool, CAT).await;
            wait_points(&pool, LATER_ORDER, Vec::new(), &svc).await;
        }
    }

    pool.close().await;
    drop_database(&shared, &database).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// CAT's points over the edge: 199 for LATER_ORDER, 50 of them taken back, and nothing for ORDER.
async fn reads(points: &dyn Points) {
    let standing = points.my_points(Identity::user(CAT)).await.unwrap().standing.unwrap();
    assert_eq!((standing.balance, standing.year_points), (0, 149));
    let [waiting] = &standing.waiting[..] else {
        panic!("{:?}", standing.waiting)
    };
    assert_eq!(waiting.points, 149);
    let order = async |user: &str, id: &str| points.order_points(Identity::user(user), id.into()).await.unwrap();
    let expected = OrderPoints {
        points: 149,
        taken_back: 50,
        usable: false,
        usable_from: waiting.usable_from.clone(),
        days_after_delivery: 30,
    };
    assert!(expected.usable_from.is_some());
    assert_eq!(order(CAT, LATER_ORDER).await, OrderAnswer { points: Some(expected) });
    assert_eq!(order(BOB, LATER_ORDER).await, OrderAnswer { points: None });
    assert_eq!(order(CAT, ORDER).await, OrderAnswer { points: None });

    let page = async |cursor: String| points.my_history(Identity::user(CAT), cursor, 1).await.unwrap();
    let first = page(String::new()).await;
    let second = page(first.next_cursor.clone()).await;
    let shown = [&first, &second].map(|p| (p.items[0].kind, p.items[0].points));
    assert_eq!(shown, [(MovementKind::TakenBack, -50), (MovementKind::Earned, 199)]);
    assert_eq!(second.next_cursor, "");
}

/// Logs an event, as its publisher does.
async fn emit<T: serde::Serialize + Send + Sync + 'static>(pool: &sqlx::PgPool, event: &EventType<T>, payload: &T) {
    let transport = asyncevents::testing::transport(pool.clone());
    let bus = bus::Bus::with_transport(transport.handle());
    let mut tx = pool.begin().await.unwrap();
    bus.emit_tx(AnyTx::new(&mut *tx), event, payload).await.unwrap();
    tx.commit().await.unwrap();
}

async fn delete_account(pool: &sqlx::PgPool, user: &str) {
    let deleted = accountsevents::UserDeleted {
        user_id: user.into(),
        handle: "Gone#0000".into(),
    };
    emit(pool, &accountsevents::USER_DELETED, &deleted).await;
}

/// CAT pays 199.99 zł for one thing and gets it.
async fn pay_and_deliver(pool: &sqlx::PgPool, order: &str) {
    let paid = storeevents::OrderPaid {
        order_id: order.into(),
        user_id: CAT.into(),
        currency: "PLN".into(),
        total: 19_999,
        lines: vec![storeevents::Line {
            index: 0,
            product_id: "a product".into(),
            kind: "physical".into(),
            source: "erp".into(),
            external_ref: "SKU-1".into(),
            quantity: 1,
            unit_price: 19_999,
            extras: Vec::new(),
        }],
        delivery: None,
        company_id: None,
    };
    emit(pool, &storeevents::ORDER_PAID, &paid).await;
    let delivered = shippingevents::StatusChanged {
        order_id: order.into(),
        user_id: CAT.into(),
        status: shippingevents::Status::Delivered,
        tracking: String::new(),
    };
    emit(pool, &shippingevents::STATUS_CHANGED, &delivered).await;
}

/// The operator switches points on over the edge, as the portal in admin-svc does, with one level at 100 points.
async fn switch_on(caller: Arc<dyn Caller>) {
    let portal = controlplanerpc::control_plane_rpc::Client::new(caller);
    let manifest = portal.manifests().await.expect("the control-plane face").remove(0);
    let action = manifest.actions.iter().find(|a| a.id == "change-loyalty-settings");
    let input = [
        ("enabled", "true"),
        ("days_after_delivery", "30"),
        ("levels", "Czeladnik | Apprentice | 0 | 100"),
    ];
    let call = InvokeCall {
        module: "loyalty".into(),
        action: action.expect("the action of the settings").id.clone(),
        entity: None,
        input: input.map(|(k, v)| (k.to_owned(), v.to_owned())).into(),
        expected_revision: Some(0),
        reason: None,
        operator: "ann".into(),
        item: None,
        items: Vec::new(),
        request_id: None,
    };
    let outcome = portal.invoke(call).await.expect("the settings over the edge");
    assert!(matches!(outcome, InvokeOutcome::Ok { .. }), "{outcome:?}");
}

/// Waits until the payment and the delivery of `order` are both heard, and checks its points and the days they wait.
async fn wait_order(pool: &sqlx::PgPool, order: &str, expected: (Option<i64>, Option<i32>), svc: &SvcProcess) {
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    loop {
        let heard: Option<(Option<i64>, Option<i32>)> = sqlx::query_as(
            "SELECT m.points, o.usable_from - (o.delivered_at AT TIME ZONE 'UTC')::date \
               FROM loyalty.orders o LEFT JOIN loyalty.movements m USING (order_id) \
              WHERE o.order_id = $1 AND o.paid_at IS NOT NULL AND o.delivered_at IS NOT NULL",
        )
        .bind(order)
        .fetch_optional(pool)
        .await
        .unwrap();
        if let Some(heard) = heard {
            assert_eq!(heard, expected, "log:\n{}", svc.log_text());
            return;
        }
        assert!(Instant::now() < deadline, "not heard; log:\n{}", svc.log_text());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// 50 zł of the goods.
async fn give_a_part_back(pool: &sqlx::PgPool, order: &str) {
    let part = storeevents::PartialRefundSettled {
        refund_id: "a refund".into(),
        key: "a key".into(),
        order_id: order.into(),
        user_id: CAT.into(),
        outcome: storeevents::PartialRefundOutcome::Made,
        currency: "PLN".into(),
        lines_amount: 5_000,
        delivery_amount: 0,
        lines: Vec::new(),
        card_share: None,
        extras_amount: None,
    };
    emit(pool, &storeevents::PARTIAL_REFUND_SETTLED, &part).await;
}

/// Waits until the movements of `order` are `expected`.
async fn wait_points(pool: &sqlx::PgPool, order: &str, expected: Vec<i64>, svc: &SvcProcess) {
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    loop {
        let points: Vec<i64> =
            sqlx::query_scalar("SELECT points FROM loyalty.movements WHERE order_id = $1 ORDER BY id")
                .bind(order)
                .fetch_all(pool)
                .await
                .unwrap();
        if points == expected {
            return;
        }
        assert!(Instant::now() < deadline, "{points:?}; log:\n{}", svc.log_text());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn wait_marked(pool: &sqlx::PgPool, users: &[&str], svc: &SvcProcess) {
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    let marked = async || -> Vec<String> {
        sqlx::query_scalar("SELECT user_id FROM loyalty.purged_users ORDER BY user_id")
            .fetch_all(pool)
            .await
            .unwrap()
    };
    while marked().await != users {
        assert!(Instant::now() < deadline, "not marked; log:\n{}", svc.log_text());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// A process that serves no loyalty: the question fails and is never answered with "switched off".
#[tokio::test(flavor = "multi_thread")]
async fn a_peer_that_does_not_know_the_call_gives_an_error() {
    let ca = edge::DevCA::generate().expect("dev ca");
    let peer = edge::Server::new()
        .listen("127.0.0.1:0".parse().unwrap(), &ca)
        .expect("listen");
    let caller: Arc<dyn Caller> = Arc::new(edge::Client::dial(peer.local_addr(), &ca).await.expect("dial"));
    let answer = loyaltyrpc::points_rpc::Client::new(caller)
        .my_points(Identity::user(BOB))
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
