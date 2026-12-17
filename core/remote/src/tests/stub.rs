use super::super::*;
use super::support::*;

// ---- The injected-factory swap: register runs every factory --------------
//
// `remote` is generic and imports no `api/` crate, so these tests use LOCAL fake
// factories rather than the real `<name>rpc::remote_factories()` (whose correctness
// is covered by the glue crates + split-proof). A fake factory provides a fake
// capability under a registry key and bumps a shared counter, so we can assert both
// that `register` invoked EVERY factory and that the swap reached the registry.

/// The stub applies EVERY injected factory in `register` (topology-blind, no dial):
/// both factories run (the counter reaches 2) and the capability one lands in the
/// registry under its key — exactly what a real provider swap does.
#[test]
fn stub_runs_every_injected_factory() {
    let ctx = Context::new(); // DB-less: register only touches the registry
    let hits = Arc::new(AtomicUsize::new(0));

    let h1 = hits.clone();
    let h2 = hits.clone();
    let factories: Vec<RemoteFactory> = vec![
        Box::new(move |ctx: &Context, _caller| {
            h1.fetch_add(1, Ordering::SeqCst);
            let cap: Arc<dyn FakeCap> = Arc::new(FakeImpl);
            ctx.registry().provide::<dyn FakeCap>(registry::key("fake", "cap"), cap);
        }),
        Box::new(move |_ctx: &Context, _caller| {
            h2.fetch_add(1, Ordering::SeqCst);
        }),
    ];

    let stub = Stub::new("fake", "127.0.0.1:9000", factories);
    assert_eq!(stub.name(), "fake", "name is the PROVIDER name for validate_requires");
    assert!(stub.requires().is_empty());
    stub.register(&ctx).unwrap();

    assert_eq!(
        hits.load(Ordering::SeqCst),
        2,
        "register must run every injected factory"
    );
    assert!(
        ctx.registry()
            .try_require::<dyn FakeCap>(&registry::key("fake", "cap"))
            .is_some(),
        "the capability factory's provide must reach the registry"
    );
}

/// A stub with ZERO factories via `Stub::new` is a wiring bug (nothing to provide):
/// `register` fails loudly rather than registering an inert module — preserving the fail-loud
/// guarantee the old per-provider `match`'s unknown-provider arm gave. (The INTENTIONAL
/// peer-only case has its own constructor — see `describe_peer_stub_registers_and_lands_in_peer_slot`.)
#[test]
fn stub_with_no_factories_fails_loud() {
    let ctx = Context::new();
    let stub = Stub::new("fake", "127.0.0.1:9000", Vec::new());
    let err = stub.register(&ctx).unwrap_err();
    assert!(err.to_string().contains("zero factories"), "{err}");
}

/// The D2 peer-only stub (`Stub::describe_peer`): `register` SUCCEEDS with zero factories
/// (it is NOT the accidental-empty wiring bug — it provides nothing by design), and `init`
/// STILL contributes the peer address to `PEER_SLOT` so a describe-driven gateway iterates it
/// and fetches this peer's `__describe`. This is the at-risk path the D2 in-process tests
/// missed: the previous `Stub::new(p, a, vec![])` wiring bailed at `register`, so gateway-svc
/// never reached `init` and never landed its `PEER_SLOT` entries — a real boot failure.
#[test]
fn describe_peer_stub_registers_and_lands_in_peer_slot() {
    let ctx = Context::new();
    let stub = Stub::describe_peer("characters", "127.0.0.1:9000");
    assert_eq!(stub.name(), "characters", "name is the provider name");
    // register: no bail (peer-only), and it provides nothing.
    stub.register(&ctx)
        .expect("a peer-only stub's register must succeed with zero factories");
    // init: the PEER_SLOT contribution still happens — the whole reason the stub exists.
    stub.init(&ctx).expect("peer-only init");
    let peers: Vec<opsapi::PeerAddr> = ctx.contributions(opsapi::PEER_SLOT);
    let found = peers
        .iter()
        .find(|p| p.provider == "characters")
        .expect("a peer-only stub must still contribute its PeerAddr to PEER_SLOT");
    assert_eq!(found.addrs, vec!["127.0.0.1:9000".to_string()]);
}

// ---- The optional stub: PEER_SLOT, no readiness check -----------------------

