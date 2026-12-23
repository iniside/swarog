use super::*;
use accountsapi::Auth as _;
use base64::Engine as _;

mod agent_accounts;
mod agents;
mod authorize;
mod browser_session;
mod client_credentials;
mod client_directory;
mod client_grants;
mod contacts;
mod create_client;
mod customer_profile;
mod delete;
mod device;
mod device_codes;
mod device_pages;
mod directory;
mod email_verification;
mod epic_browser;
mod exchange;
mod google_browser;
mod guest;
mod hosted_login;
mod init_router;
mod last_used;
mod oauth_flow;
mod password_change;
mod password_email;
mod password_reset;
mod prune;
mod refresh;
mod registration_gate;
mod revoke;
mod service_tokens;
mod shop_session;
mod signing_keys;
mod suspension;
mod token;
mod token_verifier;
mod tokens;
mod verification_bounds;
use crate::oauth_flow::Intent;
use crate::oidc::{IssuerMatch, OidcVerifier};
use crate::password::verify_password;
use crate::providers::EpicOAuthConfig;
use rsa::pkcs8::EncodePrivateKey as _;
use rsa::traits::PublicKeyParts as _;
use sqlx::PgPool;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

/// Fallback DSN for the lazy-pool unit tests (the live tests read `DATABASE_URL`).
const DEFAULT_DSN: &str = "postgres://gamebackend:gamebackend@localhost:5432/gamebackend?sslmode=disable";

// ============================================================================
// Unit: argon2id (Go parity)
// ============================================================================

#[test]
fn argon2_roundtrip() {
    let h = hash_password("hunter2").unwrap();
    assert!(verify_password(&h, "hunter2"), "correct password rejected");
    assert!(!verify_password(&h, "wrong"), "wrong password accepted");
    assert!(!verify_password("not-a-hash", "hunter2"), "garbage hash accepted");
}

/// The encoded shape must be Go's exact `$argon2id$v=19$m=65536,t=1,p=4$salt$hash`
/// prefix — the cross-implementation compatibility contract.
#[test]
fn argon2_encoded_format_matches_go() {
    let h = hash_password("pw").unwrap();
    assert!(
        h.starts_with("$argon2id$v=19$m=65536,t=1,p=4$"),
        "unexpected PHC prefix: {h}"
    );
    assert_eq!(h.split('$').count(), 6, "PHC field count: {h}");
}

#[test]
fn external_identity_lock_key_is_stable_and_namespaced() {
    assert_eq!(store::identity_lock_key("epic", "abc"), 3_307_116_543_472_636_275);
    assert_eq!(store::identity_lock_key("dev", "a@x.io"), -2_923_477_806_597_887_200);
    assert_ne!(
        store::identity_lock_key("epic", "abc"),
        store::identity_lock_key("epic", "ab\0c")
    );
}

/// A REAL hash produced by the Go sketch's `hashPassword("hunter2")`
/// (golang.org/x/crypto/argon2, RawStdEncoding) must verify here — the byte-level
/// parity proof that a password set under the Go backend survives the port.
#[test]
fn argon2_verifies_go_produced_hash() {
    const GO_HASH: &str =
        "$argon2id$v=19$m=65536,t=1,p=4$dl0qc2iuyVUh8PrA1R5VxQ$9RjPvA70ZfhJNxRxgi5YNn5udljM7UDx8DA7hhrSDcI";
    assert!(verify_password(GO_HASH, "hunter2"), "Go-produced hash rejected");
    assert!(!verify_password(GO_HASH, "wrong"), "Go hash verified a wrong password");
}

/// Session tokens are 32 random bytes in unpadded base64url — 43 chars, url-safe.
#[test]
fn token_is_32_bytes_base64url() {
    let t = store::new_token();
    assert_eq!(t.len(), 43);
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(&t)
        .expect("token must be valid base64url");
    assert_eq!(bytes.len(), 32);
    assert_ne!(store::new_token(), t, "tokens must not repeat");
}

// ============================================================================
// Unit: OIDC verifier against a LOCAL JWKS (proves the Epic federation logic with
// no dependency on Epic) — the port of Go's TestOIDCVerifier.
// ============================================================================

/// A fresh RSA test key: the PKCS#8 PEM for signing (jsonwebtoken) and the JWKS
/// document for verifying (the Go `buildJWKS` twin).
fn test_key(kid: &str) -> (jsonwebtoken::EncodingKey, String) {
    let key = rsa::RsaPrivateKey::new(&mut rand::rngs::OsRng, 2048).unwrap();
    let pem = key.to_pkcs8_pem(rsa::pkcs8::LineEnding::LF).unwrap();
    let enc = jsonwebtoken::EncodingKey::from_rsa_pem(pem.as_bytes()).unwrap();
    let b64 = |b: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b);
    let jwks = serde_json::json!({
        "keys": [{
            "kty": "RSA",
            "kid": kid,
            "use": "sig",
            "alg": "RS256",
            "n": b64(&key.n().to_bytes_be()),
            "e": b64(&key.e().to_bytes_be()),
        }]
    })
    .to_string();
    (enc, jwks)
}

