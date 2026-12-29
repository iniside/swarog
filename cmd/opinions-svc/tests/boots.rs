//! The real opinions-svc binary against the test database: ready once it reaches the edge of its
//! `store` peer, here a server that knows no method, it answers `opinions.myReview` over its own edge,
//! as gateway-svc calls it, and refuses a save and the public list as ones to try again. It serves the Reviews page there too, as
//! admin-svc asks for it. Its subscriptions take the refund and
//! deletion events from the log, and a refund's check waits while the store cannot answer it.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use controlplane::{ControlPlane, PanelQuery, Primitive};
use opinionsapi::{Author, ReviewDraft, Reviews};
use opsapi::{Caller, Identity, Status};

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
    std::net::TcpListener::bind("127.0.0.1:0")
        .expect("probe tcp port")
        .local_addr()
        .expect("tcp local addr")
        .port()
}

fn free_udp_port() -> u16 {
    std::net::UdpSocket::bind("127.0.0.1:0")
        .expect("probe udp port")
        .local_addr()
        .expect("udp local addr")
        .port()
}

fn spawn_svc(dir: &Path, http_port: u16, edge_port: u16, store: SocketAddr, database_url: &str) -> SvcProcess {
    let log = dir.join("opinions.log");
    let out = std::fs::File::create(&log).expect("create log");
    let err = out.try_clone().expect("clone log handle");
    let child = Command::new(env!("CARGO_BIN_EXE_opinions-svc"))
        .env_remove("ORCHESTRATOR_URL")
        .env("PORT", format!("127.0.0.1:{http_port}"))
        .env("EDGE_ADDR", format!("127.0.0.1:{edge_port}"))
        .env("EDGE_CA_CERT", dir.join("ca.pem"))
        .env("EDGE_CA_KEY", dir.join("ca.key"))
        .env("STORE_EDGE_ADDR", store.to_string())
        .env("DATABASE_URL", database_url)
        .env("DATABASE_POOL_MAX_CONNECTIONS", "2")
        .stdin(Stdio::null())
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .spawn()
        .expect("spawn opinions-svc binary");
    SvcProcess { child, log }
}

/// An empty database, its name, its URL and a pool over it: the fire sweeps a bounded number of the
/// tombstones of its database, so the process needs one that holds no other.
async fn own_database(shared: &sqlx::PgPool) -> (String, String, sqlx::PgPool) {
    let database: String =
        sqlx::query_scalar("SELECT 'opinions_svc_test_' || replace(gen_random_uuid()::text, '-', '')")
            .fetch_one(shared)
            .await
            .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {database}")))
        .execute(shared)
        .await
        .unwrap();
    let dsn = testdb::dsn();
    let (server, query) = dsn.split_once('?').unwrap_or((&dsn, ""));
    let (server, _) = server.rsplit_once('/').expect("the DSN names a database");
    let url = format!("{server}/{database}?{query}");
    let own = sqlx::PgPool::connect(&url).await.unwrap();
    (database, url, own)
}