/// `Stub::optional` contributes its `PEER_SLOT` entry and NO readiness check, in both
/// backings, and a single optional stub's `start` arms no probe task. Reverting the
/// `optional` check in `init` makes the readiness count 1 and fails this test.
#[tokio::test]
async fn optional_stub_contributes_peer_slot_and_no_readiness_check() {
    let single = Stub::optional("fake", "127.0.0.1:9000", vec![Box::new(|_ctx, _caller| {})]);
    let pooled = Stub::optional(
        "fake",
        PeerSource::pooled(vec!["127.0.0.1:9000".to_string()], list_of(&["127.0.0.1:9000"])),
        vec![Box::new(|_ctx, _caller| {})],
    );
    for stub in [&single, &pooled] {
        let ctx = Context::new();
        stub.register(&ctx).expect("an optional stub with factories registers");
        stub.init(&ctx).expect("optional init");
        let peers: Vec<opsapi::PeerAddr> = ctx.contributions(opsapi::PEER_SLOT);
        let found = peers
            .iter()
            .find(|p| p.provider == "fake")
            .expect("an optional stub still contributes its PeerAddr to PEER_SLOT");
        assert_eq!(found.addrs, vec!["127.0.0.1:9000".to_string()]);
        assert_eq!(
            stub_ready_checks(&ctx, "fake"),
            0,
            "an optional stub adds no readiness check"
        );
    }

    let ctx = Context::new();
    single.start(&ctx).await.expect("optional start");
    let Backing::Single(s) = &single.backing else {
        panic!("a fixed addr builds a single stub")
    };
    assert!(
        s.probe_task.lock().unwrap().is_none(),
        "an optional single stub must not arm a probe nothing reads"
    );
    single.stop(&ctx).await.expect("optional stop");
}

/// `Stub::new` still contributes both the `PEER_SLOT` entry and the `stub:<provider>`
/// readiness check, in both backings: the optional flag defaults off.
#[test]
fn new_stub_still_contributes_peer_slot_and_readiness_check() {
    let single = Stub::new("fake", "127.0.0.1:9000", vec![Box::new(|_ctx, _caller| {})]);
    let pooled = Stub::new(
        "fake",
        PeerSource::pooled(vec!["127.0.0.1:9000".to_string()], list_of(&["127.0.0.1:9000"])),
        vec![Box::new(|_ctx, _caller| {})],
    );
    for stub in [&single, &pooled] {
        let ctx = Context::new();
        stub.init(&ctx).unwrap();
        let peers: Vec<opsapi::PeerAddr> = ctx.contributions(opsapi::PEER_SLOT);
        assert!(
            peers.iter().any(|p| p.provider == "fake"),
            "Stub::new contributes PEER_SLOT"
        );
        assert_eq!(
            stub_ready_checks(&ctx, "fake"),
            1,
            "Stub::new contributes one readiness check"
        );
    }
}

/// `Stub::optional` keeps `Stub::new`'s zero-factory `register` bail.
#[test]
fn optional_stub_with_no_factories_fails_loud() {
    let ctx = Context::new();
    let stub = Stub::optional("fake", "127.0.0.1:9000", Vec::new());
    let err = stub.register(&ctx).unwrap_err();
    assert!(err.to_string().contains("zero factories"), "{err}");
}

/// A call through an optional stub's caller to a dead peer answers `Unavailable` over
/// the real edge dialer (bounded by the edge's own dial deadline), not a panic or a hang.
#[tokio::test]
async fn optional_stub_call_to_dead_peer_is_unavailable() {
    // A port bound and released: nothing listens on it.
    let dead = std::net::UdpSocket::bind("127.0.0.1:0")
        .expect("bind")
        .local_addr()
        .unwrap();
    let captured: Arc<StdMutex<Option<Arc<dyn Caller>>>> = Arc::new(StdMutex::new(None));
    let cap = captured.clone();
    let stub = Stub::optional(
        "fake",
        dead.to_string(),
        vec![Box::new(move |_ctx: &Context, caller| {
            *cap.lock().unwrap() = Some(caller);
        })],
    );
    let ctx = Context::new();
    stub.register(&ctx).unwrap();
    stub.init(&ctx).unwrap();
    let caller = captured.lock().unwrap().clone().expect("the factory got the caller");
    let out = tokio::time::timeout(
        Duration::from_secs(20),
        caller.call("fake.op", None, b"{}", RetryMode::Never),
    )
    .await
    .expect("a dead peer must fail the call within the edge dial deadline");
    let err = out.expect_err("a dead peer cannot answer");
    assert_eq!(err.status, opsapi::Status::Unavailable, "{err}");
}
