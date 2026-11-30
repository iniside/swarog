//! accounts-svc's composition: the authz peer is a soft dependency.

use lifecycle::{Context, ProcessWiring};

/// accounts-svc composes an authz stub at the wired address that fills the authz query
/// accounts' `init` looks up, and contributes NO `stub:authz` readiness check, so authz-svc
/// down leaves accounts-svc ready. A `Stub::new` there adds the check and fails this test;
/// no stub leaves no `authz` module and fails it too.
#[tokio::test]
async fn authz_is_an_optional_stub_at_the_wired_address() {
    let wiring = ProcessWiring::new().with_peer("authz", "127.0.0.1:7018");
    let modules = crate::modules(&wiring);
    let stub = modules
        .iter()
        .find(|m| m.name() == "authz")
        .expect("accounts-svc composes an authz stub");
    let ctx = Context::new();
    stub.register(&ctx).expect("the authz stub registers");
    stub.init(&ctx).expect("the authz stub inits");

    assert!(
        ctx.registry()
            .try_require::<dyn authzapi::AuthzQuery>(authzapi::authz_query_rpc::REGISTRY_KEY)
            .is_some(),
        "the stub provides the authz query accounts looks up"
    );
    let peers: Vec<opsapi::PeerAddr> = ctx.contributions(opsapi::PEER_SLOT);
    let authz = peers
        .iter()
        .find(|p| p.provider == "authz")
        .expect("the stub contributes authz's address to PEER_SLOT");
    assert_eq!(authz.addrs, vec!["127.0.0.1:7018".to_string()]);
    let checks: Vec<String> = ctx
        .contributions::<httpmw::ReadyCheck>(httpmw::READINESS_SLOT)
        .iter()
        .map(|c| c.name().to_string())
        .collect();
    assert!(
        !checks.iter().any(|name| name == "stub:authz"),
        "authz down must not turn accounts-svc's /readyz red: {checks:?}"
    );
}