/// Serves `body` at `/jwks` on an ephemeral local port; returns the URL.
async fn serve_jwks(body: String) -> String {
    let app = axum::Router::new().route(
        "/jwks",
        axum::routing::get(move || {
            let body = body.clone();
            async move { ([(axum::http::header::CONTENT_TYPE, "application/json")], body) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}/jwks")
}

fn sign(enc: &jsonwebtoken::EncodingKey, kid: &str, claims: serde_json::Value) -> String {
    let mut header = jsonwebtoken::Header::new(jsonwebtoken::Algorithm::RS256);
    header.kid = Some(kid.to_string());
    jsonwebtoken::encode(&header, &claims, enc).unwrap()
}

fn future_exp() -> i64 {
    (std::time::SystemTime::now() + Duration::from_secs(3600))
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

#[tokio::test]
async fn oidc_verifier_accepts_valid_and_rejects_bad_claims() {
    const KID: &str = "test-key";
    let (enc, jwks) = test_key(KID);
    let url = serve_jwks(jwks).await;
    let v = OidcVerifier::new(
        &url,
        IssuerMatch::prefix("issuer", "https://api.epicgames.dev").unwrap(),
        vec!["client-123".to_string()],
    )
    .unwrap();
    let exp = future_exp();

    // Valid token → the subject comes back.
    let good = sign(
        &enc,
        KID,
        serde_json::json!({"iss": "https://api.epicgames.dev/x", "aud": "client-123", "sub": "PUID-1", "exp": exp}),
    );
    assert_eq!(v.verify(&good).await.unwrap(), "PUID-1");

    // Each corrupted claim must be rejected.
    let bad = [
        (
            "wrong aud",
            serde_json::json!({"iss": "https://api.epicgames.dev/x", "aud": "other", "sub": "s", "exp": exp}),
        ),
        (
            "expired",
            serde_json::json!({"iss": "https://api.epicgames.dev/x", "aud": "client-123", "sub": "s", "exp": exp - 7200}),
        ),
        (
            "bad issuer",
            serde_json::json!({"iss": "https://evil.example/x", "aud": "client-123", "sub": "s", "exp": exp}),
        ),
        (
            "missing sub",
            serde_json::json!({"iss": "https://api.epicgames.dev/x", "aud": "client-123", "exp": exp}),
        ),
        (
            "missing exp",
            serde_json::json!({"iss": "https://api.epicgames.dev/x", "aud": "client-123", "sub": "s"}),
        ),
    ];
    for (name, claims) in bad {
        assert!(
            v.verify(&sign(&enc, KID, claims)).await.is_err(),
            "{name}: token accepted, want rejected"
        );
    }
}

/// `alg=none` (and any non-RS256/ES256 alg) must be refused — the classic JWT
/// downgrade attack. An unsigned token is crafted by hand (jsonwebtoken cannot
/// mint one, which is the point).
#[tokio::test]
async fn oidc_verifier_rejects_alg_none() {
    const KID: &str = "k";
    let (_enc, jwks) = test_key(KID);
    let url = serve_jwks(jwks).await;
    let v = OidcVerifier::new(
        &url,
        IssuerMatch::prefix("issuer", "https://api.epicgames.dev").unwrap(),
        vec!["client-123".to_string()],
    )
    .unwrap();

    let b64 = |b: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b);
    let header = b64(br#"{"alg":"none","typ":"JWT"}"#);
    let claims = b64(format!(
        r#"{{"iss":"https://api.epicgames.dev/x","aud":"client-123","sub":"s","exp":{}}}"#,
        future_exp()
    )
    .as_bytes());
    let none_token = format!("{header}.{claims}.");
    assert!(v.verify(&none_token).await.is_err(), "alg=none accepted, want rejected");
}

// ============================================================================
// Unit: service validation paths that return BEFORE any DB work.
// ============================================================================

/// A service over a lazy pool + a transport-less bus — for the validation tests.
fn lazy_service() -> Arc<Service> {
    lazy_service_with_verifier(Arc::new(ArgonVerifier))
}

/// The verifier-injecting twin (admin's `wired_with_verifier` shape): recording and
/// gated fakes drive the decoy-path and permit-lifetime tests without real argon2.
fn lazy_service_with_verifier(verifier: Arc<dyn PasswordVerifier>) -> Arc<Service> {
    lazy_service_at(DEFAULT_DSN, verifier)
}

fn lazy_service_at(dsn: &str, verifier: Arc<dyn PasswordVerifier>) -> Arc<Service> {
    lazy_service_with_pool(PgPool::connect_lazy(dsn).unwrap(), verifier)
}

/// A dead-DSN service whose store errors FAST: sqlx's acquire loop treats
/// ConnectionRefused as "server starting up" and retries with backoff until the
/// pool's acquire deadline (default 30s), so a test that actually exercises the
/// Err branch needs a short `acquire_timeout` to resolve sub-second.
fn dead_service_at(dsn: &str, verifier: Arc<dyn PasswordVerifier>) -> Arc<Service> {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(200))
        .connect_lazy(dsn)
        .unwrap();
    lazy_service_with_pool(pool, verifier)
}

fn lazy_service_with_pool(pool: PgPool, verifier: Arc<dyn PasswordVerifier>) -> Arc<Service> {
    Arc::new(Service {
        tokens: test_tokens(&pool),
        store: Store { pool },
        bus: Arc::new(Bus::new()),
        open_registration: true,
        providers: OnceLock::new(),
        authz: OnceLock::new(),
        argon_permits: Arc::new(Semaphore::new(2)),
        login_slots: Arc::new(Semaphore::new(32)),
        verifier,
    })
}

/// A recording fake: logs every (encoded, candidate) pair, never matches.
#[derive(Default)]
struct RecordingVerifier {
    calls: Mutex<Vec<(String, String)>>,
}

impl PasswordVerifier for RecordingVerifier {
    fn verify(&self, encoded: &str, password: &str) -> bool {
        self.calls
            .lock()
            .unwrap()
            .push((encoded.to_string(), password.to_string()));
        false
    }
}

/// A verifier that reports when `verify` has started and then blocks until the test
/// releases it — lets the test freeze a login mid-Argon2 deterministically (admin's
/// fixture, duplicated per the fortress rule).
struct GatedVerifier {
    started: std::sync::mpsc::Sender<()>,
    release: Mutex<std::sync::mpsc::Receiver<()>>,
}

impl PasswordVerifier for GatedVerifier {
    fn verify(&self, _encoded: &str, _password: &str) -> bool {
        self.started.send(()).expect("test alive");
        let _ = self.release.lock().unwrap().recv();
        false
    }
}

#[tokio::test]
async fn register_requires_email_and_password() {
    let svc = lazy_service();
    let e = svc
        .register(String::new(), PW.into(), String::new(), test_client())
        .await
        .unwrap_err();
    assert_eq!(e.status, opsapi::Status::Invalid);
    let e = svc
        .register("a@x.io".into(), String::new(), String::new(), test_client())
        .await
        .unwrap_err();
    assert_eq!(e.status, opsapi::Status::Invalid);
}

#[tokio::test]
async fn login_federated_requires_credential_and_configured_provider() {
    let svc = lazy_service();
    let e = svc
        .login_federated("epic".into(), "some.jwt.here".into(), test_client())
        .await
        .unwrap_err();
    assert_eq!(
        e.status,
        opsapi::Status::Unavailable,
        "a known provider this process never configured is a deployment fact (503)"
    );
    assert_eq!(
        e.msg, "provider not configured",
        "must be distinguishable from the over-cap/unknown-name Invalid arms"
    );

    // A 65-byte garbage provider name is over the cap AND not in KNOWN_PROVIDERS, so
    // both the cap guard and the fall-through registry lookup answer Status::Invalid —
    // only the message tells them apart (G3: with the cap guard deleted this over-cap
    // string still lands on `Unknown` → the same status, so a status-only assertion
    // survives deleting the guard it claims to prove).
    let over_cap = format!("{}a", "é".repeat(MAX_PROVIDER_NAME_BYTES / 2));
    assert_eq!(over_cap.len(), MAX_PROVIDER_NAME_BYTES + 1);
    let e = svc
        .login_federated(over_cap, "some.jwt.here".into(), test_client())
        .await
        .unwrap_err();
    assert_eq!(
        e.status,
        opsapi::Status::Invalid,
        "the provider byte cap must reject before the registry lookup"
    );
    assert_eq!(
        e.msg, "provider too long",
        "must be the cap guard, not the unrelated unknown-provider arm reaching the same status"
    );
}

/// The `Unknown` arm: a provider name that fits the cap but is not in
/// `KNOWN_PROVIDERS` must answer 400 with its own message — distinct from the
/// `KnownButUnconfigured` 503 above, which the conformance `InfraOutage503` case
/// (classifying solely on `http() == 503`) cannot tell apart on its own.
#[tokio::test]
async fn login_federated_unknown_provider_name_is_invalid() {
    let svc = lazy_service();
    let e = svc
        .login_federated("not-a-real-provider".into(), "some.jwt.here".into(), test_client())
        .await
        .unwrap_err();
    assert_eq!(e.status, opsapi::Status::Invalid);
    assert_eq!(e.msg, "unknown provider");
}

/// `f0996f6`'s behaviour change at the wire: `"apple"` was in `KNOWN_PROVIDERS`
/// (503, a deployment fact) before that commit and answers `Unknown` (400, caller
/// error) after — pins the narrowed list where it is actually observable.
#[tokio::test]
async fn login_federated_apple_is_unknown_not_unconfigured() {
    let svc = lazy_service();
    let e = svc
        .login_federated("apple".into(), "some.jwt.here".into(), test_client())
        .await
        .unwrap_err();
    assert_eq!(
        e.status,
        opsapi::Status::Invalid,
        "apple left KNOWN_PROVIDERS in f0996f6 — it must no longer read as a deployment fact"
    );
    assert_eq!(e.msg, "unknown provider");
}

#[tokio::test]
async fn over_cap_tokens_short_circuit_before_sql_by_bytes() {
    const DEAD_DSN: &str = "postgres://gamebackend:gamebackend@127.0.0.1:1/no-session-cap-test";
    let svc = lazy_service_at(DEAD_DSN, Arc::new(ArgonVerifier));
    let store = Store {
        pool: PgPool::connect_lazy(DEAD_DSN).unwrap(),
    };
    let over = |cap: usize| ["a".repeat(cap + 1), "é".repeat(cap / 2 + 1)];

    for token in over(accountsapi::MAX_ACCESS_TOKEN_BYTES) {
        assert!(token.len() > accountsapi::MAX_ACCESS_TOKEN_BYTES);
        let result = tokio::time::timeout(Duration::from_millis(100), svc.tokens.verify_access(&token))
            .await
            .expect("an over-cap access token touched the dead lazy pool")
            .unwrap();
        assert!(result.is_none());
    }

    for token in over(accountsapi::MAX_OPAQUE_TOKEN_BYTES) {
        assert!(token.len() > accountsapi::MAX_OPAQUE_TOKEN_BYTES);
        let refreshed = tokio::time::timeout(Duration::from_millis(100), svc.refresh(token.clone()))
            .await
            .expect("an over-cap refresh token touched the dead lazy pool");
        assert_eq!(refreshed.unwrap_err().status, opsapi::Status::Unauthorized);

        let result = tokio::time::timeout(Duration::from_millis(100), store.browser_session(&token))
            .await
            .expect("an over-cap browser cookie touched the dead lazy pool")
            .unwrap();
        assert!(result.is_none());
    }
}

#[test]
fn new_accounts_caps_count_utf8_bytes_at_boundary() {
    fn assert_cap(name: &str, cap: usize, within_cap: fn(&str) -> bool) {
        let boundary = "é".repeat(cap / 2);
        assert_eq!(boundary.len(), cap, "{name} boundary fixture");
        assert!(within_cap(&boundary), "{name} must accept exactly {cap} bytes");

        let over = format!("{boundary}a");
        assert_eq!(over.len(), cap + 1, "{name} over-cap fixture");
        assert!(!within_cap(&over), "{name} must reject {} UTF-8 bytes", cap + 1);
    }

    assert_cap(
        "display name",
        accountsapi::MAX_DISPLAY_NAME_BYTES,
        display_name_within_cap,
    );
    assert_cap("provider name", MAX_PROVIDER_NAME_BYTES, provider_name_within_cap);
    assert_cap(
        "opaque token",
        accountsapi::MAX_OPAQUE_TOKEN_BYTES,
        opaque_token_within_cap,
    );
}

#[tokio::test]
async fn me_requires_identity() {
    let svc = lazy_service();
    let e = svc.me(Identity::none()).await.unwrap_err();
    assert_eq!(e.status, opsapi::Status::Invalid);
}

/// Register rejects over-cap inputs BEFORE hashing (400, not a 64 MiB argon2 run
/// on attacker-chosen input length).
#[tokio::test(flavor = "multi_thread")]
async fn register_rejects_over_cap_inputs() {
    let svc = lazy_service();
    let e = svc
        .register(
            format!("{}@x.io", "a".repeat(321)),
            PW.into(),
            String::new(),
            test_client(),
        )
        .await
        .unwrap_err();
    assert_eq!(e.status, opsapi::Status::Invalid);
    let e = svc
        .register("a@x.io".into(), "p".repeat(1025), String::new(), test_client())
        .await
        .unwrap_err();
    assert_eq!(e.status, opsapi::Status::Invalid);
}

#[tokio::test]
async fn register_rejects_effective_display_cap_before_argon_or_db() {
    let svc = lazy_service();
    svc.argon_permits.close();

    let over_cap_display = format!("{}a", "é".repeat(accountsapi::MAX_DISPLAY_NAME_BYTES / 2));
    assert_eq!(over_cap_display.len(), accountsapi::MAX_DISPLAY_NAME_BYTES + 1);
    let e = svc
        .register("a@x.io".into(), PW.into(), over_cap_display, test_client())
        .await
        .unwrap_err();
    assert_eq!(
        e.status,
        opsapi::Status::Invalid,
        "explicit display must reject before the closed Argon semaphore or DB"
    );

    let fallback_display = format!("{}@x.io", "a".repeat(accountsapi::MAX_DISPLAY_NAME_BYTES + 1));
    assert!(fallback_display.len() <= MAX_EMAIL_BYTES);
    assert!(fallback_display.len() > accountsapi::MAX_DISPLAY_NAME_BYTES);
    let e = svc
        .register(fallback_display, PW.into(), String::new(), test_client())
        .await
        .unwrap_err();
    assert_eq!(
        e.status,
        opsapi::Status::Invalid,
        "email fallback must be checked as the effective display before Argon or DB"
    );
}

/// An over-cap `client_id` answers `invalid client` at each login op's entry: before the
/// closed Argon semaphore (register), the password verifier (login), the provider
/// (login_federated) and the dead store (all four), each of which answers otherwise.
#[tokio::test(flavor = "multi_thread")]
async fn an_over_cap_client_id_is_refused_before_argon_the_provider_or_the_db() {
    const DEAD_DSN: &str = "postgres://gamebackend:gamebackend@127.0.0.1:1/client-id-cap-test";
    let verifier = Arc::new(RecordingVerifier::default());
    let svc = dead_service_at(DEAD_DSN, verifier.clone());
    svc.argon_permits.close();
    let mut registry = Providers::default();
    registry.insert(
        GUEST,
        crate::guest::guest_credentials(Store {
            pool: svc.store.pool.clone(),
        }),
    );
    svc.providers.set(Arc::new(registry)).ok().unwrap();
    let over = "c".repeat(accountsapi::MAX_CLIENT_ID_BYTES + 1);
    let credential = crate::guest::mint_ticket().credential;

    let refused = [
        (
            "register",
            svc.register("a@x.io".into(), PW.into(), String::new(), over.clone())
                .await
                .map(|_| ()),
        ),
        (
            "login",
            svc.login("a@x.io".into(), PW.into(), over.clone()).await.map(|_| ()),
        ),
        (
            "login_federated",
            svc.login_federated(GUEST.to_string(), credential, over.clone())
                .await
                .map(|_| ()),
        ),
        ("create_guest", svc.create_guest(over).await.map(|_| ())),
    ];
    for (op, result) in refused {
        let e = result.unwrap_err();
        assert_eq!(e.status, opsapi::Status::Unauthorized, "{op}: {e:?}");
        assert_eq!(e.msg, "invalid client", "{op}");
    }
    assert!(verifier.calls.lock().unwrap().is_empty(), "no password verify ran");
}

/// Invalid login input (over-cap email) still performs exactly ONE verify — against
/// the DECOY hash with the FIXED decoy candidate (never the caller's password) —
/// and answers the same generic 401. DB-free: invalid input skips the identity
/// fetch entirely. Status-identity + call-recording, not timing.
#[tokio::test(flavor = "multi_thread")]
async fn invalid_login_input_takes_decoy_verify_path() {
    let verifier = Arc::new(RecordingVerifier::default());
    let svc = lazy_service_with_verifier(verifier.clone());
    let e = svc
        .login(format!("{}@x.io", "a".repeat(321)), "real-secret".into(), test_client())
        .await
        .unwrap_err();
    assert_eq!(e.status, opsapi::Status::Unauthorized);
    let calls = verifier.calls.lock().unwrap();
    assert_eq!(calls.len(), 1, "exactly one verify per admitted login");
    assert_eq!(calls[0].0, *DUMMY_HASH, "invalid input must verify the decoy hash");
    assert_eq!(
        calls[0].1, DECOY_CANDIDATE,
        "the caller's password must never be verified against a decoy"
    );
}

/// The RAM-cap regression (admin 5844831's twin): `spawn_blocking` is NOT cancelled
/// when its JoinHandle drops, so if the argon permit lived in the login's async
/// frame a client disconnect would release it while the detached 64 MiB hash keeps
/// running. The permit must be owned by the blocking closure — released only AFTER
/// the hash completes, even when the caller future is dropped mid-verify.
#[tokio::test(flavor = "multi_thread")]
async fn argon_permit_survives_login_cancellation_until_hash_completes() {
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let verifier = Arc::new(GatedVerifier {
        started: started_tx,
        release: Mutex::new(release_rx),
    });
    let svc = lazy_service_with_verifier(verifier);
    assert_eq!(svc.argon_permits.available_permits(), 2);

    // Over-cap email → invalid input → decoy verify path, no DB touched.
    let task_svc = svc.clone();
    let login = tokio::spawn(async move {
        task_svc
            .login(format!("{}@x.io", "a".repeat(321)), PW.into(), test_client())
            .await
    });
    // Wait until the login is provably inside the blocking verify.
    tokio::task::spawn_blocking(move || started_rx.recv().expect("verify started"))
        .await
        .unwrap();
    assert_eq!(svc.argon_permits.available_permits(), 1);

    // Simulate the client disconnect: abort drops the login future at its `.await`
    // on the spawn_blocking JoinHandle; the blocking hash keeps running.
    login.abort();
    let err = login.await.expect_err("login task was aborted mid-verify");
    assert!(err.is_cancelled());
    assert_eq!(
        svc.argon_permits.available_permits(),
        1,
        "cancelling the request must NOT release the argon permit while the hash still runs"
    );

    // Let the hash finish; only then may the permit return.
    release_tx.send(()).expect("verifier still blocked");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while svc.argon_permits.available_permits() != 2 {
        assert!(
            std::time::Instant::now() < deadline,
            "permit was not released after the blocking verify completed"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Concurrency shape: with both argon permits busy the 3rd..32nd logins QUEUE on
/// the argon semaphore (still admitted), while the 33rd is shed at the admission
/// bound with `Unavailable` — reject, never unbounded queueing. DB-free (over-cap
/// emails take the decoy path without an identity fetch).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn third_login_queues_and_thirty_third_is_shed() {
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let verifier = Arc::new(GatedVerifier {
        started: started_tx,
        release: Mutex::new(release_rx),
    });
    let svc = lazy_service_with_verifier(verifier);

    let mut logins = Vec::new();
    for _ in 0..32 {
        let task_svc = svc.clone();
        logins.push(tokio::spawn(async move {
            task_svc
                .login(format!("{}@x.io", "a".repeat(321)), PW.into(), test_client())
                .await
        }));
    }
    // Two verifies running (both argon permits held)...
    for _ in 0..2 {
        let rx = started_rx.recv_timeout(Duration::from_secs(5));
        // recv_timeout blocks this test thread briefly; the runtime has 4 workers.
        rx.expect("two logins must reach the blocking verify");
    }
    // ...and all 32 admission slots taken (the other 30 queue on the argon permits).
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while svc.login_slots.available_permits() != 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "all 32 logins must hold an admission slot"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(svc.argon_permits.available_permits(), 0);

    // The 33rd concurrent login is shed immediately — Unavailable, no queueing.
    let e = svc
        .login(format!("{}@x.io", "a".repeat(321)), PW.into(), test_client())
        .await
        .unwrap_err();
    assert_eq!(
        e.status,
        opsapi::Status::Unavailable,
        "the 33rd concurrent login must be shed at the admission bound"
    );

    // Release every gated verify; all 32 admitted logins (including the queued
    // 3rd..32nd) complete with the generic 401 — queued means served, not dropped.
    for _ in 0..32 {
        release_tx.send(()).expect("verifier still gated");
    }
    for login in logins {
        let e = login.await.unwrap().unwrap_err();
        assert_eq!(e.status, opsapi::Status::Unauthorized);
    }
    assert_eq!(svc.login_slots.available_permits(), 32);
}

// ============================================================================
// Live Postgres integration (the local DB is the test DB) — port of Go's
// TestStoreRegisterLoginSession / TestStoreFindOrCreateExternal /
// TestEpicOAuthLinkFlow, plus the durable user.registered assertions.
// ============================================================================

use testdb::test_pool;

/// Migrate's closing check fails while any committed user lacks a claim; hold for write while committing one.
pub(crate) static GHOST_USER: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

/// The KEK every test that migrates schema `accounts` seals with, so a test run and a dev
/// fleet on the same database open each other's keys.
pub(crate) fn dev_kek() -> sealing::Kek {
    sealing::Kek::parse(crate::KEK_ENV, testdb::DEV_ACCOUNTS_SIGNING_KEK).unwrap()
}

/// The access tokens of schema `accounts` under [`dev_kek`] and the default issuer.
pub(crate) fn test_tokens(pool: &PgPool) -> crate::jwt::Tokens {
    crate::jwt::Tokens::new(
        pool.clone(),
        "accounts",
        accountsapi::DEFAULT_OIDC_ISSUER.to_string(),
        Arc::new(OnceLock::from(dev_kek())),
    )
}

/// The signer an operator tool builds, from the env values the tests' schema runs with.
pub(crate) fn test_signer(pool: &PgPool) -> crate::TokenSigner {
    let issuer = Some(accountsapi::DEFAULT_OIDC_ISSUER.into());
    crate::TokenSigner::new(pool.clone(), issuer, Some(testdb::DEV_ACCOUNTS_SIGNING_KEK.into())).unwrap()
}

/// A spec of `grants` with nothing else set.
pub(crate) fn client_spec(display_name: &str, confidential: bool, grants: &[&str]) -> crate::NewClientSpec {
    crate::NewClientSpec {
        display_name: display_name.to_string(),
        confidential,
        grants: grants.iter().map(|g| g.to_string()).collect(),
        audience: String::new(),
        default_audience: None,
        redirect_uris: Vec::new(),
        root_domains: Vec::new(),
        scopes: Vec::new(),
        device_code_ttl_secs: None,
    }
}

async fn ensure_schema(pool: &PgPool) {
    let dsn = std::env::var("DATABASE_URL").unwrap_or_else(|_| DEFAULT_DSN.to_string());
    asyncevents::Plane::new(pool.clone(), dsn)
        .unwrap()
        .migrate()
        .await
        .unwrap();
    let ctx = Context::with_db(pool.clone());
    let a = Accounts::with_signing_kek(dev_kek());
    a.register(&ctx).unwrap();
    let _no_ghost = GHOST_USER.read().await;
    a.migrate(&ctx).await.unwrap();
    sqlx::query(
        "INSERT INTO accounts.oidc_clients (client_id, display_name, grant_types, audience) \
         VALUES ($1, 'accounts tests', $2, $3) ON CONFLICT (client_id) DO NOTHING",
    )
    .bind(TEST_CLIENT_ID)
    .bind(&accountsapi::grant_types::ALL[..])
    .bind(accountsapi::SWAROG_AUDIENCE)
    .execute(pool)
    .await
    .unwrap();
}

/// The client every test mints for, seeded with every grant by [`ensure_schema`]. Not
/// [`accountsapi::DEV_GAME_CLIENT_ID`]: the dev seed tests delete that row committed, and
/// its families would go with it.
pub(crate) const TEST_CLIENT_ID: &str = "accounts-tests";

/// [`TEST_CLIENT_ID`] as the `client_id` argument of a login op.
/// A password the rule for a chosen one accepts.
pub(crate) const PW: &str = "Passw0rd-12";

pub(crate) fn test_client() -> String {
    TEST_CLIENT_ID.to_string()
}

/// The Epic JSON start under `base` for [`TEST_CLIENT_ID`].
pub(crate) fn epic_start_url(base: &str) -> String {
    format!("{base}/accounts/epic/start?client_id={TEST_CLIENT_ID}")
}

/// An Epic login intent for [`TEST_CLIENT_ID`].
pub(crate) fn login_intent() -> Intent {
    Intent::Login {
        client_id: test_client(),
    }
}

/// Inserts a client of its own holding exactly `grants`; [`delete_client`] removes it.
pub(crate) async fn insert_client(pool: &PgPool, grants: &[&str]) -> String {
    insert_client_for(pool, grants, accountsapi::SWAROG_AUDIENCE, &[]).await
}

/// A public client of `audience` and `root_domains` listing `grants`.
pub(crate) async fn insert_client_for(
    pool: &PgPool,
    grants: &[&str],
    audience: &str,
    root_domains: &[String],
) -> String {
    let client_id = format!("t-{}", suffix());
    sqlx::query(
        "INSERT INTO accounts.oidc_clients (client_id, display_name, grant_types, audience, root_domains) \
         VALUES ($1, 'accounts test client', $2, $3, $4)",
    )
    .bind(&client_id)
    .bind(grants)
    .bind(audience)
    .bind(root_domains)
    .execute(pool)
    .await
    .unwrap();
    client_id
}

/// The claims of a JWT as JSON, read without verifying it.
pub(crate) fn unverified_claims(token: &str) -> serde_json::Value {
    let payload = token.split('.').nth(1).unwrap();
    serde_json::from_slice(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(payload)
            .unwrap(),
    )
    .unwrap()
}

/// The `"Name#1234"` handle of `user_id`.
pub(crate) async fn handle_of(svc: &Service, user_id: &str) -> String {
    let mut conn = svc.store.pool.acquire().await.unwrap();
    svc.store.handle_of_tx(&mut conn, user_id).await.unwrap().unwrap()
}

pub(crate) async fn set_client_grants(pool: &PgPool, client_id: &str, grants: &[&str]) {
    sqlx::query("UPDATE accounts.oidc_clients SET grant_types = $2 WHERE client_id = $1")
        .bind(client_id)
        .bind(grants)
        .execute(pool)
        .await
        .unwrap();
}

pub(crate) async fn delete_client(pool: &PgPool, client_id: &str) {
    let _ = sqlx::query("DELETE FROM accounts.oidc_clients WHERE client_id = $1")
        .bind(client_id)
        .execute(pool)
        .await;
}

/// Builds a real durable plane over the live pool: the
/// asyncevents `bus::Transport` is injected at `Context` construction (needed before any
/// `emit_tx`), and accounts registers against the same ctx.
pub(crate) async fn wired(pool: &PgPool) -> (Context, Arc<Service>) {
    wired_with_verifier(pool, Arc::new(ArgonVerifier)).await
}

async fn wired_with_verifier(pool: &PgPool, verifier: Arc<dyn PasswordVerifier>) -> (Context, Arc<Service>) {
    ensure_schema(pool).await;
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());

    // Registration forced open without the env, on the ctx's transport-backed bus so
    // `register`'s durable `emit_tx` lands in the shared event log.
    let svc = Arc::new(Service {
        tokens: test_tokens(pool),
        store: Store { pool: pool.clone() },
        bus: ctx.bus().clone(),
        open_registration: true,
        providers: OnceLock::new(),
        authz: OnceLock::new(),
        argon_permits: Arc::new(Semaphore::new(2)),
        login_slots: Arc::new(Semaphore::new(32)),
        verifier,
    });
    (ctx, svc)
}

/// A unique suffix per test so parallel runs never collide on the email/subject
/// unique keys.
pub(crate) fn suffix() -> String {
    store::new_token()[..12].to_string()
}

pub(crate) async fn cleanup_user(pool: &PgPool, user_id: &str) {
    // users CASCADEs to identities + sessions inside the accounts schema.
    let _ = sqlx::query("DELETE FROM accounts.users WHERE id = $1::uuid")
        .bind(user_id)
        .execute(pool)
        .await;
    let _ = asyncevents::testing::cleanup_events(pool, "user_id", user_id).await;
}

/// Polls until a backend waits on a lock held by `holder` and answers the query it runs;
/// `None` when none does within about twenty seconds.
pub(crate) async fn blocked_query(pool: &PgPool, holder: i32) -> Option<String> {
    for _ in 0..4000 {
        let query: Option<String> = sqlx::query_scalar(
            "SELECT query FROM pg_stat_activity \
              WHERE datname = current_database() AND wait_event_type = 'Lock' \
                AND $1::int = ANY(pg_blocking_pids(pid)) \
              LIMIT 1",
        )
        .bind(holder)
        .fetch_optional(pool)
        .await
        .unwrap();
        if query.is_some() {
            return query;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    None
}

async fn registered_events(pool: &PgPool, user_id: &str) -> i64 {
    asyncevents::testing::events_count(pool, "user.registered", "user_id", user_id)
        .await
        .unwrap()
}

async fn promoted_events(pool: &PgPool, user_id: &str) -> i64 {
    asyncevents::testing::events_count(pool, "user.promoted", "user_id", user_id)
        .await
        .unwrap()
}

/// A `Service` whose bus append always fails ([`asyncevents::testing::failing_transport`]),
/// sharing the live pool so its writes land in the same rows a normal `wired` service
/// would use. Built fresh per test rather than swapping `wired`'s bus, so the setup
/// (guest/user provisioning) still goes through a working bus.
async fn wired_with_failing_bus(pool: &PgPool) -> Arc<Service> {
    ensure_schema(pool).await;
    let ctx = Context::with_db_and_transport(pool.clone(), asyncevents::testing::failing_transport());
    Arc::new(Service {
        tokens: test_tokens(pool),
        store: Store { pool: pool.clone() },
        bus: ctx.bus().clone(),
        open_registration: true,
        providers: OnceLock::new(),
        authz: OnceLock::new(),
        argon_permits: Arc::new(Semaphore::new(2)),
        login_slots: Arc::new(Semaphore::new(32)),
        verifier: Arc::new(ArgonVerifier),
    })
}

/// Wait until `expected` real backends are blocked on this exact one-bigint
/// advisory key. PostgreSQL exposes bigint keys as high/low unsigned OID halves
/// with `objsubid = 1`; checking both halves avoids observing an unrelated lock.
async fn wait_for_identity_lock_waiters(pool: &PgPool, key: i64, expected: i64) -> bool {
    let bits = key as u64;
    let high = i64::from((bits >> 32) as u32);
    let low = i64::from(bits as u32);
    for _ in 0..200 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks \
             WHERE locktype = 'advisory' \
               AND database = (SELECT oid FROM pg_database WHERE datname = current_database()) \
               AND classid::bigint = $1 AND objid::bigint = $2 AND objsubid = 1 \
               AND NOT granted",
        )
        .bind(high)
        .bind(low)
        .fetch_one(pool)
        .await
        .unwrap();
        if waiting == expected {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    false
}

/// THE ATOMIC EMIT PROOF + the register/login/session round-trip: register writes
/// the user+identity rows AND the `user.registered` log event in one tx;
/// login verifies the stored argon2 hash; the minted session resolves back to the
/// user; garbage tokens resolve to nobody; a duplicate email is Conflict.
#[tokio::test]
async fn register_login_session_roundtrip_with_durable_event() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let email = format!("u-{}@test.local", suffix());

    let sess = svc
        .register(email.clone(), PW.into(), "Tester".into(), test_client())
        .await
        .unwrap();
    assert!(!sess.user_id.is_empty());
    assert_eq!(
        svc.tokens.verify_access(&sess.token).await.unwrap().map(|c| c.sub),
        Some(sess.user_id.clone())
    );

    // Durable rule: exactly one user.registered log event, provider dev.
    assert_eq!(registered_events(&pool, &sess.user_id).await, 1);

    // Duplicate email → Conflict, and no second event.
    let e = svc
        .register(email.clone(), "Other-passw0rd".into(), "Tester".into(), test_client())
        .await
        .unwrap_err();
    assert_eq!(e.status, opsapi::Status::Conflict);

    // Login with the right/wrong password; unknown email is the same 401.
    let s2 = svc.login(email.clone(), PW.into(), test_client()).await.unwrap();
    assert_eq!(s2.user_id, sess.user_id);
    let e = svc
        .login(email.clone(), "nope".into(), test_client())
        .await
        .unwrap_err();
    assert_eq!(e.status, opsapi::Status::Unauthorized);
    let e = svc
        .login(format!("ghost-{}@test.local", suffix()), "x".into(), test_client())
        .await
        .unwrap_err();
    assert_eq!(e.status, opsapi::Status::Unauthorized);

    // The minted access token verifies to the user; garbage does not.
    assert_eq!(
        svc.tokens.verify_access(&s2.token).await.unwrap().map(|c| c.sub),
        Some(sess.user_id.clone())
    );
    assert_eq!(svc.tokens.verify_access("garbage-token").await.unwrap(), None);

    // me returns the flattened view with the dev identity.
    let me = svc.me(Identity::user(&sess.user_id)).await.unwrap();
    assert_eq!(me.user_id, sess.user_id);
    assert_eq!(me.display_name, "Tester");
    assert!(me
        .identities
        .iter()
        .any(|i| i.provider == "password" && i.subject == normalize_email(&email)));

    cleanup_user(&pool, &sess.user_id).await;
}

#[tokio::test]
async fn a_refused_mint_rolls_back_registration_and_event() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let attempted_email = format!("refused-mint-{}@test.local", suffix());
    let attempted_display = format!("Refused mint rollback {}", suffix());

    let result = svc
        .register_hashed(
            &attempted_email,
            &attempted_display,
            "unused-test-hash",
            None,
            LoginClient::op("no-such-client"),
        )
        .await;
    let identity_rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM accounts.identities WHERE provider = 'password' AND subject = $1")
            .bind(&attempted_email)
            .fetch_one(&pool)
            .await
            .unwrap();
    let user_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM accounts.users WHERE display_name = $1")
        .bind(&attempted_display)
        .fetch_one(&pool)
        .await
        .unwrap();
    let event_rows = asyncevents::testing::events_count(&pool, "user.registered", "display_name", &attempted_display)
        .await
        .unwrap();

    let _ = asyncevents::testing::cleanup_events(&pool, "display_name", &attempted_display).await;

    assert!(
        result.is_err(),
        "a mint refused for an unknown client must fail registration"
    );
    assert_eq!(identity_rows, 0, "identity insert must roll back");
    assert_eq!(user_rows, 0, "user insert must roll back");
    assert_eq!(event_rows, 0, "user.registered append must roll back");
}

/// An UNKNOWN email (valid input, no identity row) takes the decoy verify path:
/// exactly one verifier call, against the DECOY hash with the FIXED decoy candidate
/// — so unknown-email costs the same argon2 work as wrong-password (no timing
/// oracle), asserted by call-recording + status-identity, not timing.
#[tokio::test(flavor = "multi_thread")]
async fn unknown_email_takes_decoy_verify_path() {
    let Some(pool) = test_pool().await else { return };
    let verifier = Arc::new(RecordingVerifier::default());
    let (_ctx, svc) = wired_with_verifier(&pool, verifier.clone()).await;

    let e = svc
        .login(
            format!("ghost-{}@test.local", suffix()),
            "real-secret".into(),
            test_client(),
        )
        .await
        .unwrap_err();
    assert_eq!(e.status, opsapi::Status::Unauthorized);

    let calls = verifier.calls.lock().unwrap();
    assert_eq!(calls.len(), 1, "exactly one verify per admitted login");
    assert_eq!(calls[0].0, *DUMMY_HASH, "unknown email must verify the decoy hash");
    assert_eq!(
        calls[0].1, DECOY_CANDIDATE,
        "the caller's password must never be verified against a decoy"
    );
}

/// A revocation row naming an access token's family refuses it at once: `verify_access`
/// reads `token_revocations` from the database on every call. An access token's expiry is
/// its own `exp` claim, which no row can move; `tests/tokens.rs` covers it.
#[tokio::test]
async fn a_family_revocation_refuses_its_access_token() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;

    let sess = svc
        .register(
            format!("ttl-{}@test.local", suffix()),
            PW.into(),
            String::new(),
            test_client(),
        )
        .await
        .unwrap();
    let claims = svc
        .tokens
        .verify_access(&sess.token)
        .await
        .unwrap()
        .expect("a fresh access token verifies");

    sqlx::query(
        "INSERT INTO accounts.token_revocations (family_id, revoked_at, expires_at) \
         VALUES ($1::uuid, now(), now() + interval '1 hour')",
    )
    .bind(&claims.sid)
    .execute(&pool)
    .await
    .unwrap();
    let after = svc.tokens.verify_access(&sess.token).await.unwrap();
    sqlx::query("DELETE FROM accounts.token_revocations WHERE family_id = $1::uuid")
        .bind(&claims.sid)
        .execute(&pool)
        .await
        .unwrap();
    cleanup_user(&pool, &sess.user_id).await;

    assert_eq!(claims.sub, sess.user_id);
    assert_eq!(after, None, "a revoked family's access token must not verify");
}

/// external_login: first sight provisions user+event+session atomically; second
/// sight maps to the same user and creates only another session.
#[tokio::test]
async fn external_login_is_idempotent_and_issues_each_session() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let sub = format!("puid-{}", suffix());

    let (first, created) = svc
        .external_login(
            "epic",
            &sub,
            "epic:new",
            None,
            LoginClient::op(TEST_CLIENT_ID),
            "federated",
        )
        .await
        .unwrap();
    assert!(created, "first login must provision");
    assert_eq!(registered_events(&pool, &first.user_id).await, 1);

    let (again, created2) = svc
        .external_login(
            "epic",
            &sub,
            "epic:new",
            None,
            LoginClient::op(TEST_CLIENT_ID),
            "federated",
        )
        .await
        .unwrap();
    assert!(!created2, "second login must not provision");
    assert_eq!(again.user_id, first.user_id, "same identity mapped to different users");
    assert_ne!(again.token, first.token, "each login must issue its own session");
    assert_eq!(registered_events(&pool, &first.user_id).await, 1, "no second event");

    cleanup_user(&pool, &first.user_id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_first_logins_create_one_user_event_and_two_sessions() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let sub = format!("race-first-{}", suffix());
    let key = store::identity_lock_key("epic", &sub);
    let mut gate = pool.begin().await.unwrap();
    svc.store.lock_identity_tx(&mut gate, "epic", &sub).await.unwrap();

    let first = {
        let svc = svc.clone();
        let sub = sub.clone();
        tokio::spawn(async move {
            svc.external_login(
                "epic",
                &sub,
                "Race first",
                None,
                LoginClient::op(TEST_CLIENT_ID),
                "federated",
            )
            .await
        })
    };
    let second = {
        let svc = svc.clone();
        let sub = sub.clone();
        tokio::spawn(async move {
            svc.external_login(
                "epic",
                &sub,
                "Race first",
                None,
                LoginClient::op(TEST_CLIENT_ID),
                "federated",
            )
            .await
        })
    };
    let both_waiting = wait_for_identity_lock_waiters(&pool, key, 2).await;
    gate.rollback().await.unwrap();
    let (first, second) = (first.await.unwrap().unwrap(), second.await.unwrap().unwrap());
    let families: i64 = sqlx::query_scalar("SELECT count(*) FROM accounts.token_families WHERE user_id = $1::uuid")
        .bind(&first.0.user_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    let events = registered_events(&pool, &first.0.user_id).await;

    cleanup_user(&pool, &first.0.user_id).await;

    assert!(both_waiting, "both first-logins must block on the exact identity key");
    assert_eq!(first.0.user_id, second.0.user_id);
    assert_ne!(first.0.token, second.0.token);
    assert_ne!(first.1, second.1, "exactly one concurrent login must create");
    assert_eq!(families, 2);
    assert_eq!(events, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn link_racing_first_login_has_only_two_coherent_outcomes() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let owner = svc
        .register(
            format!("link-race-{}@test.local", suffix()),
            PW.into(),
            "Link racer".into(),
            test_client(),
        )
        .await
        .unwrap();
    let sub = format!("link-race-{}", suffix());
    let key = store::identity_lock_key("epic", &sub);
    let mut gate = pool.begin().await.unwrap();
    svc.store.lock_identity_tx(&mut gate, "epic", &sub).await.unwrap();

    let link = {
        let svc = svc.clone();
        let owner_id = owner.user_id.clone();
        let sub = sub.clone();
        tokio::spawn(async move { svc.link_identity(&owner_id, "epic", &sub).await })
    };
    let login = {
        let svc = svc.clone();
        let sub = sub.clone();
        tokio::spawn(async move {
            svc.external_login(
                "epic",
                &sub,
                "External racer",
                None,
                LoginClient::op(TEST_CLIENT_ID),
                "federated",
            )
            .await
        })
    };
    let both_waiting = wait_for_identity_lock_waiters(&pool, key, 2).await;
    gate.rollback().await.unwrap();
    let link = link.await.unwrap();
    let (login_session, created) = login.await.unwrap().unwrap();
    let identity_owner: String =
        sqlx::query_scalar("SELECT user_id::text FROM accounts.identities WHERE provider = 'epic' AND subject = $1")
            .bind(&sub)
            .fetch_one(&pool)
            .await
            .unwrap();
    let login_events = registered_events(&pool, &login_session.user_id).await;

    cleanup_user(&pool, &owner.user_id).await;
    if login_session.user_id != owner.user_id {
        cleanup_user(&pool, &login_session.user_id).await;
    }

    assert!(both_waiting, "link and first-login must block on the exact same key");
    match link {
        Ok(_) => {
            assert!(!created, "link winner must make login adopt its owner");
            assert_eq!(login_session.user_id, owner.user_id);
            assert_eq!(identity_owner, owner.user_id);
        }
        Err(err) if err.status == opsapi::Status::Conflict => {
            assert!(created, "login winner must provision before link observes the conflict");
            assert_ne!(login_session.user_id, owner.user_id);
            assert_eq!(identity_owner, login_session.user_id);
        }
        Err(err) => panic!("unexpected link error: {err:#}"),
    }
    assert_eq!(
        login_events, 1,
        "the winning owner must have exactly one registration event"
    );
}

/// Identity linking: same-owner relink is idempotent; another owner is Taken.
#[tokio::test]
async fn link_identity_attaches_and_rejects_duplicates() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;

    let sess = svc
        .register(
            format!("link-{}@test.local", suffix()),
            PW.into(),
            "Linker".into(),
            test_client(),
        )
        .await
        .unwrap();
    let sub = format!("epicacct-{}", suffix());

    svc.link_identity(&sess.user_id, "epic", &sub).await.unwrap();
    let ids = svc.store.me_row(&sess.user_id).await.unwrap().unwrap().identities;
    assert!(ids.iter().any(|i| i.provider == "epic" && i.subject == sub));

    svc.link_identity(&sess.user_id, "epic", &sub).await.unwrap();
    let other = svc
        .register(
            format!("other-{}@test.local", suffix()),
            PW.into(),
            "Other".into(),
            test_client(),
        )
        .await
        .unwrap();
    let err = svc.link_identity(&other.user_id, "epic", &sub).await.unwrap_err();
    assert_eq!(err.status, opsapi::Status::Conflict);

    cleanup_user(&pool, &sess.user_id).await;
    cleanup_user(&pool, &other.user_id).await;
}

#[tokio::test]
async fn me_row_orders_identities_and_misses_are_not_found() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;

    let sess = svc
        .register(
            format!("me-{}@test.local", suffix()),
            PW.into(),
            "Meer".into(),
            test_client(),
        )
        .await
        .unwrap();
    let before = svc.store.me_row(&sess.user_id).await.unwrap().unwrap();
    assert_eq!(before.identities.len(), 1);
    let pw = (
        before.identities[0].provider.clone(),
        before.identities[0].subject.clone(),
    );
    assert!(pw.0.as_str() > "epic");

    let tag = suffix();
    let (b, a) = (format!("z-{tag}"), format!("y-{tag}"));
    svc.link_identity(&sess.user_id, "epic", &b).await.unwrap();
    svc.link_identity(&sess.user_id, "epic", &a).await.unwrap();
    let me = svc.store.me_row(&sess.user_id).await.unwrap().unwrap();
    let got: Vec<(&str, &str)> = me
        .identities
        .iter()
        .map(|i| (i.provider.as_str(), i.subject.as_str()))
        .collect();
    assert_eq!(
        got,
        vec![
            ("epic", a.as_str()),
            ("epic", b.as_str()),
            (pw.0.as_str(), pw.1.as_str())
        ]
    );
    let upper = svc.store.me_row(&sess.user_id.to_uppercase()).await.unwrap().unwrap();
    assert_eq!(upper.user_id, sess.user_id);
    assert_eq!(
        me.handle,
        svc.store.user_summary(&sess.user_id).await.unwrap().unwrap().handle
    );

    sqlx::query("DELETE FROM accounts.identities WHERE user_id = $1::uuid")
        .bind(&sess.user_id)
        .execute(&pool)
        .await
        .unwrap();
    let none = svc.store.me_row(&sess.user_id).await.unwrap().unwrap();
    assert_eq!(none.user_id, sess.user_id);
    assert!(none.identities.is_empty());

    let unknown = "00000000-0000-4000-8000-000000000000";
    assert!(svc.store.me_row(unknown).await.unwrap().is_none());
    assert!(svc.store.me_row("not-a-uuid").await.unwrap().is_none());
    assert_eq!(
        svc.me_view("not-a-uuid").await.unwrap_err().status,
        opsapi::Status::NotFound
    );

    cleanup_user(&pool, &sess.user_id).await;
}

// ============================================================================
// Step 10 — `Service::link_identity`'s promotion authority: the user lock,
// the pre-insert `had_real` read, and the same-tx `user.promoted` emit.
// ============================================================================

/// The race Step 9 exists for: `identity_lock_key` is `(provider, subject)`-scoped, so
/// two links of DIFFERENT providers to the same guest never share it — before the
/// user lock, both readers would see "no real identity" under READ COMMITTED and
/// both would emit. Gates on `user_lock_key`, mirroring
/// `link_racing_first_login_has_only_two_coherent_outcomes`'s gate on
/// `identity_lock_key`, and asserts a count of exactly one after both tasks commit —
/// no sleep, no timing assumption.
#[tokio::test(flavor = "multi_thread")]
async fn concurrent_links_of_different_providers_emit_exactly_one_promotion() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let guest = svc.create_guest(test_client()).await.unwrap();
    let key = store::user_lock_key(&guest.user_id);
    let mut gate = pool.begin().await.unwrap();
    svc.store.lock_user_tx(&mut gate, &guest.user_id).await.unwrap();

    let epic_sub = format!("promo-epic-{}", suffix());
    let google_sub = format!("promo-google-{}", suffix());
    let epic_link = {
        let svc = svc.clone();
        let pid = guest.user_id.clone();
        let sub = epic_sub.clone();
        tokio::spawn(async move { svc.link_identity(&pid, "epic", &sub).await })
    };
    let google_link = {
        let svc = svc.clone();
        let pid = guest.user_id.clone();
        let sub = google_sub.clone();
        tokio::spawn(async move { svc.link_identity(&pid, "google", &sub).await })
    };
    let both_waiting = wait_for_identity_lock_waiters(&pool, key, 2).await;
    gate.rollback().await.unwrap();
    let (epic_result, google_result) = (epic_link.await.unwrap(), google_link.await.unwrap());
    let promoted = promoted_events(&pool, &guest.user_id).await;
    let to_provider: String = sqlx::query_scalar(
        "SELECT payload->>'to_provider' FROM asyncevents.events \
          WHERE topic = 'user.promoted' AND payload->>'user_id' = $1",
    )
    .bind(&guest.user_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let expected_sub = if to_provider == "epic" { &epic_sub } else { &google_sub };
    let matches_row: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM accounts.identities \
          WHERE provider = $1 AND subject = $2 AND user_id = $3::uuid)",
    )
    .bind(&to_provider)
    .bind(expected_sub)
    .bind(&guest.user_id)
    .fetch_one(&pool)
    .await
    .unwrap();

    cleanup_user(&pool, &guest.user_id).await;

    assert_eq!(
        promoted, 1,
        "two racing different-provider links must emit exactly one promotion"
    );
    assert!(both_waiting, "both links must block on the exact user key");
    assert!(
        epic_result.is_ok(),
        "different-provider links must not conflict: {epic_result:?}"
    );
    assert!(
        google_result.is_ok(),
        "different-provider links must not conflict: {google_result:?}"
    );
    assert!(
        matches!(to_provider.as_str(), "epic" | "google"),
        "unexpected to_provider: {to_provider}"
    );
    assert!(matches_row, "promoted to_provider must match an existing identity row");
}

/// Forces the failure at the append itself ([`asyncevents::testing::failing_transport`]),
/// which runs AFTER `link_identity_tx`'s insert and BEFORE `tx.commit()` — the exact
/// window the emit lives in. If the emit ever moved outside the transaction, the
/// identity insert would already be committed by the time this failure fires and
/// `identity_rows` would read 1, not 0.
#[tokio::test]
async fn link_identity_rolls_back_row_and_event_when_append_fails() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let guest = svc.create_guest(test_client()).await.unwrap();
    let failing_svc = wired_with_failing_bus(&pool).await;
    let sub = format!("epic-fail-{}", suffix());

    let err = failing_svc
        .link_identity(&guest.user_id, "epic", &sub)
        .await
        .unwrap_err();

    let identity_rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM accounts.identities WHERE provider = 'epic' AND subject = $1")
            .bind(&sub)
            .fetch_one(&pool)
            .await
            .unwrap();
    let promoted = promoted_events(&pool, &guest.user_id).await;

    cleanup_user(&pool, &guest.user_id).await;

    assert_eq!(err.status, opsapi::Status::Internal);
    assert!(
        err.msg.contains("injected durable-append failure"),
        "error must name the append as the failure site, got: {}",
        err.msg
    );
    assert_eq!(
        identity_rows, 0,
        "identity insert must roll back with the failed append"
    );
    assert_eq!(promoted, 0, "no promotion event may survive the rollback");
}

