//! The real opinions-svc binary against the test database: ready once it reaches the edge of its
//! `store` peer, here a server that knows no method, it answers `opinions.myReview` over its own edge,
//! as gateway-svc calls it, and refuses a save as one to try again.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use opinionsapi::{Author, ReviewDraft};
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

fn spawn_svc(dir: &Path, http_port: u16, edge_port: u16, store: SocketAddr) -> SvcProcess {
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
        .env("DATABASE_URL", testdb::dsn())
        .env("DATABASE_POOL_MAX_CONNECTIONS", "2")
        .stdin(Stdio::null())
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .spawn()
        .expect("spawn opinions-svc binary");
    SvcProcess { child, log }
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

#[tokio::test(flavor = "multi_thread")]
async fn opinions_svc_boots_and_answers_over_the_edge_beside_a_store_too_old_to_ask() {
    let Some(pool) = testdb::test_pool().await else { return };
    drop(pool);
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
    let mut svc = spawn_svc(&dir, http_port, edge_port, store.local_addr());
    wait_ready(&mut svc, http_port).await;

    let addr = format!("127.0.0.1:{edge_port}").parse().unwrap();
    let caller: Arc<dyn Caller> = Arc::new(edge::Client::dial(addr, &ca).await.expect("dial the edge"));
    let author = opinionsrpc::author_rpc::Client::new(caller);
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
    let answer = author.delete_review(nobody, product).await.map_err(|e| e.msg);
    assert_eq!(answer, Ok(()), "log:\n{}", svc.log_text());
    drop(svc);
    let _ = std::fs::remove_dir_all(&dir);
}
