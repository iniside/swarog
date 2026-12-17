//! The bridge's client against the fake loreserver on loopback: partition metadata, bearer and
//! deadline on each call, malformed ids skipped, one renewal on `UNAUTHENTICATED`, a Subscribe
//! stream without a deadline, and TLS trusting exactly the configured CA; the provider's writes,
//! `ServerInfo` without a token, a refusal shared by every client on one token cache, and the
//! HTTP health check.

use super::bridge_config::{bridge_vars, config_of, config_trusting_of, test_ca, TempFile, TestCa};
use super::fake_lore::{wire_branch, wire_lock, FakeLore};
use super::token_cache::{token, Mint};
use super::*;
use crate::bridge::{BridgeConfig, CA_FILE_VAR, HTTP_URL_VAR};
use crate::client::{health, Answered, LoreClient, NewRepository, HEALTH_DEADLINE};
use crate::reconcile::{Branch, Lock, LoreReads, READ_DEADLINE};
use crate::token::is_setup_error;
use crate::token::TokenCache;
use lore_wire::lore::notification::{event, BranchCreated as WireBranchCreated, Event};
use lore_wire::urc::lock::Resource;
use lore_wire::urc::rpc::{HostInfo, ServerInfoResponse};
use std::sync::atomic::AtomicUsize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const REPO: RepositoryId = [7; 16];
const MAIN: [u8; 16] = [1; 16];
const DEV: [u8; 16] = [2; 16];

fn http_config(addr: std::net::SocketAddr) -> BridgeConfig {
    config_of(&bridge_vars(&format!("http://{addr}"))).unwrap().unwrap()
}

fn client(config: &BridgeConfig, mint: Arc<Mint>) -> LoreClient {
    LoreClient::new(config, Arc::new(TokenCache::new(mint, config))).unwrap()
}

/// A `grpc-timeout` value as a duration (gRPC over HTTP/2: digits and one unit letter).
pub(super) fn grpc_timeout(value: &str) -> Duration {
    let (digits, unit) = value.split_at(value.len() - 1);
    let n: u64 = digits.parse().unwrap();
    match unit {
        "H" => Duration::from_secs(n * 3600),
        "M" => Duration::from_secs(n * 60),
        "S" => Duration::from_secs(n),
        "m" => Duration::from_millis(n),
        "u" => Duration::from_micros(n),
        "n" => Duration::from_nanos(n),
        other => panic!("unknown grpc-timeout unit {other:?}"),
    }
}

#[tokio::test]
async fn the_reads_carry_partition_bearer_and_deadline() {
    let fake = FakeLore::default();
    {
        let mut state = fake.state.lock().unwrap();
        state.branches = vec![
            wire_branch(&MAIN, "main", b"head-a"),
            wire_branch(&DEV, "dev", b"head-b"),
        ];
        state.locks = vec![wire_lock(&MAIN, b"hash", "Content/Map.umap", "ana")];
        let at = state.locks[0].locked_at.get_or_insert_with(Default::default);
        (at.seconds, at.nanos) = (1_700_000_000, 123_456_789);
        state.accept = Some("t1".into());
        // dev forked from main's "fork": stack[0] is its immediate parent, the root last.
        let dev = state
            .branches
            .iter_mut()
            .find_map(|item| item.branch.as_mut().filter(|b| b.id[..] == DEV))
            .unwrap();
        dev.stack = ["fork", "root"]
            .map(|signature| lore_wire::lore::model::v1::BranchPoint {
                branch_id: tonic::codegen::Bytes::copy_from_slice(&MAIN),
                revision_signature: tonic::codegen::Bytes::copy_from_slice(signature.as_bytes()),
            })
            .to_vec();
    }
    let addr = fake.serve(None).await;
    let lore = client(&http_config(addr), Mint::answering(vec![token("t1")]));

    let branches = lore.branches(&REPO).await.unwrap();
    assert_eq!(
        branches,
        vec![
            Branch {
                id: MAIN.to_vec(),
                name: "main".into(),
                head: b"head-a".to_vec(),
                fork_point: None
            },
            Branch {
                id: DEV.to_vec(),
                name: "dev".into(),
                head: b"head-b".to_vec(),
                fork_point: Some(b"fork".to_vec())
            },
        ]
    );
    let locks = lore.locks(&REPO).await.unwrap();
    assert_eq!(
        locks,
        vec![Lock {
            branch: MAIN.to_vec(),
            hash: b"hash".to_vec(),
            path: "Content/Map.umap".into(),
            owner: "ana".into(),
            locked_at: Some(1_700_000_000_123_456),
        }]
    );
    let seen = fake.seen();
    assert_eq!(
        seen.iter().map(|s| s.method).collect::<Vec<_>>(),
        vec!["BranchList", "Query"]
    );
    for call in seen {
        assert_eq!(call.partition.as_deref(), Some(&REPO[..]), "{}", call.method);
        assert_eq!(call.bearer.as_deref(), Some("Bearer t1"), "{}", call.method);
        assert_eq!(
            call.scheme.as_deref(),
            Some("http"),
            "{}: a plain call names http as its scheme",
            call.method
        );
        let timeout = call
            .timeout
            .unwrap_or_else(|| panic!("{} carries no grpc-timeout", call.method));
        assert_eq!(grpc_timeout(&timeout), READ_DEADLINE, "{}", call.method);
    }
}