/// A foreign identity is rejected before any write: the challenger gets neither the
/// identity row nor a promotion, and the original owner keeps it.
#[tokio::test]
async fn link_identity_conflict_on_foreign_identity_writes_and_emits_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let owner = svc
        .register(
            format!("owner-{}@test.local", suffix()),
            PW.into(),
            "Owner".into(),
            test_client(),
        )
        .await
        .unwrap();
    let sub = format!("epic-taken-{}", suffix());
    svc.link_identity(&owner.user_id, "epic", &sub).await.unwrap();
    let challenger = svc.create_guest(test_client()).await.unwrap();

    let err = svc.link_identity(&challenger.user_id, "epic", &sub).await.unwrap_err();

    let identity_owner: String =
        sqlx::query_scalar("SELECT user_id::text FROM accounts.identities WHERE provider = 'epic' AND subject = $1")
            .bind(&sub)
            .fetch_one(&pool)
            .await
            .unwrap();
    let promoted = promoted_events(&pool, &challenger.user_id).await;

    cleanup_user(&pool, &owner.user_id).await;
    cleanup_user(&pool, &challenger.user_id).await;

    assert_eq!(err.status, opsapi::Status::Conflict);
    assert_eq!(
        identity_owner, owner.user_id,
        "the identity must still belong to its original owner"
    );
    assert_eq!(promoted, 0, "a rejected challenger link must never promote");
}

