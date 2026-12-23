//! The real wishes-svc binary against an empty database of its own: it migrates, gets ready once it reaches
//! the edges of its `store` and `accounts` and answers over its own edge, as gateway-svc calls it. Its subscriptions take
//! the deletion and purge events from the log, and a met alert ends as one request for a mail in it.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bus::AnyTx;
use controlplane::{ControlPlane, PanelQuery};
use opsapi::{Caller, Identity};
use store::{LAMP, LAMP_BLUE, PIECES, PRICE};
use wishesapi::{AlertKind, Alerts, ImportAnswer, Wishlist};

mod contacts;
mod store;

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

fn spawn_svc(
    dir: &Path,
    http_port: u16,
    edge_port: u16,
    store: SocketAddr,
    accounts: SocketAddr,
    dsn: &str,
) -> SvcProcess {
    let log = dir.join("wishes.log");
    let out = std::fs::File::create(&log).expect("create log");
    let err = out.try_clone().expect("clone log handle");
    let child = Command::new(env!("CARGO_BIN_EXE_wishes-svc"))
        .env_remove("ORCHESTRATOR_URL")
        .env("PORT", format!("127.0.0.1:{http_port}"))
        .env("EDGE_ADDR", format!("127.0.0.1:{edge_port}"))
        .env("EDGE_CA_CERT", dir.join("ca.pem"))
        .env("EDGE_CA_KEY", dir.join("ca.key"))
        .env("STORE_EDGE_ADDR", store.to_string())
        .env("ACCOUNTS_EDGE_ADDR", accounts.to_string())
        .env("WISHES_SHOP_BASE_URL", "https://shop.example/kovan/")
        .env("WISHES_ALERT_READ_SECONDS", "1")
        .env("DATABASE_URL", dsn)
        .env("DATABASE_POOL_MAX_CONNECTIONS", "2")
        .stdin(Stdio::null())
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .spawn()
        .expect("spawn wishes-svc binary");
    SvcProcess { child, log }
}

