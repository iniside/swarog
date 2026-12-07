//! Shared fixtures, builders and asserting helpers for the app tests.

use super::super::*;

pub(super) use lifecycle::Context;

/// A minimal module for the topology tests: a name + a requires manifest. A
/// "remote stub" is indistinguishable here — it too just reports a name.
pub(super) struct Fake {
    pub(super) name: String,
    pub(super) requires: Vec<String>,
}

impl Fake {
    pub(super) fn boxed(name: &str, requires: &[&str]) -> Box<dyn Module> {
        Box::new(Fake {
            name: name.to_string(),
            requires: requires.iter().map(|s| s.to_string()).collect(),
        })
    }
}

#[async_trait::async_trait]
impl Module for Fake {
    fn name(&self) -> &str {
        &self.name
    }
    fn requires(&self) -> Vec<String> {
        self.requires.clone()
    }
    fn init(&self, _ctx: &Context) -> anyhow::Result<()> {
        Ok(())
    }
}

/// A sink that answers without a transport — `select_push_sink` never calls it; the
/// tests only need distinguishable `Arc` identities.
pub(super) struct CountingSink(std::sync::atomic::AtomicUsize);

impl push::Sink for CountingSink {
    fn send(
        &self,
        _target: &push::Target,
        _msg: &push::Message,
    ) -> Result<push::Delivered, push::Error> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(push::Delivered::Queued)
    }
}

pub(super) fn counting_sink() -> Arc<dyn push::Sink> {
    Arc::new(CountingSink(std::sync::atomic::AtomicUsize::new(0)))
}

