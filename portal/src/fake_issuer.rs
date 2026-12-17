//! An in-process OIDC issuer for the portal's tests, shaped like Swarog's under
//! `/accounts/oidc`: discovery, JWKS, an authorize endpoint that grants every valid request a
//! code, the token endpoint (code grant with PKCE S256, refresh and token exchange, each with the
//! client secret; `client_credentials` for the anonymous client) and revocation.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::extract::{Form, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
use ring::rand::SystemRandom;
use ring::signature::{EcdsaKeyPair, KeyPair as _, ECDSA_P256_SHA256_FIXED_SIGNING};
use serde_json::json;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use url::Url;

use crate::auth::challenge;
use crate::session::random_token;

pub(crate) const CLIENT_ID: &str = "lore-portal";
pub(crate) const CLIENT_SECRET: &str = "portal-secret-value";
pub(crate) const HANDLE: &str = "aiko.tanaka";
/// The `sub` of every ID token: the signed-in user's id.
pub(crate) const USER_ID: &str = "user-1";
/// The `sid` of every ID token unless overridden or omitted by `Faults`.
pub(crate) const SESSION_ID: &str = "00000000-0000-4000-a000-000000000001";
/// The anonymous client: its only grant is `client_credentials`.
pub(crate) const PUBLIC_CLIENT_ID: &str = "lore-anonymous";
pub(crate) const PUBLIC_CLIENT_SECRET: &str = "anonymous-secret-value";
/// How every anonymous repository token the fake mints starts.
pub(crate) const REPO_TOKEN_PREFIX: &str = "anon-repo-";
/// The resource template the fake admits, as Swarog's authz does: the one test configurations set.
pub(crate) const RESOURCE_TEMPLATE: &str = "https://swarog.example/lore/repo/{id}";
/// A repository the signed-in user may not read: its exchange is `access_denied`.
pub(crate) const REPO_DENIED: &str = "dddddddddddddddddddddddddddddddd";
/// A repository the issuer does not know: its exchange is `invalid_target`.
pub(crate) const REPO_UNKNOWN: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
const TOKEN_EXCHANGE: &str = "urn:ietf:params:oauth:grant-type:token-exchange";
const TOKEN_TYPE_ACCESS: &str = "urn:ietf:params:oauth:token-type:access_token";
const KID: &str = "fake-key-1";