/// Re-linking the identity a user already owns is idempotent
/// ([`store::LinkOutcome::AlreadyLinked`]). The second call's `!had_real` is what
/// suppresses its emit here — the first link's row now makes `had_real` true —
/// not `outcome == Linked`, which the second call never satisfies either.
#[tokio::test]
async fn relinking_same_identity_is_idempotent_with_no_second_promotion() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let guest = svc.create_guest(test_client()).await.unwrap();
    let sub = format!("epic-relink-{}", suffix());

    let first = svc.link_identity(&guest.user_id, "epic", &sub).await.unwrap();
    assert_eq!(first, store::LinkOutcome::Linked);
    assert_eq!(promoted_events(&pool, &guest.user_id).await, 1);

    let second = svc.link_identity(&guest.user_id, "epic", &sub).await.unwrap();
    let promoted = promoted_events(&pool, &guest.user_id).await;

    cleanup_user(&pool, &guest.user_id).await;

    assert_eq!(second, store::LinkOutcome::AlreadyLinked);
    assert_eq!(
        promoted, 1,
        "re-linking the same identity must not emit a second promotion"
    );
}

/// A guest gaining its first real identity emits exactly one `user.promoted`, with
/// `from_provider` fixed at `"guest"` and `to_provider` the provider just linked.
#[tokio::test]
async fn guest_linking_real_provider_emits_promotion_with_correct_providers() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let guest = svc.create_guest(test_client()).await.unwrap();
    let sub = format!("epic-promote-{}", suffix());

    svc.link_identity(&guest.user_id, "epic", &sub).await.unwrap();

    assert_eq!(promoted_events(&pool, &guest.user_id).await, 1);
    let (from_provider, to_provider): (String, String) = sqlx::query_as(
        "SELECT payload->>'from_provider', payload->>'to_provider' FROM asyncevents.events \
          WHERE topic = 'user.promoted' AND payload->>'user_id' = $1",
    )
    .bind(&guest.user_id)
    .fetch_one(&pool)
    .await
    .unwrap();

    cleanup_user(&pool, &guest.user_id).await;

    assert_eq!(from_provider, "guest");
    assert_eq!(to_provider, "epic");
}