#[tokio::test]
async fn ids_that_are_not_16_bytes_are_skipped() {
    let fake = FakeLore::default();
    {
        let mut state = fake.state.lock().unwrap();
        state.branches = vec![
            wire_branch(&[1; 15], "short", b"h"),
            wire_branch(&[3; 17], "long", b"h"),
            wire_branch(&MAIN, "main", b"head-a"),
            lore_wire::lore::revision::v1::BranchListResponse { branch: None },
        ];
        state.locks = vec![
            wire_lock(&[2; 3], b"hash", "a.txt", "ana"),
            wire_lock(&[4; 17], b"hash", "c.txt", "cy"),
            lore_wire::urc::lock::Lock {
                resource: None,
                owner: "ana".into(),
                locked_at: None,
            },
            wire_lock(&DEV, b"hash", "b.txt", "bo"),
        ];
    }
    let addr = fake.serve(None).await;
    let lore = client(&http_config(addr), Mint::answering(vec![token("t1")]));
    assert_eq!(
        lore.branches(&REPO).await.unwrap(),
        vec![Branch {
            id: MAIN.to_vec(),
            name: "main".into(),
            head: b"head-a".to_vec(),
            fork_point: None
        }]
    );
    assert_eq!(
        lore.locks(&REPO).await.unwrap(),
        vec![Lock {
            branch: DEV.to_vec(),
            hash: b"hash".to_vec(),
            path: "b.txt".into(),
            owner: "bo".into(),
            locked_at: None
        }]
    );
}

#[tokio::test]
async fn an_unauthenticated_answer_renews_the_token_once() {
    let fake = FakeLore::default();
    fake.state.lock().unwrap().accept = Some("t2".into());
    let addr = fake.serve(None).await;
    let config = http_config(addr);
    let mint = Mint::answering(vec![token("t1"), token("t2")]);
    let lore = client(&config, mint.clone());
    assert!(lore.branches(&REPO).await.unwrap().is_empty());
    assert_eq!(mint.calls(), 2);
    let bearers: Vec<_> = fake.seen().into_iter().map(|s| s.bearer.unwrap()).collect();
    assert_eq!(bearers, vec!["Bearer t1", "Bearer t2"]);

    // A token loreserver refuses again after the renewal fails the call; no third mint.
    fake.state.lock().unwrap().accept = Some("never".into());
    let mint = Mint::answering(vec![token("t3"), token("t4")]);
    let lore = client(&config, mint.clone());
    let e = lore.locks(&REPO).await.expect_err("a refused renewal fails the call");
    assert!(e.to_string().contains("Unauthenticated"), "{e}");
    assert_eq!(mint.calls(), 2);
    // A setup error until the sweep period passed: the next call asks neither the mint nor loreserver.
    let calls = fake.seen().len();
    let e = lore
        .branches(&REPO)
        .await
        .expect_err("the refused token's cool-down fails the call");
    assert!(e.to_string().contains("refused a fresh service token"), "{e}");
    assert_eq!(mint.calls(), 2, "no mint within the cool-down");
    assert_eq!(fake.seen().len(), calls, "no call within the cool-down");
}

