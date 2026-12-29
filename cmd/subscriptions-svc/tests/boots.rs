//! The real subscriptions-svc binary against an empty database of its own, started twice: it migrates, gets ready once it
//! reaches the edges of its `store` and `payments`, answers over its own edge, as gateway-svc and admin-svc call it, and
//! takes the deletion of an account from the log, one from before its first start too.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bus::AnyTx;
use controlplane::{ControlPlane, InvokeCall, InvokeOutcome, PanelQuery};
use lifecycle::Context;
use opsapi::{Caller, Status};
use subscriptionsapi::{Offers, MAX_ASKED_PRODUCTS};

#[path = "../../../modules/subscriptions/src/fake_shop.rs"]
mod fake_shop;
use fake_shop::FakeShop;

const ANN: &str = "00000000-0000-4000-8000-00000000000a";
const BOB: &str = "00000000-0000-4000-8000-00000000000b";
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
async fn subscriptions_svc_keeps_an_offer_tells_none_yet_and_marks_a_deleted_account() {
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

    // The first start finds a `store` and a `payments` that know no call yet, the second one those of today.
    for (gone, answers) in [(vec![ANN], false), (vec![ANN, BOB], true)] {
        let (http_port, edge_port) = (free_tcp_port(), free_udp_port());
        let peers = listen_as_peers(&ca, answers);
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
        offer_the_product(caller, answers).await;
        if gone.contains(&BOB) {
            delete_account(&pool, BOB).await;
        }
        wait_marked(&pool, &gone, &svc).await;
    }

    pool.close().await;
    drop_database(&shared, &database).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// Both peers behind one edge; without `answers` they know none of the calls.
fn listen_as_peers(ca: &edge::DevCA, answers: bool) -> edge::RunningServer {
    let mut server = edge::Server::new();
    if answers {
        let shop = Arc::new(FakeShop::new());
        let product = (PRODUCT.to_owned(), "Oil".to_owned(), true);
        shop.products.lock().unwrap().push(product);
        storerpc::storefront_rpc::register_server(&mut server, shop.clone());
        paymentsrpc::providers_rpc::register_server(&mut server, shop);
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

/// Logs the deletion of an account, as accounts does.
async fn delete_account(pool: &sqlx::PgPool, user: &str) {
    let transport = asyncevents::testing::transport(pool.clone());
    let bus = bus::Bus::with_transport(transport.handle());
    let deleted = accountsevents::UserDeleted {
        user_id: user.into(),
        handle: "Gone#0000".into(),
    };
    let mut tx = pool.begin().await.unwrap();
    bus.emit_tx(AnyTx::new(&mut *tx), &accountsevents::USER_DELETED, &deleted)
        .await
        .unwrap();
    tx.commit().await.unwrap();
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