/// What the token endpoint answers instead of the right values.
#[derive(Default)]
pub(crate) struct Faults {
    /// The ID token's `nonce`.
    pub(crate) nonce: Option<String>,
    /// The ID token's `aud`.
    pub(crate) audience: Option<String>,
    /// The ID token's header `typ`.
    pub(crate) typ: Option<String>,
    /// The ID token's `iss`.
    pub(crate) issuer: Option<String>,
    /// The ID token's header `kid`.
    pub(crate) kid: Option<String>,
    /// The ID token's `sub`.
    pub(crate) sub: Option<String>,
    /// The ID token's `sid` (defaults to [`SESSION_ID`] unless `omit_sid` is true).
    pub(crate) sid: Option<String>,
    /// Omit `sid` from the ID token claims.
    pub(crate) omit_sid: bool,
    /// The ID token expired an hour ago.
    pub(crate) expired: bool,
    /// The access token's `expires_in`.
    pub(crate) expires_in: Option<u64>,
    /// The token endpoint answers this status, with `{"error": <code>}` when a code is given and
    /// an empty body otherwise.
    pub(crate) token_status: Option<(StatusCode, Option<&'static str>)>,
    /// The token endpoint never answers.
    pub(crate) token_stall: bool,
    /// Every refresh is `invalid_grant`.
    pub(crate) refuse_refresh: bool,
    /// An exchanged token's `expires_in`.
    pub(crate) exchange_expires_in: Option<u64>,
}

struct Grant {
    challenge: String,
    nonce: Option<String>,
    redirect_uri: String,
}

struct Fake {
    issuer: String,
    key: EncodingKey,
    jwk: serde_json::Value,
    codes: Mutex<HashMap<String, Grant>>,
    faults: Mutex<Faults>,
    access_tokens: Mutex<HashSet<String>>,
    refresh_tokens: Mutex<HashSet<String>>,
    revoked: Mutex<Vec<String>>,
    refreshes: AtomicUsize,
    exchanges: AtomicUsize,
    /// The repositories (hex ids) the anonymous client holds `public-viewer` on.
    public: Mutex<HashSet<String>>,
    anonymous: AtomicUsize,
    /// The `X-Forwarded-For` of every token and JWKS request, oldest first.
    forwarded: Mutex<Vec<Option<String>>>,
}

/// A running fake issuer; dropping it stops the server.
pub(crate) struct FakeIssuer {
    pub(crate) issuer: Url,
    fake: Arc<Fake>,
    task: JoinHandle<()>,
}

impl Drop for FakeIssuer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeIssuer {
    pub(crate) async fn start() -> FakeIssuer {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng).unwrap();
        // An uncompressed P-256 point: 0x04, then x and y.
        let point = pair.public_key().as_ref();
        let jwk = json!({
            "kty": "EC", "crv": "P-256", "alg": "ES256", "use": "sig", "kid": KID,
            "x": URL_SAFE_NO_PAD.encode(&point[1..33]),
            "y": URL_SAFE_NO_PAD.encode(&point[33..65]),
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let issuer = format!("http://{}/accounts/oidc", listener.local_addr().unwrap());
        let fake = Arc::new(Fake {
            issuer: issuer.clone(),
            key: EncodingKey::from_ec_der(pkcs8.as_ref()),
            jwk,
            codes: Mutex::new(HashMap::new()),
            faults: Mutex::new(Faults::default()),
            access_tokens: Mutex::new(HashSet::new()),
            refresh_tokens: Mutex::new(HashSet::new()),
            revoked: Mutex::new(Vec::new()),
            refreshes: AtomicUsize::new(0),
            exchanges: AtomicUsize::new(0),
            public: Mutex::new(HashSet::new()),
            anonymous: AtomicUsize::new(0),
            forwarded: Mutex::new(Vec::new()),
        });
        let app = Router::new()
            .route("/accounts/oidc/.well-known/openid-configuration", get(discovery))
            .route("/accounts/oidc/jwks", get(jwks))
            .route("/accounts/oidc/authorize", get(authorize))
            .route("/accounts/oidc/token", post(token))
            .route("/accounts/oidc/revoke", post(revoke))
            .with_state(fake.clone());
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        FakeIssuer {
            issuer: Url::parse(&issuer).unwrap(),
            fake,
            task,
        }
    }

    pub(crate) fn set_faults(&self, faults: Faults) {
        *self.fake.faults.lock().unwrap() = faults;
    }

    /// A live login access token, as a code grant would answer it.
    pub(crate) fn mint_login(&self) -> String {
        let token = random_token();
        self.fake.access_tokens.lock().unwrap().insert(token.clone());
        token
    }

    /// How many refresh grants the token endpoint saw.
    pub(crate) fn refreshes(&self) -> usize {
        self.fake.refreshes.load(Ordering::SeqCst)
    }

    /// How many token exchanges the token endpoint saw.
    pub(crate) fn exchanges(&self) -> usize {
        self.fake.exchanges.load(Ordering::SeqCst)
    }

    /// Makes `repositories` (hex ids) the ones the anonymous client may read.
    pub(crate) fn set_public(&self, repositories: &[&str]) {
        *self.fake.public.lock().unwrap() = repositories.iter().map(ToString::to_string).collect();
    }

    /// How many `client_credentials` grants the token endpoint saw.
    pub(crate) fn anonymous(&self) -> usize {
        self.fake.anonymous.load(Ordering::SeqCst)
    }

    /// The `X-Forwarded-For` of every token and JWKS request since the last call, oldest first.
    pub(crate) fn take_forwarded(&self) -> Vec<Option<String>> {
        std::mem::take(&mut *self.fake.forwarded.lock().unwrap())
    }

    /// Every token revoked so far, oldest first.
    pub(crate) fn revoked(&self) -> Vec<String> {
        self.fake.revoked.lock().unwrap().clone()
    }
}

/// An issuer that accepts connections and never answers; dropping the handle stops it.
pub(crate) async fn silent_issuer() -> (Url, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!("http://{}/accounts/oidc", listener.local_addr().unwrap())).unwrap();
    let task = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            held.push(socket);
        }
    });
    (url, task)
}

async fn discovery(State(fake): State<Arc<Fake>>) -> Response {
    let issuer = &fake.issuer;
    Json(json!({
        "issuer": issuer,
        "jwks_uri": format!("{issuer}/jwks"),
        "authorization_endpoint": format!("{issuer}/authorize"),
        "token_endpoint": format!("{issuer}/token"),
        "revocation_endpoint": format!("{issuer}/revoke"),
        "response_types_supported": ["code"],
        "code_challenge_methods_supported": ["S256"],
        "id_token_signing_alg_values_supported": ["ES256"],
    }))
    .into_response()
}

async fn jwks(State(fake): State<Arc<Fake>>, headers: HeaderMap) -> Response {
    record_forwarded(&fake, &headers);
    Json(json!({ "keys": [fake.jwk] })).into_response()
}