#[tokio::test]
async fn a_read_past_its_deadline_fails() {
    let fake = FakeLore::default();
    fake.state.lock().unwrap().stall = true;
    let addr = fake.serve(None).await;
    let config = http_config(addr);
    let tokens = Arc::new(TokenCache::new(Mint::answering(vec![token("t1")]), &config));
    let lore =
        LoreClient::with_deadline(&config, tokens, Duration::from_millis(200), Duration::from_millis(200)).unwrap();
    let e = lore.branches(&REPO).await.expect_err("a stalled BranchList fails");
    // The client's own timeout and tonic's grpc-timeout share the deadline; either may end it.
    let shown = e.to_string();
    assert!(
        shown.contains("BranchList past its deadline")
            || shown.contains("BranchList: Cancelled")
            || shown.contains("BranchList: DeadlineExceeded"),
        "{shown}"
    );
}

/// A guard over a call that must end by itself: a hang fails the test instead of the run.
async fn ends<T>(call: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), call)
        .await
        .expect("the call never ended")
}

#[tokio::test(start_paused = true)]
async fn a_mint_past_the_deadline_fails_the_call() {
    let config = http_config("127.0.0.1:1".parse().unwrap());
    let mint = Mint::stalled();
    let tokens = Arc::new(TokenCache::new(mint.clone(), &config));
    let lore =
        LoreClient::with_deadline(&config, tokens, Duration::from_millis(200), Duration::from_millis(200)).unwrap();
    let e = ends(lore.branches(&REPO))
        .await
        .expect_err("a stalled mint fails the call");
    assert_eq!(e.to_string(), "lorehub: BranchList past its deadline");
    assert_eq!(mint.calls(), 1);
}

#[tokio::test]
async fn a_subscribe_past_the_deadline_fails() {
    let fake = FakeLore::default();
    fake.state.lock().unwrap().stall_subscribe = true;
    let addr = fake.serve(None).await;
    let config = http_config(addr);
    let tokens = Arc::new(TokenCache::new(Mint::answering(vec![token("t1")]), &config));
    // The connect bound outlasts the deadline, so a slow loopback connect cannot end the call first.
    let lore = LoreClient::with_deadline(&config, tokens, Duration::from_millis(500), Duration::from_secs(10)).unwrap();
    // The fake never answers, so the deadline is the only way the call ends.
    let e = ends(lore.subscribe(&REPO))
        .await
        .expect_err("a stalled Subscribe fails");
    assert_eq!(e.to_string(), "lorehub: Subscribe past its deadline");
}

#[tokio::test]
async fn subscribe_streams_events_with_no_deadline() {
    let fake = FakeLore::default();
    let addr = fake.serve(None).await;
    let lore = client(&http_config(addr), Mint::answering(vec![token("t1")]));
    let mut stream = lore.subscribe(&REPO).await.unwrap();
    let seen = fake.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].method, "Subscribe");
    assert_eq!(seen[0].partition.as_deref(), Some(&REPO[..]));
    assert_eq!(seen[0].bearer.as_deref(), Some("Bearer t1"));
    assert_eq!(seen[0].timeout, None, "a grpc-timeout would end the stream");
    assert_eq!(fake.state.lock().unwrap().subscribed, vec![REPO.to_vec()]);

    let sent = Event {
        id: "e1".into(),
        repository: REPO.to_vec().into(),
        event: Some(event::Event::BranchCreated(WireBranchCreated {
            branch: MAIN.to_vec().into(),
        })),
        ..Default::default()
    };
    fake.publish(sent.clone());
    let got = tokio::time::timeout(Duration::from_secs(10), stream.message())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got, Some(sent));
}