async fn wait_ready(svc: &mut SvcProcess, http_port: u16) {
    let http = reqwest::Client::new();
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    loop {
        if let Some(exit) = svc.child.try_wait().expect("poll child") {
            panic!(
                "wishes-svc exited before it was ready ({exit}); log:\n{}",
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

async fn emit<E: serde::Serialize + Send + Sync + 'static>(pool: &sqlx::PgPool, topic: &bus::EventType<E>, event: &E) {
    let transport = asyncevents::testing::transport(pool.clone());
    let bus = bus::Bus::with_transport(transport.handle());
    let mut tx = pool.begin().await.unwrap();
    bus.emit_tx(AnyTx::new(&mut *tx), topic, event).await.unwrap();
    tx.commit().await.unwrap();
}

async fn wait_true(pool: &sqlx::PgPool, sql: &'static str, what: &str, svc: &SvcProcess) {
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    while !sqlx::query_scalar::<_, bool>(sql).fetch_one(pool).await.unwrap() {
        assert!(
            Instant::now() < deadline,
            "{what} did not come within {BOOT_HANG_GUARD:?}; log:\n{}",
            svc.log_text()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn wishes_svc_keeps_a_list_mails_a_met_alert_over_the_edges_and_purges_a_deleted_user() {
    let Some(shared) = testdb::test_pool().await else {
        return;
    };
    let database: String = sqlx::query_scalar("SELECT 'wishes_svc_test_' || replace(gen_random_uuid()::text, '-', '')")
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

    let dir = std::env::temp_dir().join(format!("wishes-svc-boots-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("mk temp dir");
    let ca = edge::DevCA::generate().expect("dev ca");
    ca.write_pem(
        dir.join("ca.pem").to_str().unwrap(),
        dir.join("ca.key").to_str().unwrap(),
    )
    .expect("write dev ca");
    let (http_port, edge_port) = (free_tcp_port(), free_udp_port());
    let store = store::listen(&ca);
    let accounts = contacts::listen(&ca);
    let mut svc = spawn_svc(
        &dir,
        http_port,
        edge_port,
        store.local_addr(),
        accounts.local_addr(),
        &dsn,
    );
    wait_ready(&mut svc, http_port).await;

    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect(&dsn)
        .await
        .unwrap();
    let addr = format!("127.0.0.1:{edge_port}").parse().unwrap();
    let caller: Arc<dyn Caller> = Arc::new(edge::Client::dial(addr, &ca).await.expect("dial the edge"));
    let wishlist = wishesrpc::wishlist_rpc::Client::new(caller.clone());
    let control = caller.clone();
    let alerts = wishesrpc::alerts_rpc::Client::new(caller);
    let products = async || {
        let list = wishlist.my_list(Identity::user("ann".to_string())).await;
        let list = list.unwrap_or_else(|e| panic!("{e:?}; log:\n{}", svc.log_text()));
        list.items.into_iter().map(|wish| wish.product_id).collect::<Vec<_>>()
    };
    assert!(products().await.is_empty());
    let ann = || Identity::user("ann".to_string());
    for product in [LAMP, LAMP_BLUE] {
        let kept = wishlist.add_wish(ann(), product.into()).await;
        let kept = kept.unwrap_or_else(|e| panic!("{e:?}; log:\n{}", svc.log_text()));
        assert_eq!(kept.product_id, LAMP);
    }
    let imported = wishlist.import_wishes(ann(), vec![LAMP_BLUE.into()]).await.unwrap();
    assert_eq!(imported, ImportAnswer::default());
    assert_eq!(products().await, [LAMP]);
    wishlist.remove_wish(ann(), LAMP_BLUE.into()).await.unwrap();
    assert!(products().await.is_empty());
    for user in ["ann", "bob"] {
        let user = Identity::user(user.to_string());
        wishlist.add_wish(user, LAMP.into()).await.unwrap();
    }

    for (user, kind) in [
        ("ann", AlertKind::Stock),
        ("ann", AlertKind::Price),
        ("bob", AlertKind::Stock),
    ] {
        let user = Identity::user(user.to_string());
        let alert = alerts.ask_alert(user, LAMP.into(), Some(kind), None).await;
        let alert = alert.unwrap_or_else(|e| panic!("{e:?}; log:\n{}", svc.log_text()));
        assert_eq!(alert.price, (kind == AlertKind::Price).then_some(PRICE));
    }
    let sql = "SELECT EXISTS (SELECT 1 FROM wishes.watched_products WHERE read_at IS NOT NULL)";
    wait_true(&pool, sql, "a read of the product over the edge", &svc).await;
    let open = async |user: &str| {
        let mine = alerts.my_alerts(Identity::user(user.to_string())).await.unwrap();
        mine.items.len()
    };
    let token = "a".repeat(43);
    assert!(alerts.stop_alerts_by_link(token.clone()).await.is_err());
    assert_eq!((open("ann").await, open("bob").await), (2, 1));
    sqlx::query("SELECT wishes.add_stop_token('ann', sha256(convert_to($1, 'UTF8')))")
        .bind(&token)
        .execute(&pool)
        .await
        .unwrap();
    alerts.stop_alerts_by_link(token.clone()).await.unwrap();
    assert_eq!((open("ann").await, open("bob").await), (0, 1));
    assert!(!svc.log_text().contains(&token));
    alerts
        .ask_alert(ann(), LAMP.into(), Some(AlertKind::Stock), None)
        .await
        .unwrap();

    let deleted = accountsevents::UserDeleted {
        user_id: "ann".into(),
        handle: "Gone#0000".into(),
    };
    emit(&pool, &accountsevents::USER_DELETED, &deleted).await;
    let sql = "SELECT EXISTS (SELECT 1 FROM wishes.purged_users WHERE user_id = 'ann')";
    wait_true(&pool, sql, "the tombstone", &svc).await;
    assert!(products().await.is_empty());
    let fire = schedulerevents::Fired {
        name: schedulerevents::schedule_names::USER_PURGE.into(),
    };
    emit(&pool, &schedulerevents::FIRED, &fire).await;
    let sql = "SELECT array_agg(user_id) = ARRAY['bob'] FROM wishes.items";
    wait_true(&pool, sql, "the sweep", &svc).await;
    let left: (Vec<String>, i64) = sqlx::query_as(
        "SELECT (SELECT array_agg(user_id) FROM wishes.alerts), (SELECT count(*) FROM wishes.stop_tokens)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(left, (vec!["bob".to_string()], 0));
    wait_ready(&mut svc, http_port).await;

    PIECES.store(1, std::sync::atomic::Ordering::SeqCst);
    let sql = "SELECT EXISTS (SELECT 1 FROM asyncevents.events WHERE topic = 'mail.send_requested')";
    wait_true(&pool, sql, "the mail of the met alert", &svc).await;
    let mails: Vec<serde_json::Value> =
        sqlx::query_scalar("SELECT payload FROM asyncevents.events WHERE topic = 'mail.send_requested'")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!((mails.len(), mails[0]["to"].as_str()), (1, Some("bob@mail.example")));
    assert_eq!(open("bob").await, 0);
    let body = mails[0]["body"].as_str().unwrap();
    let (_, link) = body.split_once("/#/stop-alerts?token=").expect("a stop link");
    let token = link.lines().next().unwrap();
    alerts.stop_alerts_by_link(token.to_string()).await.unwrap();
    let log = svc.log_text();
    assert!(!log.contains(token) && !log.contains("mail.example"), "{log}");

    // The Alerts page as admin-svc asks for it.
    let portal = controlplanerpc::control_plane_rpc::Client::new(control);
    let manifests = portal.manifests().await.expect("the control-plane face");
    assert_eq!(manifests.len(), 1);
    for contribution in &manifests[0].contributions {
        let query = PanelQuery {
            module: "wishes".into(),
            contribution: contribution.id.clone(),
            entity: None,
            search: None,
            cursor: None,
            before: None,
            queue_state: None,
            range: None,
            params: Default::default(),
            refs: Vec::new(),
        };
        let body = portal
            .panel(query)
            .await
            .unwrap_or_else(|e| panic!("{}: {e:?}", contribution.id));
        let said = format!("{body:?}");
        assert!(!said.contains("bob") && !said.contains("mail.example"), "{said}");
    }

    drop(svc);
    pool.close().await;
    drop_database(&shared, &database).await;
    let _ = std::fs::remove_dir_all(&dir);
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
