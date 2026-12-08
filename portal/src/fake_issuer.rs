//! An in-process OIDC issuer for the portal's tests, shaped like Swarog's under
//! `/accounts/oidc`: discovery, JWKS, an authorize endpoint that grants every valid request a
//! code, the token endpoint (code grant with PKCE S256 and the client secret) and revocation.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::extract::{Form, Query, State};
use axum::http::StatusCode;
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
    /// The ID token expired an hour ago.
    pub(crate) expired: bool,
    /// The access token's `expires_in`.
    pub(crate) expires_in: Option<u64>,
    /// The token endpoint answers this status, with `{"error": "temporarily_unavailable"}` when
    /// the flag is set and an empty body otherwise.
    pub(crate) token_status: Option<(StatusCode, bool)>,
    /// The token endpoint never answers.
    pub(crate) token_stall: bool,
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
        FakeIssuer { issuer: Url::parse(&issuer).unwrap(), fake, task }
    }

    pub(crate) fn set_faults(&self, faults: Faults) {
        *self.fake.faults.lock().unwrap() = faults;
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

async fn jwks(State(fake): State<Arc<Fake>>) -> Response {
    Json(json!({ "keys": [fake.jwk] })).into_response()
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

async fn token(State(fake): State<Arc<Fake>>, Form(form): Form<HashMap<String, String>>) -> Response {
    let param = |name: &str| form.get(name).map(String::as_str);
    if param("client_id") != Some(CLIENT_ID) || param("client_secret") != Some(CLIENT_SECRET) {
        return refusal(StatusCode::UNAUTHORIZED, "invalid_client");
    }
    if param("grant_type") != Some("authorization_code") {
        return refusal(StatusCode::BAD_REQUEST, "unsupported_grant_type");
    }
    let (stall, status) = {
        let faults = fake.faults.lock().unwrap();
        (faults.token_stall, faults.token_status)
    };
    if stall {
        tokio::time::sleep(Duration::from_secs(600)).await;
    }
    if let Some((status, json)) = status {
        return if json { refusal(status, "temporarily_unavailable") } else { status.into_response() };
    }
    let grant = param("code").and_then(|code| fake.codes.lock().unwrap().remove(code));
    let Some(grant) = grant.filter(|grant| {
        param("redirect_uri") == Some(grant.redirect_uri.as_str())
            && param("code_verifier").map(challenge).as_deref() == Some(grant.challenge.as_str())
    }) else {
        return refusal(StatusCode::BAD_REQUEST, "invalid_grant");
    };
    let iat = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    let faults = fake.faults.lock().unwrap();
    let claims = json!({
        "iss": faults.issuer.as_deref().unwrap_or(&fake.issuer),
        "sub": "player-1",
        "aud": faults.audience.as_deref().unwrap_or(CLIENT_ID),
        "iat": iat,
        "exp": if faults.expired { iat - 3600 } else { iat + 900 },
        "auth_time": iat,
        "nonce": faults.nonce.as_ref().or(grant.nonce.as_ref()),
        "preferred_username": HANDLE,
    });
    let mut header = Header::new(Algorithm::ES256);
    header.typ = Some(faults.typ.as_deref().unwrap_or("JWT").to_string());
    header.kid = Some(faults.kid.as_deref().unwrap_or(KID).to_string());
    let id_token = encode(&header, &claims, &fake.key).unwrap();
    Json(json!({
        "access_token": random_token(),
        "token_type": "Bearer",
        "expires_in": faults.expires_in.unwrap_or(900),
        "refresh_token": random_token(),
        "id_token": id_token,
    }))
    .into_response()
}

async fn revoke() -> StatusCode {
    StatusCode::OK
}