/// A server config for `127.0.0.1` whose leaf `ca` signed.
fn server_tls(ca: &TestCa) -> Arc<rustls::ServerConfig> {
    let key = rcgen::KeyPair::generate().unwrap();
    let mut params = rcgen::CertificateParams::new(vec!["127.0.0.1".to_string()]).unwrap();
    params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    let leaf = params.signed_by(&key, &ca.cert, &ca.key).unwrap();
    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(key.serialize_der().into());
    let mut config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![leaf.der().clone()], key)
        .unwrap();
    config.alpn_protocols = vec![b"h2".to_vec()];
    Arc::new(config)
}

/// A bridge over https to `addr` trusting only `ca` through `LORE_GRPC_CA_FILE`.
fn https_config(addr: std::net::SocketAddr, ca: &TestCa, file: &str) -> (BridgeConfig, TempFile) {
    let file = TempFile::new(file, ca.cert.pem().as_bytes());
    let mut vars = bridge_vars(&format!("https://{addr}"));
    vars.push((CA_FILE_VAR, file.path().into()));
    (config_of(&vars).unwrap().unwrap(), file)
}

#[tokio::test]
async fn https_with_the_configured_ca_reads_lore() {
    let ca = test_ca("trusted");
    let fake = FakeLore::default();
    fake.state.lock().unwrap().branches = vec![wire_branch(&MAIN, "main", b"head-a")];
    let addr = fake.serve(Some(server_tls(&ca))).await;
    let (config, _file) = https_config(addr, &ca, "trusted-ca.pem");
    let lore = client(&config, Mint::answering(vec![token("t1")]));
    assert_eq!(lore.branches(&REPO).await.unwrap().len(), 1);
    let seen = fake.seen();
    assert_eq!(seen[0].bearer.as_deref(), Some("Bearer t1"));
    assert_eq!(
        seen[0].scheme.as_deref(),
        Some("https"),
        "a TLS call names https as its scheme"
    );
}

#[tokio::test]
async fn https_refuses_a_server_another_ca_signed() {
    let trusted = test_ca("pinned");
    let other = test_ca("other");
    let fake = FakeLore::default();
    let addr = fake.serve(Some(server_tls(&other))).await;
    let (config, _file) = https_config(addr, &trusted, "pinned-ca.pem");
    let tokens = Arc::new(TokenCache::new(Mint::answering(vec![token("t1")]), &config));
    let lore = LoreClient::with_deadline(&config, tokens, Duration::from_secs(5), Duration::from_secs(5)).unwrap();
    let e = lore
        .branches(&REPO)
        .await
        .expect_err("a server outside the CA is refused");
    assert!(
        !e.to_string().contains("past its deadline"),
        "the handshake must fail, not time out: {e}"
    );
    assert!(
        e.to_string().contains("UnknownIssuer"),
        "the refusal names the unknown issuer: {e}"
    );
    assert!(fake.seen().is_empty(), "no call reached the server");
}

/// A stand-in for the OS trust store trusting only `ca`, counting each time the bridge asks for it.
fn system_trusting(
    ca: &TestCa,
    asked: Arc<AtomicUsize>,
) -> impl Fn(Arc<rustls::crypto::CryptoProvider>) -> anyhow::Result<Arc<dyn rustls::client::danger::ServerCertVerifier>>
{
    let mut roots = rustls::RootCertStore::empty();
    roots.add(ca.cert.der().clone()).unwrap();
    let roots = Arc::new(roots);
    move |provider| {
        asked.fetch_add(1, Ordering::SeqCst);
        let verifier = rustls::client::WebPkiServerVerifier::builder_with_provider(roots.clone(), provider).build()?;
        Ok(verifier)
    }
}