/// Sets `vars` for the duration of `f`, restoring prior values after — including on
/// panic, so a failing assertion never leaks env state into a sibling test.
pub(super) fn with_env_vars<const N: usize>(vars: [(&str, Option<&str>); N], f: impl FnOnce()) {
    let prev: Vec<(String, Option<String>)> = vars
        .iter()
        .map(|(k, _)| ((*k).to_string(), std::env::var(k).ok()))
        .collect();
    for (k, v) in vars {
        match v {
            Some(v) => std::env::set_var(k, v),
            None => std::env::remove_var(k),
        }
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    for (k, v) in prev {
        match v {
            Some(v) => std::env::set_var(&k, v),
            None => std::env::remove_var(&k),
        }
    }
    if let Err(payload) = result {
        std::panic::resume_unwind(payload);
    }
}

/// Serializes the tests that mutate REAL (fixed-name) env vars `run()` itself reads —
/// unlike the `env_rate_pair` tests above, whose parameterized per-test-unique var
/// names need no lock.
pub(super) static RUN_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Restores an env var to its prior state on drop — including on panic, so a failed
/// assertion (or the select! safety-net) never leaks the mutation into a later test.
pub(super) struct EnvRestore {
    pub(super) key: &'static str,
    pub(super) prev: Option<String>,
}

impl EnvRestore {
    pub(super) fn set(key: &'static str, val: &str) -> EnvRestore {
        let prev = std::env::var(key).ok();
        std::env::set_var(key, val);
        EnvRestore { key, prev }
    }
}

impl Drop for EnvRestore {
    fn drop(&mut self) {
        match &self.prev {
            Some(v) => std::env::set_var(self.key, v),
            None => std::env::remove_var(self.key),
        }
    }
}

/// Reads a Response's status + body into (StatusCode, String).
pub(super) async fn read_response(resp: axum::response::Response) -> (StatusCode, String) {
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

/// A module that records its `stop` calls, so the test can see whether the
/// teardown reached `App::stop`.
pub(super) struct StopRec {
    pub(super) log: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

#[async_trait::async_trait]
impl Module for StopRec {
    fn name(&self) -> &str {
        "stoprec"
    }
    fn init(&self, _ctx: &Context) -> anyhow::Result<()> {
        Ok(())
    }
    async fn stop(&self, _ctx: &Context) -> anyhow::Result<()> {
        self.log.lock().unwrap().push("stop:stoprec".to_string());
        Ok(())
    }
}

/// A probe module that mounts a route COLLIDING with the app's `/readyz` (built
/// during finalization) and records whether its `start` ran.
pub(super) struct ReadyzCollider {
    pub(super) started: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

#[async_trait::async_trait]
impl Module for ReadyzCollider {
    fn name(&self) -> &str {
        "readyzcollider"
    }
    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
        // Mounted during Build (`init`); the app's own `.route("/readyz", …)`
        // collides with it during finalization → axum `Router::route` PANICS.
        ctx.mount(axum::Router::new().route("/readyz", get(|| async { "collide" })));
        Ok(())
    }
    async fn start(&self, _ctx: &Context) -> anyhow::Result<()> {
        self.started
            .store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
}

/// Mints a self-signed localhost cert (SANs: localhost + 127.0.0.1) and writes the
/// PEM pair under a unique temp dir; returns (cert_path, key_path, cert_pem).
pub(super) fn mint_localhost_cert(tag: &str) -> (std::path::PathBuf, std::path::PathBuf, String) {
    let ck = rcgen::generate_simple_self_signed(vec![
        "localhost".to_string(),
        "127.0.0.1".to_string(),
    ])
    .expect("mint cert");
    let dir = std::env::temp_dir().join(format!("app-tls-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("mk temp dir");
    let cert_path = dir.join("cert.pem");
    let key_path = dir.join("key.pem");
    let cert_pem = ck.cert.pem();
    std::fs::write(&cert_path, &cert_pem).expect("write cert");
    std::fs::write(&key_path, ck.key_pair.serialize_pem()).expect("write key");
    (cert_path, key_path, cert_pem)
}

/// A reqwest client that trusts ONLY the freshly minted test cert.
pub(super) fn tls_client(cert_pem: &str) -> reqwest::Client {
    let ca = reqwest::Certificate::from_pem(cert_pem.as_bytes()).expect("parse test ca");
    reqwest::Client::builder()
        .add_root_certificate(ca)
        .build()
        .expect("build client")
}

/// Picks an OS-assigned free port (bind :0, read, drop — fine for a local test).
pub(super) fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .expect("probe port")
        .local_addr()
        .expect("local addr")
        .port()
}

/// Polls `url` over the trusted-TLS client until the server answers (bounded).
pub(super) async fn get_when_up(client: &reqwest::Client, url: &str) -> reqwest::Response {
    for _ in 0..100 {
        match client.get(url).send().await {
            Ok(resp) => return resp,
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(100)).await,
        }
    }
    panic!("server never came up at {url}");
}

/// A test module that mounts a slow route (`/slow`, sleeps `slow_ms`) and an instant
/// one (`/fast`) — enough to prove the timeout layer trips the slow leg and leaves the
/// fast leg untouched.
pub(super) struct SlowRoutes {
    pub(super) slow_ms: u64,
}

#[async_trait::async_trait]
impl Module for SlowRoutes {
    fn name(&self) -> &str {
        "slowroutes"
    }

    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
        let slow_ms = self.slow_ms;
        let router = axum::Router::new()
            .route(
                "/slow",
                get(move || async move {
                    tokio::time::sleep(std::time::Duration::from_millis(slow_ms)).await;
                    "slow"
                }),
            )
            .route("/fast", get(|| async { "fast" }));
        ctx.mount(router);
        Ok(())
    }
}

/// A minimal `#[http]` op manifest for a single method — only the fields the aggregation
/// assertion reads matter; the rest are filler.
pub(super) fn describe_op(method: &str) -> opsapi::OpManifest {
    opsapi::OpManifest {
        method: method.into(),
        verb: "GET".into(),
        path: format!("/{method}"),
        auth: opsapi::AuthReq::None,
        success: 200,
        retry_mode: opsapi::RetryMode::Never,
        args: Vec::new(),
    }
}

/// A probe module: registers an invalidation callback with a deliberately SLOW
/// first refresh (2s — under the old `plane.start()`-first order delivery would
/// race ahead of it) plus a durable subscription whose handler records how many
/// refreshes had completed at delivery time; `start` emits the probe event.
pub(super) struct OrderProbe {
    pub(super) topic: &'static str,
    pub(super) sub_id: &'static str,
    pub(super) channel: &'static str,
    pub(super) refreshes: std::sync::Arc<std::sync::atomic::AtomicU32>,
    /// Refresh count observed by the durable handler; -1 = not delivered yet.
    pub(super) refreshes_at_delivery: std::sync::Arc<std::sync::atomic::AtomicI32>,
}

#[async_trait::async_trait]
impl Module for OrderProbe {
    fn name(&self) -> &str {
        "orderprobe"
    }

    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
        use std::sync::atomic::Ordering;
        let refreshes = self.refreshes.clone();
        ctx.invalidation().register(self.channel, "orderprobe", move || {
            let refreshes = refreshes.clone();
            async move {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                refreshes.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        });

        let et = bus::define::<serde_json::Value>(
            self.topic,
            1,
            bus::HistoryPolicy::MinRetention { days: 7 },
        );
        let refreshes = self.refreshes.clone();
        let at_delivery = self.refreshes_at_delivery.clone();
        ctx.bus().on_tx(
            bus::SubscriptionSpec {
                id: self.sub_id,
                start: bus::StartPosition::Genesis,
            },
            &et,
            move |_delivery, _v: serde_json::Value| {
                let refreshes = refreshes.clone();
                let at_delivery = at_delivery.clone();
                Box::pin(async move {
                    at_delivery
                        .store(refreshes.load(Ordering::SeqCst) as i32, Ordering::SeqCst);
                    Ok(())
                })
            },
        );
        Ok(())
    }

    async fn start(&self, ctx: &Context) -> anyhow::Result<()> {
        // Module start runs BEFORE both planes start: the probe event is already
        // in the log when the first delivery pass begins.
        let pool = ctx.db().expect("db-backed test").clone();
        let et = bus::define::<serde_json::Value>(
            self.topic,
            1,
            bus::HistoryPolicy::MinRetention { days: 7 },
        );
        let mut tx = pool.begin().await?;
        ctx.bus()
            .emit_tx(
                bus::AnyTx::new(&mut *tx),
                &et,
                &serde_json::json!({ "probe": self.topic }),
            )
            .await?;
        tx.commit().await?;
        Ok(())
    }
}

/// Mounts a WebSocket echo route and a slow plain route on ONE router, so the upgraded
/// socket and an ordinary request meet the SAME layer stack in the same process.
pub(super) struct UpgradeAndSlowRoutes {
    pub(super) slow_ms: u64,
}

#[async_trait::async_trait]
impl Module for UpgradeAndSlowRoutes {
    fn name(&self) -> &str {
        "upgradeandslowroutes"
    }

    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
        use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};

        let slow_ms = self.slow_ms;
        let router = axum::Router::new()
            .route(
                "/ws-echo",
                get(|ws: WebSocketUpgrade| async move {
                    ws.on_upgrade(|mut socket: WebSocket| async move {
                        while let Some(Ok(msg)) = socket.recv().await {
                            if let Message::Text(text) = msg {
                                if socket.send(Message::Text(text)).await.is_err() {
                                    break;
                                }
                            }
                        }
                    })
                }),
            )
            .route(
                "/plain-slow",
                get(move || async move {
                    tokio::time::sleep(std::time::Duration::from_millis(slow_ms)).await;
                    "slow"
                }),
            );
        ctx.mount(router);
        Ok(())
    }
}

/// Round-trips one text frame, bounded by a hang guard with generous headroom (the
/// assertion is correctness — the echo comes back — never latency).
pub(super) async fn ws_echo_roundtrip(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    payload: &str,
) {
    use futures::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    ws.send(Message::Text(payload.to_string()))
        .await
        .unwrap_or_else(|e| panic!("send {payload:?} on the upgraded socket: {e}"));
    let frame = match tokio::time::timeout(std::time::Duration::from_secs(10), ws.next()).await {
        Ok(frame) => frame,
        Err(_) => panic!("no echo of {payload:?} within the hang guard"),
    };
    let echoed = match frame {
        Some(Ok(msg)) => msg,
        Some(Err(e)) => panic!("socket errored before echoing {payload:?}: {e}"),
        None => panic!("socket closed before echoing {payload:?}"),
    };
    assert_eq!(echoed, Message::Text(payload.to_string()));
}

pub(super) const CP_FIXTURE_MODULE: &str = "appcpfixture";

pub(super) fn cp_fixture_manifest() -> controlplane::Manifest {
    controlplane::Manifest { module: CP_FIXTURE_MODULE.into(), writes: true, ..controlplane::Manifest::default() }
}

/// A provider whose only answer that matters is its manifest.
pub(super) struct CpFixtureProvider;

#[async_trait::async_trait]
impl controlplane::Provider for CpFixtureProvider {
    fn manifest(&self) -> controlplane::Manifest {
        cp_fixture_manifest()
    }

    async fn panel(&self, _req: controlplane::PanelQuery) -> Result<controlplane::PanelBody, opsapi::Error> {
        Err(opsapi::Error::not_found("no panels"))
    }

    async fn search(
        &self,
        _req: controlplane::SearchQuery,
    ) -> Result<Vec<controlplane::SearchHit>, opsapi::Error> {
        Ok(Vec::new())
    }

    async fn invoke(
        &self,
        _req: controlplane::InvokeCall,
    ) -> Result<controlplane::InvokeOutcome, opsapi::Error> {
        Err(opsapi::Error::not_found("no actions"))
    }
}

/// A module that contributes [`CpFixtureProvider`] in `init`, as a real module does.
pub(super) struct ContributesCpProvider;

#[async_trait::async_trait]
impl Module for ContributesCpProvider {
    fn name(&self) -> &str {
        CP_FIXTURE_MODULE
    }

    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
        let provider: std::sync::Arc<dyn controlplane::Provider> = std::sync::Arc::new(CpFixtureProvider);
        ctx.contribute(controlplane::PROVIDER_SLOT, provider);
        Ok(())
    }
}

