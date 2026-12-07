use super::super::*;
use super::support::*;

// ============================================================================
// Native TLS front (admin hardening Step 4): `Config::with_tls` plumbing + the
// files-mode TLS branch served for real — rcgen-minted localhost cert, reqwest
// (rustls/ring, the same provider stack) trusting it, and the SAME watch-signal
// graceful shutdown contract as the plain branch. ACME is not E2E-testable locally
// (needs a public domain); its config parsing is unit-tested in cmd/gateway-svc.
// ============================================================================

#[test]
fn with_tls_sets_the_front_and_default_is_off() {
    let cfg = Config::from_values(None, None, None, None, None, None, None, None, None, None);
    assert_eq!(cfg.tls, TlsFronts::default(), "TLS is opt-in; every existing process stays plain");

    let front = TlsFront::Files {
        cert: std::path::PathBuf::from("c.pem"),
        key: std::path::PathBuf::from("k.pem"),
    };
    let cfg = cfg.without_db().with_tls(TlsFronts { https: Some(front.clone()), player_files: None });
    assert_eq!(cfg.tls.https, Some(front));
    // The other builder opt-outs survive alongside it.
    assert_eq!(cfg.database_url, None);
    assert_eq!(cfg.with_tls(TlsFronts::default()).tls, TlsFronts::default());
}

/// The TLS serve path end-to-end: `serve_https` (the exact branch `run` dispatches
/// to) serves the router over HTTPS from PEM files, and flipping the SAME watch
/// signal `run` wires drains and returns `Ok` within the grace bound.
#[tokio::test(flavor = "multi_thread")]
async fn serve_https_files_serves_router_and_drains_on_signal() {
    // Mirror production: the front-door main pins the ring provider (idempotent).
    let _ = rustls::crypto::ring::default_provider().install_default();
    let (cert, key, cert_pem) = mint_localhost_cert("direct");
    let port = free_port();
    let bind = format!("127.0.0.1:{port}");

    let router = axum::Router::new().route("/hello", get(|| async { "tls ok" }));
    let (sig_tx, sig_rx) = tokio::sync::watch::channel(false);
    let (front, _) = resolve_https_tls(Some(&TlsFront::Files { cert, key })).unwrap();
    let front = front.expect("files mode resolves an HTTPS front");
    let server = tokio::spawn(async move {
        serve_https(
            front,
            &bind,
            router,
            std::time::Duration::from_secs(2),
            sig_rx,
        )
        .await
    });

    let client = tls_client(&cert_pem);
    let resp = get_when_up(&client, &format!("https://127.0.0.1:{port}/hello")).await;
    assert_eq!(resp.status(), reqwest::StatusCode::OK);
    assert_eq!(resp.text().await.unwrap(), "tls ok");
    drop(client); // close the pooled keep-alive connection so the drain is instant

    // Graceful shutdown: the same signal `run` sends on Ctrl-C/SIGTERM.
    sig_tx.send(true).unwrap();
    let served = tokio::time::timeout(std::time::Duration::from_secs(10), server)
        .await
        .expect("drain-bounded shutdown must not hang")
        .expect("serve task panicked");
    served.expect("serve_https returned an error");
}

/// The wiring through the REAL boot path: `app::run` with `with_tls(Files)` on an
/// ephemeral port serves `/healthz` over HTTPS — proving `run` dispatches the TLS
/// branch off `Config.tls` (DB-less, empty module set; `run` only returns on a
/// process signal, so it is DRIVEN via `select!` on this test's own task — never
/// `tokio::spawn`ed, which would demand a generally-`Send` proof of `run`'s giant
/// generator that rustc cannot make and production never needs (every `cmd/*`
/// main just `.await`s it). The `select!` arm dropping `run`'s future when the
/// probe body finishes replaces the old task-`abort()`.)
#[tokio::test(flavor = "multi_thread")]
async fn run_with_tls_files_serves_https() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let (cert, key, cert_pem) = mint_localhost_cert("run");
    let port = free_port();

    let mut cfg =
        Config::from_values(None, None, None, None, None, None, None, None, None, None).without_db();
    cfg.listen_addr = format!("127.0.0.1:{port}");
    let cfg = cfg.with_tls(TlsFronts { https: Some(TlsFront::Files { cert, key }), player_files: None });

    tokio::select! {
        res = run(cfg, Vec::new(), None, None) => panic!("server exited early: {res:?}"),
        _ = async {
            let client = tls_client(&cert_pem);
            let resp = get_when_up(&client, &format!("https://127.0.0.1:{port}/healthz")).await;
            assert_eq!(resp.status(), reqwest::StatusCode::OK);
            assert_eq!(resp.text().await.unwrap(), "ok");
        } => {}
    }
}