/// A guest linking a SECOND guest identity satisfies `outcome == Linked && !had_real`
/// (guest is excluded from `has_real_identity_tx`, so a guest-only user always
/// reads `had_real == false`) — only `provider != GUEST` stops this from promoting
/// a guest to itself. `user.promoted` is durable and 7-day-retained, and a
/// starter-grant consumer keys off it, so a bogus guest-to-guest promotion is a
/// self-serve currency exploit, not just a bookkeeping wart.
#[tokio::test]
async fn guest_linking_second_guest_identity_emits_no_promotion() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let guest = svc.create_guest(test_client()).await.unwrap();
    let sub = format!("guest-relink-{}", suffix());

    let outcome = svc.link_identity(&guest.user_id, GUEST, &sub).await.unwrap();
    let promoted = promoted_events(&pool, &guest.user_id).await;

    cleanup_user(&pool, &guest.user_id).await;

    assert_eq!(outcome, store::LinkOutcome::Linked);
    assert_eq!(promoted, 0, "linking a second guest identity must never promote");
}

/// A user that already holds a non-guest identity (here `dev`, from `register`)
/// links a second real provider without triggering a re-promotion.
#[tokio::test]
async fn non_guest_user_linking_second_provider_emits_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let owner = svc
        .register(
            format!("second-{}@test.local", suffix()),
            PW.into(),
            "Second".into(),
            test_client(),
        )
        .await
        .unwrap();
    let sub = format!("google-second-{}", suffix());

    let outcome = svc.link_identity(&owner.user_id, "google", &sub).await.unwrap();
    let promoted = promoted_events(&pool, &owner.user_id).await;

    cleanup_user(&pool, &owner.user_id).await;

    assert_eq!(outcome, store::LinkOutcome::Linked);
    assert_eq!(
        promoted, 0,
        "a user with an existing real identity must never re-promote"
    );
}