fn record_forwarded(fake: &Fake, headers: &HeaderMap) {
    let forwarded = headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    fake.forwarded.lock().unwrap().push(forwarded);
}

async fn authorize(State(fake): State<Arc<Fake>>, Query(query): Query<HashMap<String, String>>) -> Response {
    let param = |name: &str| query.get(name).map(String::as_str);
    let valid = param("response_type") == Some("code")
        && param("client_id") == Some(CLIENT_ID)
        && param("scope") == Some("openid")
        && param("code_challenge_method") == Some("S256");
    let (Some(redirect_uri), Some(challenge), true) = (param("redirect_uri"), param("code_challenge"), valid) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let code = random_token();
    let grant = Grant {
        challenge: challenge.to_string(),
        nonce: param("nonce").map(str::to_string),
        redirect_uri: redirect_uri.to_string(),
    };
    fake.codes.lock().unwrap().insert(code.clone(), grant);
    let mut back = Url::parse(redirect_uri).unwrap();
    back.query_pairs_mut().append_pair("code", &code);
    if let Some(state) = param("state") {
        back.query_pairs_mut().append_pair("state", state);
    }
    Redirect::to(back.as_str()).into_response()
}

fn refusal(status: StatusCode, error: &str) -> Response {
    (status, Json(json!({ "error": error }))).into_response()
}

async fn token(
    State(fake): State<Arc<Fake>>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    record_forwarded(&fake, &headers);
    let param = |name: &str| form.get(name).map(String::as_str);
    let anonymous =
        param("client_id") == Some(PUBLIC_CLIENT_ID) && param("client_secret") == Some(PUBLIC_CLIENT_SECRET);
    if !anonymous && (param("client_id") != Some(CLIENT_ID) || param("client_secret") != Some(CLIENT_SECRET)) {
        return refusal(StatusCode::UNAUTHORIZED, "invalid_client");
    }
    let (stall, status) = {
        let faults = fake.faults.lock().unwrap();
        (faults.token_stall, faults.token_status)
    };
    if stall {
        tokio::time::sleep(Duration::from_secs(600)).await;
    }
    if let Some((status, error)) = status {
        return match error {
            Some(error) => refusal(status, error),
            None => status.into_response(),
        };
    }
    if anonymous {
        return match param("grant_type") {
            Some("client_credentials") => anonymous_grant(&fake, &form),
            _ => refusal(StatusCode::BAD_REQUEST, "unauthorized_client"),
        };
    }
    match param("grant_type") {
        Some("authorization_code") => code_grant(&fake, &form),
        Some("refresh_token") => refresh_grant(&fake, &form),
        Some(TOKEN_EXCHANGE) => exchange_grant(&fake, &form),
        _ => refusal(StatusCode::BAD_REQUEST, "unsupported_grant_type"),
    }
}

/// A fresh login: an access token and a refresh token the fake remembers as live.
fn login(fake: &Fake, faults: &Faults) -> serde_json::Value {
    let access_token = random_token();
    let refresh_token = random_token();
    fake.access_tokens.lock().unwrap().insert(access_token.clone());
    fake.refresh_tokens.lock().unwrap().insert(refresh_token.clone());
    json!({
        "access_token": access_token,
        "token_type": "Bearer",
        "expires_in": faults.expires_in.unwrap_or(900),
        "refresh_token": refresh_token,
    })
}

fn code_grant(fake: &Fake, form: &HashMap<String, String>) -> Response {
    let param = |name: &str| form.get(name).map(String::as_str);
    let grant = param("code").and_then(|code| fake.codes.lock().unwrap().remove(code));
    let Some(grant) = grant.filter(|grant| {
        param("redirect_uri") == Some(grant.redirect_uri.as_str())
            && param("code_verifier").map(challenge).as_deref() == Some(grant.challenge.as_str())
    }) else {
        return refusal(StatusCode::BAD_REQUEST, "invalid_grant");
    };
    let iat = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    let faults = fake.faults.lock().unwrap();
    let sid = if faults.omit_sid {
        None
    } else {
        Some(faults.sid.as_deref().unwrap_or(SESSION_ID))
    };
    let mut claims = json!({
        "iss": faults.issuer.as_deref().unwrap_or(&fake.issuer),
        "sub": faults.sub.as_deref().unwrap_or(USER_ID),
        "aud": faults.audience.as_deref().unwrap_or(CLIENT_ID),
        "iat": iat,
        "exp": if faults.expired { iat - 3600 } else { iat + 900 },
        "auth_time": iat,
        "nonce": faults.nonce.as_ref().or(grant.nonce.as_ref()),
        "preferred_username": HANDLE,
    });
    if let Some(sid) = sid {
        claims["sid"] = json!(sid);
    }
    let mut header = Header::new(Algorithm::ES256);
    header.typ = Some(faults.typ.as_deref().unwrap_or("JWT").to_string());
    header.kid = Some(faults.kid.as_deref().unwrap_or(KID).to_string());
    let mut answer = login(fake, &faults);
    answer["id_token"] = json!(encode(&header, &claims, &fake.key).unwrap());
    Json(answer).into_response()
}