#[tokio::test]
async fn a_pinned_ca_never_falls_back_to_the_system_trust_store() {
    let pinned = test_ca("pinned-only");
    let system = test_ca("system");
    let fake = FakeLore::default();
    let addr = fake.serve(Some(server_tls(&system))).await;
    let file = TempFile::new("pinned-only-ca.pem", pinned.cert.pem().as_bytes());
    let mut vars = bridge_vars(&format!("https://{addr}"));
    vars.push((CA_FILE_VAR, file.path().into()));
    let asked = Arc::new(AtomicUsize::new(0));
    let config = config_trusting_of(&vars, &system_trusting(&system, asked.clone()))
        .unwrap()
        .unwrap();
    assert_eq!(
        asked.load(Ordering::SeqCst),
        0,
        "a pinned CA never asks for the system trust store"
    );
    let tokens = Arc::new(TokenCache::new(Mint::answering(vec![token("t1")]), &config));
    let lore = LoreClient::with_deadline(&config, tokens, Duration::from_secs(5), Duration::from_secs(5)).unwrap();
    // The system store trusts the server's CA; only the pinned CA counts, so the handshake fails.
    let e = lore
        .branches(&REPO)
        .await
        .expect_err("a server only the system store trusts is refused");
    assert!(
        !e.to_string().contains("past its deadline"),
        "the handshake must fail, not time out: {e}"
    );
    assert!(
        e.to_string().contains("UnknownIssuer"),
        "the refusal names the unknown issuer: {e}"
    );
    assert!(fake.seen().is_empty(), "no call reached the server");
}

#[tokio::test]
async fn without_a_ca_file_the_system_trust_store_decides() {
    let system = test_ca("system-decides");
    let fake = FakeLore::default();
    fake.state.lock().unwrap().branches = vec![wire_branch(&MAIN, "main", b"head-a")];
    let addr = fake.serve(Some(server_tls(&system))).await;
    let asked = Arc::new(AtomicUsize::new(0));
    let vars = bridge_vars(&format!("https://{addr}"));
    let config = config_trusting_of(&vars, &system_trusting(&system, asked.clone()))
        .unwrap()
        .unwrap();
    assert_eq!(
        asked.load(Ordering::SeqCst),
        1,
        "an https URL with no CA file asks the system trust store once"
    );
    let lore = client(&config, Mint::answering(vec![token("t1")]));
    assert_eq!(lore.branches(&REPO).await.unwrap().len(), 1);
    assert_eq!(fake.seen()[0].scheme.as_deref(), Some("https"));
}

fn new_repository(name: &str) -> NewRepository {
    NewRepository {
        id: REPO,
        name: name.into(),
        description: "the game".into(),
        default_branch_id: MAIN,
        default_branch_name: "main".into(),
    }
}

#[tokio::test]
async fn the_writes_carry_bearer_partition_and_deadline() {
    let fake = FakeLore::default();
    fake.state.lock().unwrap().accept = Some("t1".into());
    let addr = fake.serve(None).await;
    let lore = client(&http_config(addr), Mint::answering(vec![token("t1")]));

    lore.unlock(&REPO, &MAIN, b"hash", "Content/Map.umap").await.unwrap();
    lore.protect(&REPO, &DEV, true).await.unwrap();
    lore.protect(&REPO, &DEV, false).await.unwrap();
    lore.create_repository(&new_repository("games/new")).await.unwrap();
    lore.delete_repository(&REPO).await.unwrap();

    let seen = fake.seen();
    let methods: Vec<_> = seen.iter().map(|s| s.method).collect();
    assert_eq!(
        methods,
        [
            "Unlock",
            "BranchProtect",
            "BranchUnprotect",
            "RepositoryCreate",
            "RepositoryDelete"
        ]
    );
    for call in &seen {
        assert_eq!(call.bearer.as_deref(), Some("Bearer t1"), "{}", call.method);
        let timeout = call
            .timeout
            .as_deref()
            .unwrap_or_else(|| panic!("{} carries no grpc-timeout", call.method));
        assert_eq!(grpc_timeout(timeout), READ_DEADLINE, "{}", call.method);
        // RepositoryCreate names no partition: the repository does not exist yet.
        let partition = (call.method != "RepositoryCreate").then_some(&REPO[..]);
        assert_eq!(call.partition.as_deref(), partition, "{}", call.method);
    }
    let state = fake.state.lock().unwrap();
    let resource = Resource {
        branch: MAIN.to_vec().into(),
        hash: b"hash".to_vec().into(),
        description: "Content/Map.umap".into(),
    };
    assert_eq!(
        state.unlocked,
        vec![vec![resource]],
        "the resource as the lock Query answered it"
    );
    assert_eq!(state.protected, vec![(DEV.to_vec(), true), (DEV.to_vec(), false)]);
    assert_eq!(state.created.len(), 1);
    let created = &state.created[0];
    assert_eq!(created.id.as_ref(), &REPO[..]);
    assert_eq!(created.name, "games/new");
    assert_eq!(created.description, "the game");
    assert_eq!(created.default_branch_id.as_ref(), &MAIN[..]);
    assert_eq!(created.default_branch_name, "main");
    assert_eq!(created.creator, None, "the creator is the bearer's client (D7)");
    assert_eq!(state.deleted, vec![REPO.to_vec()]);
}