/// Drives the whole Epic OAuth LINK flow against a mock Epic (local JWKS + local
/// token endpoint): the callback exchanges the code, verifies the id_token and
/// links the Epic identity to the session's user — no real Epic (Go's
/// TestEpicOAuthLinkFlow).
#[tokio::test(flavor = "multi_thread")]
async fn epic_oauth_link_flow_end_to_end() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;

    const KID: &str = "k1";
    const CLIENT_ID: &str = "client-xyz";
    const ISSUER: &str = "https://eas.example";
    let epic_acct = format!("epicacct-{}", suffix());

    let (enc, jwks) = test_key(KID);
    let jwks_url = serve_jwks(jwks).await;

    // A local token endpoint answering the code exchange with a self-minted id_token.
    let id_token = sign(
        &enc,
        KID,
        serde_json::json!({"iss": format!("{ISSUER}/x"), "aud": CLIENT_ID, "sub": epic_acct, "exp": future_exp()}),
    );
    let token_body = serde_json::json!({ "id_token": id_token }).to_string();
    let token_app = axum::Router::new().route(
        "/token",
        axum::routing::post(move || {
            let body = token_body.clone();
            async move { ([(axum::http::header::CONTENT_TYPE, "application/json")], body) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let token_url = format!("http://{}/token", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, token_app).await.unwrap();
    });

    let verifier = Arc::new(
        OidcVerifier::new(
            &jwks_url,
            IssuerMatch::prefix("issuer", ISSUER).unwrap(),
            vec![CLIENT_ID.to_string()],
        )
        .unwrap(),
    );
    let oauth = Arc::new(
        epic_oauth::EpicOAuth::new(
            CLIENT_ID.into(),
            oauth_config("http://localhost/accounts/epic/callback", &token_url),
            verifier,
            pool.clone(),
            false,
        )
        .unwrap(),
    );

    // A logged-in dev user to link onto.
    let sess = svc
        .register(
            format!("oauth-{}@test.local", suffix()),
            PW.into(),
            "Linker".into(),
            test_client(),
        )
        .await
        .unwrap();
    let binding = store::new_token();
    // LINK flow bound to that session.
    let state = oauth
        .new_state(
            Intent::Link {
                session_token: sess.token.clone(),
            },
            binding.clone(),
        )
        .await
        .unwrap();

    // Drive the callback route through the mounted router — the real HTTP surface.
    let app = epic_oauth::router(oauth, svc.clone(), roomy_login_limiter());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let resp = client
        .get(format!("http://{addr}/accounts/epic/callback?code=abc&state={state}"))
        .header("Cookie", format!("epic_oauth_binding={binding}"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 303, "callback must redirect");
    assert_eq!(
        resp.headers().get("location").unwrap().to_str().unwrap(),
        "/?epic=linked"
    );

    let ids = svc.store.me_row(&sess.user_id).await.unwrap().unwrap().identities;
    assert!(
        ids.iter().any(|i| i.provider == "epic" && i.subject == epic_acct),
        "epic identity not linked to user; got {ids:?}"
    );

    cleanup_user(&pool, &sess.user_id).await;
}

/// Spins up a mock Epic (local JWKS + token endpoint minting an id_token whose
/// `sub` is `subject`) and the accounts callback router, returning a redirect-less
/// client, the callback base URL, and the `EpicOAuth` handle to mint states on.
async fn epic_link_harness(svc: Arc<Service>, subject: &str) -> (reqwest::Client, String, Arc<epic_oauth::EpicOAuth>) {
    const KID: &str = "k1";
    const CLIENT_ID: &str = "client-xyz";
    const ISSUER: &str = "https://eas.example";

    let (enc, jwks) = test_key(KID);
    let jwks_url = serve_jwks(jwks).await;

    let id_token = sign(
        &enc,
        KID,
        serde_json::json!({"iss": format!("{ISSUER}/x"), "aud": CLIENT_ID, "sub": subject, "exp": future_exp()}),
    );
    let token_body = serde_json::json!({ "id_token": id_token }).to_string();
    let token_app = axum::Router::new().route(
        "/token",
        axum::routing::post(move || {
            let body = token_body.clone();
            async move { ([(axum::http::header::CONTENT_TYPE, "application/json")], body) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let token_url = format!("http://{}/token", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, token_app).await.unwrap();
    });

    let verifier = Arc::new(
        OidcVerifier::new(
            &jwks_url,
            IssuerMatch::prefix("issuer", ISSUER).unwrap(),
            vec![CLIENT_ID.to_string()],
        )
        .unwrap(),
    );
    let oauth = Arc::new(
        epic_oauth::EpicOAuth::new(
            CLIENT_ID.into(),
            oauth_config("http://localhost/accounts/epic/callback", &token_url),
            verifier,
            svc.store.pool.clone(),
            false,
        )
        .unwrap(),
    );

    let app = epic_oauth::router(oauth.clone(), svc, roomy_login_limiter());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let base = format!("http://{addr}/accounts/epic/callback");

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    (client, base, oauth)
}

/// A LINK flow whose Epic account is already bound to a DIFFERENT user must NOT
/// read as success: the callback redirects to `/?epic=error` and the linking user
/// gains no epic identity (the false-success bug this fix closes).
#[tokio::test(flavor = "multi_thread")]
async fn epic_link_cross_user_collision_is_error() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;

    let epic_acct = format!("epicacct-{}", suffix());

    // User A already owns the Epic identity.
    let a = svc
        .register(
            format!("a-{}@test.local", suffix()),
            PW.into(),
            "A".into(),
            test_client(),
        )
        .await
        .unwrap();
    svc.link_identity(&a.user_id, "epic", &epic_acct).await.unwrap();

    // User B, logged in, tries to link the SAME Epic account.
    let b = svc
        .register(
            format!("b-{}@test.local", suffix()),
            PW.into(),
            "B".into(),
            test_client(),
        )
        .await
        .unwrap();

    let (client, base, oauth) = epic_link_harness(svc.clone(), &epic_acct).await;
    let binding = store::new_token();
    // LINK bound to B's session.
    let state = oauth
        .new_state(
            Intent::Link {
                session_token: b.token.clone(),
            },
            binding.clone(),
        )
        .await
        .unwrap();

    let resp = client
        .get(format!("{base}?code=abc&state={state}"))
        .header("Cookie", format!("epic_oauth_binding={binding}"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 303, "callback must redirect");
    assert_eq!(
        resp.headers().get("location").unwrap().to_str().unwrap(),
        "/?epic=error",
        "a cross-user collision must not report linked"
    );

    let ids = svc.store.me_row(&b.user_id).await.unwrap().unwrap().identities;
    assert!(
        !ids.iter().any(|i| i.provider == "epic"),
        "B must not gain an epic identity on collision; got {ids:?}"
    );

    cleanup_user(&pool, &a.user_id).await;
    cleanup_user(&pool, &b.user_id).await;
}

/// A LINK flow re-linking the user's OWN already-linked Epic account is
/// idempotent: `/?epic=linked` and no duplicate identity row.
#[tokio::test(flavor = "multi_thread")]
async fn epic_link_same_user_is_idempotent() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;

    let epic_acct = format!("epicacct-{}", suffix());

    let a = svc
        .register(
            format!("a-{}@test.local", suffix()),
            PW.into(),
            "A".into(),
            test_client(),
        )
        .await
        .unwrap();
    svc.link_identity(&a.user_id, "epic", &epic_acct).await.unwrap();

    let (client, base, oauth) = epic_link_harness(svc.clone(), &epic_acct).await;
    let binding = store::new_token();
    // LINK bound to A's own session.
    let state = oauth
        .new_state(
            Intent::Link {
                session_token: a.token.clone(),
            },
            binding.clone(),
        )
        .await
        .unwrap();

    let resp = client
        .get(format!("{base}?code=abc&state={state}"))
        .header("Cookie", format!("epic_oauth_binding={binding}"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 303, "callback must redirect");
    assert_eq!(
        resp.headers().get("location").unwrap().to_str().unwrap(),
        "/?epic=linked",
        "re-linking one's own identity must succeed"
    );

    let ids = svc.store.me_row(&a.user_id).await.unwrap().unwrap().identities;
    let epic_rows = ids
        .iter()
        .filter(|i| i.provider == "epic" && i.subject == epic_acct)
        .count();
    assert_eq!(epic_rows, 1, "re-link must not duplicate the identity row; got {ids:?}");

    cleanup_user(&pool, &a.user_id).await;
}

/// Backdates a state's `created_at` past the TTL so a redemption sees it as expired
/// (the shared-store equivalent of the old `take_state_at(now + TTL)` clock probe).
async fn expire_state(pool: &PgPool, state: &str) {
    sqlx::query(
        "UPDATE accounts.oauth_states SET created_at = now() - interval '11 minutes' \
         WHERE state = $1",
    )
    .bind(state)
    .execute(pool)
    .await
    .unwrap();
}

/// OAuth state is both single-use and browser-bound, now over the SHARED store. A
/// wrong/missing binding must not burn a legitimate browser's state; a single redeem
/// consumes it; an unknown state is `None`.
#[tokio::test(flavor = "multi_thread")]
async fn oauth_state_binding_is_non_consuming_and_single_use() {
    let Some(pool) = test_pool().await else { return };
    ensure_schema(&pool).await;
    let oauth = oauth_fixture(
        pool.clone(),
        "http://localhost/accounts/epic/callback",
        "http://localhost/token",
    );

    let binding = store::new_token();
    let s = oauth
        .new_state(
            Intent::Link {
                session_token: "tok".into(),
            },
            binding.clone(),
        )
        .await
        .unwrap();
    // A missing binding never consumes; a wrong binding never consumes.
    assert_eq!(oauth.take_state(&s, None).await.unwrap(), None);
    assert_eq!(oauth.take_state(&s, Some("wrong")).await.unwrap(), None);
    // The legitimate browser still redeems (the two misses above did not burn it).
    assert_eq!(
        oauth.take_state(&s, Some(&binding)).await.unwrap(),
        Some(Intent::Link {
            session_token: "tok".into()
        })
    );
    assert_eq!(
        oauth.take_state(&s, Some(&binding)).await.unwrap(),
        None,
        "state must be single-use"
    );
    assert_eq!(oauth.take_state("unknown", Some(&binding)).await.unwrap(), None);
}

/// Step 2 (949b21f follow-up) companion pair — the callback route must DISCRIMINATE
/// a genuine store outage (503) from an ordinary bad/expired `state` (400); without
/// both halves a "return 503 always" regression would pass either test alone.
///
/// This half: a state that was ALREADY redeemed once (so `take_state`'s `DELETE`
/// genuinely ran and found zero rows the second time — not the early
/// missing-binding-cookie `Ok(None)` at `epic_oauth.rs:141-143`, which the correct
/// binding cookie below rules out) must still answer 400 — proving the `Ok(None)`
/// arm (`epic_oauth.rs` `handle_callback` `Ok(None) =>` branch) is untouched by the
/// 503 fix. Dropping the `Cookie` header would give an identical 400 without the
/// `DELETE` ever running, so that shortcut can't stand in for this: the state is
/// pre-redeemed via a direct `take_state` call (not by omitting the binding) so the
/// `DELETE` observably executes and misses.
#[tokio::test(flavor = "multi_thread")]
async fn epic_callback_unknown_state_is_still_400() {
    let Some(pool) = test_pool().await else { return };
    ensure_schema(&pool).await;
    let oauth = oauth_fixture(
        pool.clone(),
        "http://localhost/accounts/epic/callback",
        "http://localhost/token",
    );
    let binding = store::new_token();
    let state = oauth
        .new_state(
            Intent::Link {
                session_token: "tok".into(),
            },
            binding.clone(),
        )
        .await
        .unwrap();
    // Redeem it directly, once, BEFORE the callback ever sees it — the row is gone
    // by the time the HTTP request below runs the SAME `DELETE ... RETURNING`, so
    // that second run genuinely misses (single-use), rather than short-circuiting on
    // the missing-binding-cookie early return.
    assert_eq!(
        oauth.take_state(&state, Some(&binding)).await.unwrap(),
        Some(Intent::Link {
            session_token: "tok".into()
        }),
        "setup: the state must redeem once before the callback re-uses it"
    );

    let base = serve_oauth_router(oauth, lazy_service()).await;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    let resp = client
        .get(format!("{base}/accounts/epic/callback?code=abc&state={state}"))
        .header("Cookie", format!("epic_oauth_binding={binding}"))
        .send()
        .await
        .unwrap();

    assert_eq!(
        resp.status().as_u16(),
        400,
        "a `WHERE`-clause miss (already-redeemed state) is bad input, not a store outage"
    );
    assert_eq!(resp.text().await.unwrap(), "invalid or expired state");
}

/// This half: a genuine query failure on `take_state`'s DELETE — an unreachable
/// Postgres, NOT a missing row — must answer 503, never the 400 the pre-949b21f code
/// gave by folding `Err` into `None`. This is the previously-wrong branch: reverting
/// `epic_oauth.rs`'s `Err(err) => 503` arm back to `Err(_) => None` (the pre-fix
/// shape) makes this test observe 400 and fail.
///
/// Deliberately DB-free (no `test_pool`/`ensure_schema`, no live Postgres at all):
/// the dead pool's `DELETE` fails at the connection layer before ever evaluating a
/// `WHERE` clause, so whether a `state` row — or a reachable database — exists
/// anywhere is irrelevant to this branch. A real-Postgres fixture here would be
/// decorative: on a machine/CI leg with no Postgres reachable, `test_pool()` would
/// return `None` and the test would early-return, and the runner would still report
/// `ok` while the 503 branch executed nothing (the exact class this repo was
/// burned by once already — a cargo-audit network failure reported as a green
/// SKIP). An arbitrary `state`/`binding` string keeps this test running everywhere.
#[tokio::test(flavor = "multi_thread")]
async fn epic_callback_state_store_error_is_503_not_400() {
    let binding = store::new_token();
    let state = store::new_token();

    // An unroutable DSN behind a SHORT acquire_timeout, exactly the
    // `dead_service_at` precedent above: sqlx retries ConnectionRefused as
    // "server starting up" and would otherwise take the 30s default acquire
    // deadline to surface as `Err`.
    const DEAD_DSN: &str = "postgres://gamebackend:gamebackend@127.0.0.1:1/epic-callback-store-error";
    let dead_pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(200))
        .connect_lazy(DEAD_DSN)
        .unwrap();
    let dead_oauth = oauth_fixture(
        dead_pool,
        "http://localhost/accounts/epic/callback",
        "http://localhost/token",
    );
    let base = serve_oauth_router(dead_oauth, lazy_service()).await;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    let resp = client
        .get(format!("{base}/accounts/epic/callback?code=abc&state={state}"))
        .header("Cookie", format!("epic_oauth_binding={binding}"))
        .send()
        .await
        .unwrap();

    assert_eq!(
        resp.status().as_u16(),
        503,
        "a genuine state-store query failure must surface as 503, not the pre-fix 400"
    );
    assert_eq!(resp.text().await.unwrap(), "internal error, try again");
}

/// The cross-replica property the old `Mutex<HashMap>` could NOT provide: a `state`
/// minted on ONE replica's pool is redeemable on a SECOND, independent pool
/// (simulating the callback LB-routing to the other replica) — exactly once. This is
/// the actual `replicas: 2` blocker Step B1 closes.
#[tokio::test(flavor = "multi_thread")]
async fn oauth_state_redeems_exactly_once_across_replicas() {
    let Some(pool_a) = test_pool().await else { return };
    ensure_schema(&pool_a).await;
    // A SECOND, fully independent pool — the "other replica" that never saw the INSERT
    // in its process memory; only the shared Postgres row ties them together.
    let dsn = std::env::var("DATABASE_URL").unwrap_or_else(|_| DEFAULT_DSN.to_string());
    let pool_b = PgPool::connect(&dsn).await.unwrap();

    let oauth_a = oauth_fixture(
        pool_a.clone(),
        "http://localhost/accounts/epic/callback",
        "http://localhost/token",
    );
    let oauth_b = oauth_fixture(
        pool_b.clone(),
        "http://localhost/accounts/epic/callback",
        "http://localhost/token",
    );

    let binding = store::new_token();
    // Replica A mints the state.
    let state = oauth_a
        .new_state(
            Intent::Link {
                session_token: "sess-xyz".into(),
            },
            binding.clone(),
        )
        .await
        .unwrap();

    // Replica B (a DIFFERENT process/pool) redeems it — impossible under the old
    // in-memory map, which lived only in replica A.
    assert_eq!(
        oauth_b.take_state(&state, Some(&binding)).await.unwrap(),
        Some(Intent::Link {
            session_token: "sess-xyz".into()
        }),
        "the OTHER replica must redeem the shared-store state"
    );
    // A second redemption on EITHER replica now yields nothing (single-redemption).
    assert_eq!(
        oauth_a.take_state(&state, Some(&binding)).await.unwrap(),
        None,
        "a second take on the minting replica must find the row already deleted"
    );
    assert_eq!(
        oauth_b.take_state(&state, Some(&binding)).await.unwrap(),
        None,
        "a second take on the redeeming replica must find the row already deleted"
    );
}

/// An expired state (its `created_at` older than the 10-min TTL) is not redeemable,
/// even with the correct binding — the TTL is enforced by the `created_at` predicate
/// in the DELETE, on whichever replica serves the callback.
#[tokio::test(flavor = "multi_thread")]
async fn oauth_state_expired_row_is_not_redeemable() {
    let Some(pool) = test_pool().await else { return };
    ensure_schema(&pool).await;
    let oauth = oauth_fixture(
        pool.clone(),
        "http://localhost/accounts/epic/callback",
        "http://localhost/token",
    );

    let binding = store::new_token();
    let state = oauth.new_state(login_intent(), binding.clone()).await.unwrap();
    expire_state(&pool, &state).await;
    assert_eq!(
        oauth.take_state(&state, Some(&binding)).await.unwrap(),
        None,
        "an expired state must not redeem even with the correct binding"
    );
    // Clean up the intentionally-orphaned expired row.
    sqlx::query("DELETE FROM accounts.oauth_states WHERE state = $1")
        .bind(&state)
        .execute(&pool)
        .await
        .unwrap();
}

fn oauth_fixture(pool: PgPool, redirect_uri: &str, token_url: &str) -> Arc<epic_oauth::EpicOAuth> {
    oauth_fixture_with(pool, redirect_uri, token_url, false)
}

fn oauth_fixture_with(
    pool: PgPool,
    redirect_uri: &str,
    token_url: &str,
    cookie_secure: bool,
) -> Arc<epic_oauth::EpicOAuth> {
    let verifier = Arc::new(
        OidcVerifier::new(
            "http://localhost/jwks",
            IssuerMatch::prefix("issuer", "https://issuer.example").unwrap(),
            vec!["aud".to_string()],
        )
        .unwrap(),
    );
    Arc::new(
        epic_oauth::EpicOAuth::new(
            "cid".into(),
            oauth_config(redirect_uri, token_url),
            verifier,
            pool,
            cookie_secure,
        )
        .unwrap(),
    )
}

/// A validated OAuth config for the fixtures — through the same
/// `EpicOAuthConfig::new` authority production parses env into, so a fixture cannot
/// carry a shape `from_vars` would reject.
fn oauth_config(redirect_uri: &str, token_url: &str) -> EpicOAuthConfig {
    EpicOAuthConfig::new(
        "sec".into(),
        redirect_uri.into(),
        "http://localhost/authorize".into(),
        token_url.into(),
    )
    .unwrap()
}

/// A sign-in bucket no test request drains, for tests that are not about the limiter.
fn roomy_login_limiter() -> Arc<crate::web::LoginLimiter> {
    let bucket = httpmw::IpLimiter::new(
        "accounts_login_test",
        accountsapi::LOGIN_LIMIT_PER_SEC,
        accountsapi::LOGIN_LIMIT_BURST,
    );
    crate::web::LoginLimiter::new(bucket, Vec::new())
}

async fn serve_oauth_router(oauth: Arc<epic_oauth::EpicOAuth>, svc: Arc<Service>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = epic_oauth::router(oauth, svc, roomy_login_limiter());
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });
    format!("http://{addr}")
}

fn oauth_state_from_start(body: &serde_json::Value) -> String {
    let authorize_url = body["authorize_url"].as_str().expect("authorize_url");
    url::Url::parse(authorize_url)
        .unwrap()
        .query_pairs()
        .find_map(|(key, value)| (key == "state").then(|| value.into_owned()))
        .expect("state query parameter")
}

#[tokio::test]
async fn oauth_redirect_uri_validation_is_startup_scoped_and_representative() {
    // The rule lives in the config parse, not in `EpicOAuth::new` — one spelling,
    // reached identically from `ProviderConfig::from_vars` and from a fixture.
    let build = |redirect: &str| {
        EpicOAuthConfig::new(
            "sec".into(),
            redirect.into(),
            "http://localhost/authorize".into(),
            "http://localhost/token".into(),
        )
    };

    for valid in [
        "https://game.example/accounts/epic/callback",
        "http://localhost:8080/accounts/epic/callback",
        "http://127.0.0.1:8082/accounts/epic/callback",
    ] {
        assert!(build(valid).is_ok(), "valid redirect rejected: {valid}");
    }
    for invalid in [
        "http://game.example/accounts/epic/callback",
        "https://game.example/wrong",
        "https://game.example/accounts/epic/callback#fragment",
    ] {
        assert!(build(invalid).is_err(), "invalid redirect accepted: {invalid}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn oauth_start_reuses_hardened_binding_cookie_for_parallel_states() {
    let Some(pool) = test_pool().await else { return };
    ensure_schema(&pool).await;
    let oauth = oauth_fixture(
        pool.clone(),
        "http://localhost/accounts/epic/callback",
        "http://localhost/token",
    );
    let svc = lazy_service_with_pool(pool.clone(), Arc::new(ArgonVerifier));
    let base = serve_oauth_router(oauth.clone(), svc.clone()).await;
    let client = reqwest::Client::new();

    let first = client.post(epic_start_url(&base)).send().await.unwrap();
    let first_cookie = first.headers().get("set-cookie").unwrap().to_str().unwrap().to_string();
    for attr in ["HttpOnly", "SameSite=Lax", "Path=/accounts", "Max-Age=600"] {
        assert!(first_cookie.split("; ").any(|part| part == attr), "{first_cookie}");
    }
    assert!(!first_cookie.contains("Domain="), "{first_cookie}");
    assert!(!first_cookie.split("; ").any(|part| part == "Secure"), "{first_cookie}");
    let cookie_pair = first_cookie.split(';').next().unwrap().to_string();
    let binding = cookie_pair
        .strip_prefix("epic_oauth_binding=")
        .expect("binding cookie")
        .to_string();
    let state_one = oauth_state_from_start(&first.json().await.unwrap());

    let second = client
        .post(epic_start_url(&base))
        .header("Cookie", &cookie_pair)
        .send()
        .await
        .unwrap();
    let second_cookie = second
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert_eq!(second_cookie.split(';').next().unwrap(), cookie_pair);
    let state_two = oauth_state_from_start(&second.json().await.unwrap());
    assert_ne!(state_one, state_two);
    assert_eq!(
        oauth.take_state(&state_one, Some(&binding)).await.unwrap(),
        Some(login_intent())
    );
    assert_eq!(
        oauth.take_state(&state_two, Some(&binding)).await.unwrap(),
        Some(login_intent())
    );

    let secure_oauth = oauth_fixture_with(
        pool.clone(),
        "http://localhost/accounts/epic/callback",
        "http://localhost/token",
        true,
    );
    let secure_base = serve_oauth_router(secure_oauth, svc).await;
    let secure = client.post(epic_start_url(&secure_base)).send().await.unwrap();
    let secure_cookie = secure.headers().get("set-cookie").unwrap().to_str().unwrap();
    assert!(
        secure_cookie.split("; ").any(|part| part == "Secure"),
        "{secure_cookie}"
    );
}

/// Extracts the `epic_oauth_binding` value the `start` handler set on the response.
fn binding_from_set_cookie(resp: &reqwest::Response) -> String {
    resp.headers()
        .get("set-cookie")
        .expect("start must set the binding cookie")
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .strip_prefix("epic_oauth_binding=")
        .expect("binding cookie name")
        .to_string()
}

/// The security-boundary regression (Step 15a): a store outage during `start`
/// with a Bearer present must NOT be folded into "no session" — that silently
/// downgrades a LINK into a LOGIN that provisions a NEW user at callback
/// (duplicate-account risk). It must fail closed with 503 (the verifier.rs
/// "503-not-401" precedent) and mint NO redeemable state. On the old code this
/// returned 200 with a LOGIN-mode state.
///
/// The oauth `state` store is given a HEALTHY pool while only the SERVICE session
/// store is dead — so the 503-vs-200 outcome discriminates correct-vs-regressed: a
/// regressed "fold into no-session" would reach `new_state`, INSERT successfully on
/// the healthy pool, and return 200. Correct behavior fails closed BEFORE `new_state`.
#[tokio::test(flavor = "multi_thread")]
async fn epic_start_store_error_is_503_and_mints_no_state() {
    let Some(pool) = test_pool().await else { return };
    ensure_schema(&pool).await;
    const DEAD_DSN: &str = "postgres://gamebackend:gamebackend@127.0.0.1:1/epic-start-store-error";
    // dead_service_at (not lazy_service_at): this test actually drives the SESSION
    // pool to an Err, and sqlx retries connection refusals until the acquire deadline —
    // without the short acquire_timeout the 503 would take the default 30s.
    let svc = dead_service_at(DEAD_DSN, Arc::new(ArgonVerifier));
    let oauth = oauth_fixture(
        pool.clone(),
        "http://localhost/accounts/epic/callback",
        "http://localhost/token",
    );
    let base = serve_oauth_router(oauth.clone(), svc).await;
    let client = reqwest::Client::new();

    let resp = client
        .post(epic_start_url(&base))
        .header("Authorization", "Bearer some-live-session")
        .send()
        .await
        .unwrap();

    assert_eq!(
        resp.status().as_u16(),
        503,
        "store outage on a LINK start must fail closed with 503 BEFORE minting a state, \
         not downgrade to LOGIN (which would INSERT on the healthy oauth pool → 200)"
    );
}

/// Happy-path LINK: a healthy store + a valid bearer session ⇒ 200 and the minted
/// state carries the NON-EMPTY session token (a genuine LINK flow bound to the
/// caller's user).
#[tokio::test(flavor = "multi_thread")]
async fn epic_start_valid_session_mints_link_state() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let sess = svc
        .register(
            format!("oauth-start-{}@test.local", suffix()),
            PW.into(),
            "Linker".into(),
            test_client(),
        )
        .await
        .unwrap();

    let oauth = oauth_fixture(
        pool.clone(),
        "http://localhost/accounts/epic/callback",
        "http://localhost/token",
    );
    let base = serve_oauth_router(oauth.clone(), svc.clone()).await;
    let client = reqwest::Client::new();

    let resp = client
        .post(epic_start_url(&base))
        .header("Authorization", format!("Bearer {}", sess.token))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let binding = binding_from_set_cookie(&resp);
    let state = oauth_state_from_start(&resp.json().await.unwrap());
    assert_eq!(
        oauth.take_state(&state, Some(&binding)).await.unwrap(),
        Some(Intent::Link {
            session_token: sess.token.clone()
        }),
        "a valid bearer must mint a LINK state carrying the caller's session token"
    );

    cleanup_user(&pool, &sess.user_id).await;
}

/// Happy-path LOGIN: no bearer ⇒ 200 and the minted state carries an EMPTY session
/// token (plain login flow, provisioning at callback). Pins the pre-existing
/// behavior so the fail-closed LINK guard didn't perturb it.
#[tokio::test(flavor = "multi_thread")]
async fn epic_start_no_bearer_mints_login_state() {
    let Some(pool) = test_pool().await else { return };
    ensure_schema(&pool).await;
    let oauth = oauth_fixture(
        pool.clone(),
        "http://localhost/accounts/epic/callback",
        "http://localhost/token",
    );
    // The start reads the client from the service's pool, so both stores are the real pool.
    let svc = lazy_service_with_pool(pool.clone(), Arc::new(ArgonVerifier));
    let base = serve_oauth_router(oauth.clone(), svc).await;
    let client = reqwest::Client::new();

    let resp = client.post(epic_start_url(&base)).send().await.unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let binding = binding_from_set_cookie(&resp);
    let state = oauth_state_from_start(&resp.json().await.unwrap());
    assert_eq!(
        oauth.take_state(&state, Some(&binding)).await.unwrap(),
        Some(login_intent()),
        "no bearer must mint a LOGIN state"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn rejected_oauth_callback_never_reaches_token_endpoint_or_consumes_state() {
    let Some(pool) = test_pool().await else { return };
    ensure_schema(&pool).await;
    let calls = Arc::new(AtomicUsize::new(0));
    let token_calls = calls.clone();
    let token_app = axum::Router::new().route(
        "/token",
        axum::routing::post(move || {
            let token_calls = token_calls.clone();
            async move {
                token_calls.fetch_add(1, Ordering::SeqCst);
                (axum::http::StatusCode::BAD_REQUEST, "rejected test code")
            }
        }),
    );
    let token_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let token_url = format!("http://{}/token", token_listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(token_listener, token_app).await.unwrap();
    });

    let oauth = oauth_fixture(pool.clone(), "http://localhost/accounts/epic/callback", &token_url);
    let binding = store::new_token();
    let state = oauth.new_state(login_intent(), binding.clone()).await.unwrap();
    let base = serve_oauth_router(oauth, lazy_service()).await;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let callback = format!("{base}/accounts/epic/callback?code=x&state={state}");

    let missing = client.get(&callback).send().await.unwrap();
    assert_eq!(missing.status().as_u16(), 400);
    let wrong = client
        .get(&callback)
        .header("Cookie", format!("epic_oauth_binding={}", store::new_token()))
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status().as_u16(), 400);
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    let matching = client
        .get(&callback)
        .header("Cookie", format!("epic_oauth_binding={binding}"))
        .send()
        .await
        .unwrap();
    assert_eq!(matching.status().as_u16(), 303);
    assert_eq!(matching.headers().get("location").unwrap(), "/?epic=error");
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let replay = client
        .get(&callback)
        .header("Cookie", format!("epic_oauth_binding={binding}"))
        .send()
        .await
        .unwrap();
    assert_eq!(replay.status().as_u16(), 400);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}