/// Picks an OS-assigned free UDP port for the edge listener (bind :0, read, drop).
pub(super) fn free_udp_port() -> u16 {
    std::net::UdpSocket::bind("127.0.0.1:0")
        .expect("probe udp port")
        .local_addr()
        .expect("local addr")
        .port()
}

/// Boots the real `run` with an edge server and `modules`, then asks its edge listener
/// for `cp.manifests` through the generated client, as a peer portal does.
pub(super) async fn manifests_served_by_run(modules: Vec<Box<dyn Module>>) -> Vec<controlplane::Manifest> {
    use controlplane::ControlPlane;

    let edge_port = free_udp_port();
    let mut cfg =
        Config::from_values(None, None, None, None, None, None, None, None, None, None).without_db();
    cfg.listen_addr = format!("127.0.0.1:{}", free_port());
    cfg.edge_addr = format!("127.0.0.1:{edge_port}");
    let edge_server = Some(std::sync::Arc::new(std::sync::Mutex::new(edge::Server::new())));

    // Driven via `select!` on this task, not `tokio::spawn` — see
    // `run_with_tls_files_serves_https` for why.
    tokio::select! {
        res = run(cfg, modules, edge_server, None) => panic!("server exited early: {res:?}"),
        manifests = async {
            let ca = edge::shared_dev_ca().expect("shared dev CA");
            let addr: std::net::SocketAddr = format!("127.0.0.1:{edge_port}").parse().expect("edge addr");
            for _ in 0..100 {
                if let Ok(client) = edge::Client::dial(addr, &ca).await {
                    let face = controlplanerpc::control_plane_rpc::Client::new(std::sync::Arc::new(client));
                    return face.manifests().await.expect("cp.manifests");
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            panic!("the edge listener never came up at {addr}");
        } => manifests,
    }
}

pub(super) struct PipeProbe {
    pub(super) answer: std::sync::Arc<std::sync::atomic::AtomicI32>,
}

#[async_trait::async_trait]
impl Module for PipeProbe {
    fn name(&self) -> &str {
        "pipeprobe"
    }

    fn init(&self, _ctx: &Context) -> anyhow::Result<()> {
        Ok(())
    }

    async fn start(&self, ctx: &Context) -> anyhow::Result<()> {
        let pipe = ctx.pipe().expect("a DB-backed process carries a pipe");
        let row = pipe.query_one("SELECT 41::int4 + 1", &[]).await?;
        self.answer.store(row.get(0), std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
}