#[tokio::test]
async fn a_name_clash_keeps_its_code() {
    let fake = FakeLore::default();
    fake.state.lock().unwrap().taken = vec!["games/taken".into()];
    let addr = fake.serve(None).await;
    let lore = client(&http_config(addr), Mint::answering(vec![token("t1")]));
    let e = lore
        .create_repository(&new_repository("games/taken"))
        .await
        .expect_err("the name is taken");
    let answered = e
        .downcast_ref::<Answered>()
        .unwrap_or_else(|| panic!("an Answered error: {e:#}"));
    assert_eq!(answered.code, Code::AlreadyExists);
    assert!(
        e.to_string().starts_with("lorehub: RepositoryCreate: AlreadyExists"),
        "{e}"
    );
    assert!(fake.state.lock().unwrap().created.is_empty());
}

#[tokio::test]
async fn a_write_with_a_refused_token_is_a_setup_error() {
    let fake = FakeLore::default();
    fake.state.lock().unwrap().accept = Some("never".into());
    let addr = fake.serve(None).await;
    let mint = Mint::answering(vec![token("t1"), token("t2")]);
    let lore = client(&http_config(addr), mint.clone());
    let e = lore
        .protect(&REPO, &MAIN, true)
        .await
        .expect_err("loreserver refuses the renewed token too");
    assert!(is_setup_error(&e), "{e:#}");
    assert_eq!(mint.calls(), 2, "one renewal");
    assert!(fake.state.lock().unwrap().protected.is_empty());
}

#[tokio::test]
async fn server_info_sends_no_token_and_no_partition() {
    let fake = FakeLore::default();
    let info = ServerInfoResponse {
        version: "0.14.0".into(),
        features: vec!["locks".into()],
        settings: [("store".to_string(), "fs".to_string())].into(),
        host: Some(HostInfo {
            arch: "x86_64".into(),
            hostname: "lore-1".into(),
            ..Default::default()
        }),
    };
    {
        let mut state = fake.state.lock().unwrap();
        state.info = info.clone();
        state.accept = Some("t1".into());
    }
    let addr = fake.serve(None).await;
    // A mint with no answer panics when asked: ServerInfo must not ask it.
    let lore = client(&http_config(addr), Mint::answering(Vec::new()));
    assert_eq!(lore.server_info().await.unwrap(), info);
    let seen = fake.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].method, "ServerInfo");
    assert_eq!(seen[0].bearer, None);
    assert_eq!(seen[0].partition, None);
    assert!(seen[0].timeout.is_some(), "ServerInfo has the deadline");
}

/// Two clients on one token cache, as the bridge's leader run and the admin provider hold it.
fn sharing(config: &BridgeConfig, mint: Arc<Mint>) -> (LoreClient, LoreClient) {
    let tokens = Arc::new(TokenCache::new(mint, config));
    (
        LoreClient::new(config, tokens.clone()).unwrap(),
        LoreClient::new(config, tokens).unwrap(),
    )
}