async fn wait_ready(svc: &mut SvcProcess, http_port: u16) {
    let http = reqwest::Client::new();
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    loop {
        if let Some(exit) = svc.child.try_wait().expect("poll child") {
            panic!(
                "opinions-svc exited before it was ready ({exit}); log:\n{}",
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

/// Appends one of each event the process subscribes to; the fire is the last one.
async fn emit_events(pool: &sqlx::PgPool, orders: &[String; 2], user: &str) {
    use bus::AnyTx;
    use storeevents::{OrderRefunded, PartialRefundOutcome, PartialRefundSettled, RefundReason};
    let transport = asyncevents::testing::transport(pool.clone());
    let bus = bus::Bus::with_transport(transport.handle());
    let whole = OrderRefunded {
        order_id: orders[0].clone(),
        reason: RefundReason::Refund,
        lines: Vec::new(),
    };
    let part = PartialRefundSettled {
        refund_id: "r".into(),
        key: "k".into(),
        order_id: orders[1].clone(),
        user_id: user.into(),
        outcome: PartialRefundOutcome::Failed,
        currency: "PLN".into(),
        lines_amount: 1,
        delivery_amount: 0,
        lines: Vec::new(),
        card_share: None,
        extras_amount: None,
    };
    let deleted = accountsevents::UserDeleted {
        user_id: user.into(),
        handle: "Gone#0000".into(),
    };
    let fire = schedulerevents::Fired {
        name: schedulerevents::schedule_names::USER_PURGE.into(),
    };
    let mut tx = pool.begin().await.unwrap();
    bus.emit_tx(AnyTx::new(&mut *tx), &storeevents::ORDER_REFUNDED, &whole)
        .await
        .unwrap();
    bus.emit_tx(AnyTx::new(&mut *tx), &storeevents::PARTIAL_REFUND_SETTLED, &part)
        .await
        .unwrap();
    bus.emit_tx(AnyTx::new(&mut *tx), &accountsevents::USER_DELETED, &deleted)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    wait_true(
        pool,
        "SELECT EXISTS (SELECT 1 FROM opinions.purged_users WHERE user_id = $1)",
        user,
        "the tombstone",
    )
    .await;
    let mut tx = pool.begin().await.unwrap();
    bus.emit_tx(AnyTx::new(&mut *tx), &schedulerevents::FIRED, &fire)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn wait_true(pool: &sqlx::PgPool, sql: &'static str, id: &str, what: &str) {
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    while !sqlx::query_scalar::<_, bool>(sql)
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
    {
        assert!(
            Instant::now() < deadline,
            "{what} did not come within {BOOT_HANG_GUARD:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn opinions_svc_boots_and_answers_over_the_edge_beside_a_store_too_old_to_ask() {
    let Some(shared) = testdb::test_pool().await else {
        return;
    };
    let (database, database_url, pool) = own_database(&shared).await;
    let dir = std::env::temp_dir().join(format!("opinions-svc-boots-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("mk temp dir");
    let ca = edge::DevCA::generate().expect("dev ca");
    ca.write_pem(
        dir.join("ca.pem").to_str().unwrap(),
        dir.join("ca.key").to_str().unwrap(),
    )
    .expect("write dev ca");
    let (http_port, edge_port) = (free_tcp_port(), free_udp_port());
    let store = edge::Server::new()
        .listen("127.0.0.1:0".parse().unwrap(), &ca)
        .expect("listen as store");
    let mut svc = spawn_svc(&dir, http_port, edge_port, store.local_addr(), &database_url);
    wait_ready(&mut svc, http_port).await;

    let addr = format!("127.0.0.1:{edge_port}").parse().unwrap();
    let caller: Arc<dyn Caller> = Arc::new(edge::Client::dial(addr, &ca).await.expect("dial the edge"));
    let author = opinionsrpc::author_rpc::Client::new(caller.clone());
    let reviews = opinionsrpc::reviews_rpc::Client::new(caller.clone());
    let portal = controlplanerpc::control_plane_rpc::Client::new(caller);
    let nobody = Identity::user("00000000-0000-4000-8000-0000000000aa".to_string());
    let product = "00000000-0000-4000-8000-0000000000bb".to_string();
    let answer = author
        .my_review(nobody.clone(), product.clone())
        .await
        .map_err(|e| e.msg);
    assert_eq!(answer, Ok(None), "log:\n{}", svc.log_text());
    let review = ReviewDraft {
        stars: 5,
        text: String::new(),
        signature: "Ann".into(),
        language: "en".into(),
    };
    let refused = author
        .save_review(nobody.clone(), product.clone(), review)
        .await
        .unwrap_err();
    assert_eq!(
        refused.status,
        Status::Unavailable,
        "{refused:?}; log:\n{}",
        svc.log_text()
    );
    let unread = reviews
        .list_reviews(product.clone(), None, String::new(), 0)
        .await
        .unwrap_err();
    assert_eq!(
        unread.status,
        Status::Unavailable,
        "{unread:?}; log:\n{}",
        svc.log_text()
    );
    let answer = author.delete_review(nobody, product).await.map_err(|e| e.msg);
    assert_eq!(answer, Ok(()), "log:\n{}", svc.log_text());

    let manifests = portal.manifests().await.expect("the control-plane face");
    assert_eq!(manifests.len(), 1);
    let queue = PanelQuery {
        module: "opinions".into(),
        contribution: manifests[0].contributions[0].id.clone(),
        entity: None,
        search: None,
        cursor: None,
        before: None,
        queue_state: None,
        range: None,
        params: Default::default(),
        refs: Vec::new(),
    };
    let body = portal.panel(queue).await.expect("the queue over the edge");
    assert!(matches!(body.primitive, Primitive::WorkQueue(_)), "{body:?}");

    let mut ids: Vec<String> = sqlx::query_scalar("SELECT gen_random_uuid()::text FROM generate_series(1, 3)")
        .fetch_all(&pool)
        .await
        .unwrap();
    let deleted = ids.pop().unwrap();
    let orders: [String; 2] = ids.try_into().unwrap();
    emit_events(&pool, &orders, &deleted).await;
    for order in &orders {
        let sql = "SELECT EXISTS (SELECT 1 FROM opinions.refund_checks \
                    WHERE order_id = $1 AND attempts > 0 AND last_error IS NOT NULL)";
        wait_true(&pool, sql, order, "a check that store could not answer").await;
    }
    let sql = "SELECT EXISTS (SELECT 1 FROM opinions.purged_users WHERE user_id = $1 AND swept_at IS NOT NULL)";
    wait_true(&pool, sql, &deleted, "the sweep").await;
    wait_ready(&mut svc, http_port).await;
    drop(svc);
    pool.close().await;
    // No `FORCE`: it may not stop an autovacuum worker without superuser.
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP DATABASE {database}")))
        .execute(&shared)
        .await
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