/// Rotates a live refresh token, unless the faults refuse every refresh.
fn refresh_grant(fake: &Fake, form: &HashMap<String, String>) -> Response {
    fake.refreshes.fetch_add(1, Ordering::SeqCst);
    let faults = fake.faults.lock().unwrap();
    let live = form
        .get("refresh_token")
        .is_some_and(|token| fake.refresh_tokens.lock().unwrap().remove(token));
    if faults.refuse_refresh || !live {
        return refusal(StatusCode::BAD_REQUEST, "invalid_grant");
    }
    Json(login(fake, &faults)).into_response()
}

/// A live access token for a token of the resource [`RESOURCE_TEMPLATE`] renders for
/// [`REPO_DENIED`] (`access_denied`), for [`REPO_UNKNOWN`] (`invalid_target`) or for any other
/// id (granted); a resource the template does not admit, a bare id among them, is `invalid_target`.
fn exchange_grant(fake: &Fake, form: &HashMap<String, String>) -> Response {
    fake.exchanges.fetch_add(1, Ordering::SeqCst);
    let param = |name: &str| form.get(name).map(String::as_str);
    let live = param("subject_token").is_some_and(|token| fake.access_tokens.lock().unwrap().contains(token));
    if param("subject_token_type") != Some(TOKEN_TYPE_ACCESS) || !live {
        return refusal(StatusCode::BAD_REQUEST, "invalid_grant");
    }
    match param("resource").and_then(resource_id) {
        Some(REPO_DENIED) => refusal(StatusCode::BAD_REQUEST, "access_denied"),
        Some(REPO_UNKNOWN) | None => refusal(StatusCode::BAD_REQUEST, "invalid_target"),
        Some(_) => Json(json!({
            "access_token": random_token(),
            "token_type": "Bearer",
            "expires_in": fake.faults.lock().unwrap().exchange_expires_in.unwrap_or(900),
            "issued_token_type": TOKEN_TYPE_ACCESS,
        }))
        .into_response(),
    }
}

/// The anonymous client's token for a `resource` the client holds `public-viewer` on; any other
/// `resource`, or none, is `access_denied`.
fn anonymous_grant(fake: &Fake, form: &HashMap<String, String>) -> Response {
    fake.anonymous.fetch_add(1, Ordering::SeqCst);
    let public = fake.public.lock().unwrap();
    let granted = form
        .get("resource")
        .and_then(|resource| resource_id(resource))
        .filter(|id| public.contains(*id));
    let Some(id) = granted else {
        return refusal(StatusCode::BAD_REQUEST, "access_denied");
    };
    let token = format!("{REPO_TOKEN_PREFIX}{id}-{}", random_token());
    Json(json!({
        "access_token": token,
        "token_type": "Bearer",
        "expires_in": fake.faults.lock().unwrap().exchange_expires_in.unwrap_or(900),
    }))
    .into_response()
}

/// The id `resource` holds in [`RESOURCE_TEMPLATE`]'s placeholder, as authz reads it: 1 to 64
/// lowercase hex digits, else `None`.
fn resource_id(resource: &str) -> Option<&str> {
    let (prefix, suffix) = RESOURCE_TEMPLATE.split_once("{id}")?;
    let id = resource.strip_prefix(prefix)?.strip_suffix(suffix)?;
    let hex = id.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
    (!id.is_empty() && id.len() <= 64 && hex).then_some(id)
}

/// Records the token and forgets it as a refresh token (RFC 7009: always 200 for its client).
async fn revoke(State(fake): State<Arc<Fake>>, Form(form): Form<HashMap<String, String>>) -> Response {
    let param = |name: &str| form.get(name).map(String::as_str);
    if param("client_id") != Some(CLIENT_ID) || param("client_secret") != Some(CLIENT_SECRET) {
        return refusal(StatusCode::UNAUTHORIZED, "invalid_client");
    }
    if let Some(token) = param("token") {
        fake.refresh_tokens.lock().unwrap().remove(token);
        fake.revoked.lock().unwrap().push(token.to_string());
    }
    StatusCode::OK.into_response()
}