#[tokio::test]
async fn a_refusal_the_provider_meets_holds_for_the_bridge_and_the_reverse() {
    let fake = FakeLore::default();
    fake.state.lock().unwrap().accept = Some("never".into());
    let config = http_config(fake.serve(None).await);

    // The provider's write meets the refusal: the bridge's next read is a setup error at once.
    let mint = Mint::answering(vec![token("t1"), token("t2")]);
    let (bridge, provider) = sharing(&config, mint.clone());
    let e = provider
        .unlock(&REPO, &MAIN, b"hash", "a.txt")
        .await
        .expect_err("refused");
    assert!(is_setup_error(&e), "{e:#}");
    let calls = fake.seen().len();
    let e = bridge
        .branches(&REPO)
        .await
        .expect_err("the shared refusal answers the bridge");
    assert!(is_setup_error(&e), "{e:#}");
    assert!(e.to_string().contains("refused a fresh service token"), "{e}");
    assert_eq!(mint.calls(), 2, "the bridge does not mint within the cool-down");
    assert_eq!(fake.seen().len(), calls, "nor call loreserver");

    // The bridge's read meets it: the provider's write is answered the same way.
    let mint = Mint::answering(vec![token("t3"), token("t4")]);
    let (bridge, provider) = sharing(&config, mint.clone());
    let e = bridge.locks(&REPO).await.expect_err("refused");
    assert!(is_setup_error(&e), "{e:#}");
    let calls = fake.seen().len();
    let e = provider
        .create_repository(&new_repository("games/new"))
        .await
        .expect_err("the shared refusal answers the write");
    assert!(is_setup_error(&e), "{e:#}");
    assert_eq!(mint.calls(), 2);
    assert_eq!(fake.seen().len(), calls);
    assert!(fake.state.lock().unwrap().created.is_empty());
}

/// An HTTP/1.1 listener answering each connection's first request with `status`, sending the
/// request head it read to the returned channel; with `None` it reads and never answers.
pub(super) async fn http_listener(
    status: Option<&'static str>,
) -> (std::net::SocketAddr, tokio::sync::mpsc::UnboundedReceiver<String>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (heads, received) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let heads = heads.clone();
            tokio::spawn(async move {
                let mut head = Vec::new();
                let mut buf = [0u8; 1024];
                while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => head.extend_from_slice(&buf[..n]),
                    }
                }
                let _ = heads.send(String::from_utf8_lossy(&head).into_owned());
                match status {
                    Some(status) => {
                        let answer = format!("HTTP/1.1 {status}\r\ncontent-length: 0\r\n\r\n");
                        let _ = stream.write_all(answer.as_bytes()).await;
                    }
                    None => std::future::pending::<()>().await,
                }
            });
        }
    });
    (addr, received)
}

pub(super) fn health_target(addr: std::net::SocketAddr) -> crate::bridge::HealthTarget {
    let url = format!("http://{addr}");
    let env = env(&[(HTTP_URL_VAR, url.as_str())]);
    crate::bridge::health_target(&*env).unwrap().unwrap()
}

#[tokio::test]
async fn health_answers_the_status_of_get_health_check() {
    for (status, code) in [("200 OK", 200), ("503 Service Unavailable", 503)] {
        let (addr, mut heads) = http_listener(Some(status)).await;
        assert_eq!(ends(health(&health_target(addr))).await.unwrap(), code);
        let head = heads.recv().await.unwrap().to_ascii_lowercase();
        assert!(head.starts_with("get /health_check http/1.1\r\n"), "{head}");
        assert!(head.contains(&format!("host: {addr}\r\n")), "{head}");
        assert!(
            !head.contains("authorization"),
            "the health check sends no token: {head}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_health_check_that_never_answers_fails_at_its_deadline() {
    let (addr, _heads) = http_listener(None).await;
    let started = tokio::time::Instant::now();
    let e = ends(health(&health_target(addr))).await.expect_err("no answer");
    assert_eq!(e.to_string(), "lorehub: /health_check past its deadline");
    assert!(started.elapsed() >= HEALTH_DEADLINE);
}

#[tokio::test]
async fn a_health_check_with_nothing_listening_fails() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let e = ends(health(&health_target(addr))).await.expect_err("nothing listens");
    assert!(
        e.to_string()
            .starts_with(&format!("lorehub: /health_check at http://{addr}")),
        "{e}"
    );
}
