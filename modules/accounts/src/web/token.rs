//! `POST /accounts/oidc/token`: the token endpoint. A client authenticates (a confidential one
//! with its secret, a public one by `client_id` alone), then exchanges an authorization code
//! with its PKCE verifier, polls a device code (RFC 8628 §3.4), rotates a refresh token of its
//! own families, or exchanges an access token of its own for a resource token (RFC 8693), the
//! last a public or a confidential client alike; a confidential client gets a service token of
//! its own for a resource server (RFC 6749 §4.4).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;

use accountsapi::grant_types::{AUTHORIZATION_CODE, CLIENT_CREDENTIALS, DEVICE_CODE, REFRESH_TOKEN, TOKEN_EXCHANGE};
use accountsapi::scopes::OPENID;
use accountsapi::TOKEN_TYPE_ACCESS;
use authzapi::{Principal, PrincipalKind, ResourceAccess, MAX_RESOURCE_AUDIENCE_BYTES};
use axum::body::Bytes;
use axum::extract::{ConnectInfo, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use opsapi::{Error, Status};
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::PgConnection;

use super::Web;
use crate::clients::TokenClient;
use crate::codes::RedeemedGrant;
use crate::device_codes::DevicePoll;
use crate::jwt::{AccessClaims, IdClaimsParams, ResourceAnswer, ServiceClaims, Tokens};
use crate::secret::{ct_eq, digest};
use crate::{client_id_within_cap, internal, RefreshPresenter, Service};

pub(crate) const TOKEN: &str = "/accounts/oidc/token";
pub(crate) const TOKEN_TYPE_PAT: &str = "urn:swarog:params:oauth:token-type:pat";
pub(crate) const MAX_TOKEN_BODY_BYTES: usize = 8 * 1024;
const MIN_VERIFIER_CHARS: usize = 43;
const MAX_VERIFIER_CHARS: usize = 128;

/// An RFC 6749 §5.2 error answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TokenError {
    InvalidRequest,
    /// `basic`: the request authenticated with a Basic header, so the 401 challenges it.
    InvalidClient {
        basic: bool,
    },
    InvalidGrant,
    UnauthorizedClient,
    UnsupportedGrantType,
    InvalidScope,
    /// RFC 8707 §2: a token exchange or a client credentials grant names no resource, or one no
    /// resource server serves.
    InvalidTarget,
    /// RFC 8628 §3.5: the device code is not approved or denied yet.
    AuthorizationPending,
    /// RFC 8628 §3.5: polled sooner than its interval.
    SlowDown,
    /// RFC 8628 §3.5: the user denied the device code; on a token exchange, authz does not
    /// let the subject's user have the resource, and on a client credentials grant the client.
    AccessDenied,
    /// RFC 8628 §3.5: the device code expired, or its approving browser session ended.
    ExpiredToken,
    /// The subject's account or its parent is suspended: `invalid_grant` described by
    /// [`accountsapi::ACCOUNT_SUSPENDED`].
    AccountSuspended,
    /// The database failed; never folded into a client error.
    Unavailable,
    /// authz answered a list-only token (`authzapi::ResourceAccess::Listing`) for one resource,
    /// which it never does: `server_error`. Logged where it is answered.
    ListOnly,
    /// The caller's sign-in bucket is empty: 429 `invalid_request`, answered before any work.
    Limited,
}

impl TokenError {
    /// A failed client authentication or grant, the guesses the sign-in limiter charges; a
    /// device poll's `authorization_pending` or `slow_down` is not one.
    pub(crate) fn charged(self) -> bool {
        matches!(self, TokenError::InvalidClient { .. } | TokenError::InvalidGrant)
    }
}

impl IntoResponse for TokenError {
    fn into_response(self) -> Response {
        let (status, error) = match self {
            TokenError::InvalidRequest => (StatusCode::BAD_REQUEST, "invalid_request"),
            TokenError::InvalidClient { .. } => (StatusCode::UNAUTHORIZED, "invalid_client"),
            TokenError::InvalidGrant | TokenError::AccountSuspended => (StatusCode::BAD_REQUEST, "invalid_grant"),
            TokenError::UnauthorizedClient => (StatusCode::BAD_REQUEST, "unauthorized_client"),
            TokenError::UnsupportedGrantType => (StatusCode::BAD_REQUEST, "unsupported_grant_type"),
            TokenError::InvalidScope => (StatusCode::BAD_REQUEST, "invalid_scope"),
            TokenError::InvalidTarget => (StatusCode::BAD_REQUEST, "invalid_target"),
            TokenError::AuthorizationPending => (StatusCode::BAD_REQUEST, "authorization_pending"),
            TokenError::SlowDown => (StatusCode::BAD_REQUEST, "slow_down"),
            TokenError::AccessDenied => (StatusCode::BAD_REQUEST, "access_denied"),
            TokenError::ExpiredToken => (StatusCode::BAD_REQUEST, "expired_token"),
            TokenError::Unavailable => (StatusCode::SERVICE_UNAVAILABLE, "temporarily_unavailable"),
            TokenError::ListOnly => (StatusCode::INTERNAL_SERVER_ERROR, "server_error"),
            TokenError::Limited => (StatusCode::TOO_MANY_REQUESTS, "invalid_request"),
        };
        let body = match self {
            TokenError::AccountSuspended => {
                serde_json::json!({ "error": error, "error_description": accountsapi::ACCOUNT_SUSPENDED })
            }
            _ => serde_json::json!({ "error": error }),
        };
        let mut resp = no_store((status, Json(body)).into_response());
        if self == (TokenError::InvalidClient { basic: true }) {
            resp.headers_mut().insert(
                header::WWW_AUTHENTICATE,
                HeaderValue::from_static("Basic realm=\"accounts\""),
            );
        }
        if self == TokenError::Limited {
            resp.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
        }
        resp
    }
}

pub(crate) fn no_store(mut resp: Response) -> Response {
    let h = resp.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    resp
}

pub(crate) fn unavailable(what: &str, e: impl std::fmt::Display) -> TokenError {
    tracing::error!(err = %e, "token: {what} failed");
    TokenError::Unavailable
}

/// A failure of the mint core or the rotation: a store failure is 503, a suspended account
/// [`TokenError::AccountSuspended`], every other refusal `invalid_grant`.
fn grant_error(what: &str, e: Error) -> TokenError {
    match e.status {
        Status::Internal | Status::Unavailable => unavailable(what, e),
        Status::Unauthorized if e.msg == accountsapi::ACCOUNT_SUSPENDED => TokenError::AccountSuspended,
        _ => TokenError::InvalidGrant,
    }
}

/// Whether the request's `Content-Type` is `mime`, its parameters aside.
pub(crate) fn has_content_type(headers: &HeaderMap, mime: &str) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case(mime))
}

/// The parameters of a form body; an empty value counts as absent (RFC 6749 §3.1), and a
/// parameter sent twice is `None` (§3.2).
pub(crate) fn parse_form(headers: &HeaderMap, body: &[u8]) -> Option<HashMap<String, String>> {
    if !has_content_type(headers, "application/x-www-form-urlencoded") {
        return None;
    }
    let mut form = HashMap::new();
    for (name, value) in url::form_urlencoded::parse(body) {
        if value.is_empty() {
            continue;
        }
        if form.insert(name.into_owned(), value.into_owned()).is_some() {
            return None;
        }
    }
    Some(form)
}

/// One `application/x-www-form-urlencoded` component: `+` is a space, `%XX` a byte.
fn form_decode(s: &str) -> Option<String> {
    let mut out = Vec::with_capacity(s.len());
    let mut bytes = s.bytes();
    while let Some(b) = bytes.next() {
        match b {
            b'+' => out.push(b' '),
            b'%' => {
                let hi = char::from(bytes.next()?).to_digit(16)?;
                let lo = char::from(bytes.next()?).to_digit(16)?;
                out.push(u8::try_from(hi * 16 + lo).ok()?);
            }
            _ => out.push(b),
        }
    }
    String::from_utf8(out).ok()
}

/// The `client_secret_basic` credentials of `headers`: `None` without a Basic header,
/// `Some(None)` for one that does not decode.
fn basic_credentials(headers: &HeaderMap) -> Option<Option<(String, String)>> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, encoded) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("Basic") {
        return None;
    }
    let decoded = STANDARD
        .decode(encoded.trim())
        .ok()
        .and_then(|b| String::from_utf8(b).ok());
    Some(decoded.and_then(|pair| {
        let (id, secret) = pair.split_once(':')?;
        Some((form_decode(id)?, form_decode(secret)?))
    }))
}

/// Authenticates the client of a `/token` or `/revoke` request (RFC 6749 §2.3): a
/// confidential client by `client_secret_basic` or `client_secret_post`, a public one by
/// `client_id` alone. Two methods in one request is `invalid_request`; an unknown client, a
/// missing or wrong secret, or a secret sent for a public client is `invalid_client`.
pub(crate) async fn authenticate_client(
    svc: &Service,
    headers: &HeaderMap,
    form: &HashMap<String, String>,
) -> Result<TokenClient, TokenError> {
    let body_id = form.get("client_id");
    let body_secret = form.get("client_secret");
    let (client_id, secret, basic) = match basic_credentials(headers) {
        Some(_) if body_secret.is_some() => return Err(TokenError::InvalidRequest),
        Some(None) => return Err(TokenError::InvalidClient { basic: true }),
        Some(Some((id, _))) if body_id.is_some_and(|b| *b != id) => return Err(TokenError::InvalidRequest),
        Some(Some((id, secret))) => (id, Some(secret), true),
        None => {
            let Some(id) = body_id else {
                return Err(TokenError::InvalidClient { basic: false });
            };
            (id.clone(), body_secret.cloned(), false)
        }
    };
    client_by_credentials(svc, &client_id, secret.as_deref())
        .await?
        .ok_or(TokenError::InvalidClient { basic })
}

/// The client `client_id` names when `secret` authenticates it: a confidential client's secret,
/// or none for a public client. `None` for an id over the cap, a secret over
/// [`accountsapi::MAX_CLIENT_SECRET_BYTES`], an unknown client, a wrong secret, a missing one or
/// one sent for a public client.
async fn client_by_credentials(
    svc: &Service,
    client_id: &str,
    secret: Option<&str>,
) -> Result<Option<TokenClient>, TokenError> {
    if !client_id_within_cap(client_id) || secret.is_some_and(|s| s.len() > accountsapi::MAX_CLIENT_SECRET_BYTES) {
        return Ok(None);
    }
    let client = match svc.store.token_client(client_id).await {
        Ok(Some(client)) => client,
        Ok(None) => return Ok(None),
        Err(e) => return Err(unavailable("client lookup", e)),
    };
    let authenticated = match (&client.secret_digest, secret) {
        (Some(stored), Some(secret)) => ct_eq(digest(secret).as_bytes(), stored.as_bytes()),
        (None, None) => true,
        _ => false,
    };
    Ok(authenticated.then_some(client))
}

#[derive(Serialize)]
struct TokenResponse {
    access_token: String,
    token_type: &'static str,
    expires_in: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    refresh_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scope: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    id_token: Option<String>,
    /// RFC 8693 §2.2.1: the type of a token exchange's token, absent for the other grants.
    #[serde(skip_serializing_if = "Option::is_none")]
    issued_token_type: Option<&'static str>,
}

impl TokenResponse {
    fn new(session: accountsapi::Session) -> TokenResponse {
        TokenResponse {
            access_token: session.token,
            token_type: "Bearer",
            expires_in: session.access_expires_in_secs,
            refresh_token: Some(session.refresh_token).filter(|t| !t.is_empty()),
            scope: None,
            id_token: None,
            issued_token_type: None,
        }
    }
}

/// `POST /accounts/oidc/token`.
pub(crate) async fn token(
    State(web): State<Arc<Web>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if web.limiter.exhausted(peer, &headers) {
        return TokenError::Limited.into_response();
    }
    let answer = match parse_form(&headers, &body) {
        Some(form) => grant(&web.svc, &headers, &form).await,
        None => Err(TokenError::InvalidRequest),
    };
    match answer {
        Ok(ok) => no_store(Json(ok).into_response()),
        Err(error) => {
            if error.charged() {
                web.limiter.charge(peer, &headers);
            }
            error.into_response()
        }
    }
}

async fn grant(
    svc: &Service,
    headers: &HeaderMap,
    form: &HashMap<String, String>,
) -> Result<TokenResponse, TokenError> {
    let Some(grant_type) = form.get("grant_type") else {
        return Err(TokenError::InvalidRequest);
    };
    let client = authenticate_client(svc, headers, form).await?;
    let listed = |grant: &str| client.grant_types.iter().any(|g| g == grant);
    match grant_type.as_str() {
        AUTHORIZATION_CODE if listed(AUTHORIZATION_CODE) => code_grant(svc, &client, form).await,
        REFRESH_TOKEN if listed(REFRESH_TOKEN) => refresh_grant(svc, &client, form).await,
        DEVICE_CODE if listed(DEVICE_CODE) && client.secret_digest.is_none() => device_grant(svc, &client, form).await,
        TOKEN_EXCHANGE if listed(TOKEN_EXCHANGE) => exchange_grant(svc, &client, form).await,
        CLIENT_CREDENTIALS if listed(CLIENT_CREDENTIALS) && client.secret_digest.is_some() => {
            client_credentials_grant(svc, &client, form).await
        }
        AUTHORIZATION_CODE | REFRESH_TOKEN | DEVICE_CODE | TOKEN_EXCHANGE | CLIENT_CREDENTIALS => {
            Err(TokenError::UnauthorizedClient)
        }
        _ => Err(TokenError::UnsupportedGrantType),
    }
}

async fn refresh_grant(
    svc: &Service,
    client: &TokenClient,
    form: &HashMap<String, String>,
) -> Result<TokenResponse, TokenError> {
    let Some(refresh_token) = form.get("refresh_token") else {
        return Err(TokenError::InvalidRequest);
    };
    let session = svc
        .refresh_as(refresh_token.clone(), RefreshPresenter::Client(&client.client_id))
        .await
        .map_err(|e| grant_error("refresh", e))?;
    Ok(TokenResponse::new(session))
}

/// A token exchange (RFC 8693) by a public or a confidential client: its own access token
/// `subject_token` for a token of the one `resource`. The request and the subject are checked
/// first (the subject against the token state, [`Tokens::verify_subject`]), then authz answers the
/// resource OUTSIDE any accounts transaction, so no accounts row stays locked while authz is
/// asked; then [`mint_exchange_tx`] re-checks and mints in one transaction. The token carries
/// authz's audience and grant as answered; accounts reads no kind or action. No refresh token,
/// and the family's own token state is left as it was.
async fn exchange_grant(
    svc: &Service,
    client: &TokenClient,
    form: &HashMap<String, String>,
) -> Result<TokenResponse, TokenError> {
    let param = |name: &str| form.get(name).map(String::as_str);
    if param("requested_token_type").is_some_and(|t| t != TOKEN_TYPE_ACCESS) {
        return Err(TokenError::InvalidRequest);
    }
    match param("subject_token_type") {
        Some(TOKEN_TYPE_ACCESS) => exchange_access_grant(svc, client, form).await,
        Some(TOKEN_TYPE_PAT) => exchange_pat_grant(svc, client, form).await,
        _ => Err(TokenError::InvalidRequest),
    }
}

async fn query_resource_access(svc: &Service, user_id: &str, resource: &str) -> Result<ResourceAnswer, TokenError> {
    let Some(authz) = svc.authz.get() else {
        tracing::error!("token: a token exchange needs authz, and this process resolved no authz query");
        return Err(TokenError::Unavailable);
    };
    let principal = Principal {
        kind: PrincipalKind::User,
        id: user_id.to_string(),
    };
    match authz.resource_access(principal, resource.to_string()).await {
        Ok(ResourceAccess::Granted {
            audience,
            root_domains,
            grant,
        }) => Ok(ResourceAnswer {
            audience,
            root_domains,
            grant: Some(grant),
        }),
        Ok(ResourceAccess::NotAResource) => Err(TokenError::InvalidTarget),
        Ok(ResourceAccess::Denied) => Err(TokenError::AccessDenied),
        Ok(ResourceAccess::Listing { audience, .. }) => {
            tracing::error!(%audience, "token: authz answered a resource with a list-only token");
            Err(TokenError::ListOnly)
        }
        Err(e) => Err(unavailable("authz resource access", e)),
    }
}

async fn exchange_access_grant(
    svc: &Service,
    client: &TokenClient,
    form: &HashMap<String, String>,
) -> Result<TokenResponse, TokenError> {
    let param = |name: &str| form.get(name).map(String::as_str);
    let Some(subject_token) = param("subject_token") else {
        return Err(TokenError::InvalidRequest);
    };
    if param("scope").is_some() {
        return Err(TokenError::InvalidScope);
    }
    let Some(resource) = param("resource") else {
        return Err(TokenError::InvalidTarget);
    };
    let now = Tokens::unix_now();
    let subject = match svc.tokens.verify_subject(subject_token, &client.audience, now).await {
        Ok(Some(claims)) if claims.client_id == client.client_id => claims,
        Ok(_) => return Err(TokenError::InvalidGrant),
        Err(e) => return Err(unavailable("subject verification", format!("{e:#}"))),
    };
    let answer = query_resource_access(svc, &subject.sub, resource).await?;
    let mut tx = svc
        .store
        .pool
        .begin()
        .await
        .map_err(|e| unavailable("exchange transaction", e))?;
    let (token, claims) = match mint_exchange_tx(svc, &mut tx, client, &subject, answer, now).await {
        Ok(minted) => minted,
        Err(e) => {
            tx.rollback().await.ok();
            return Err(e);
        }
    };
    tx.commit().await.map_err(|e| unavailable("exchange commit", e))?;
    Ok(TokenResponse {
        access_token: token,
        token_type: "Bearer",
        expires_in: claims.exp.saturating_sub(claims.iat),
        refresh_token: None,
        scope: None,
        id_token: None,
        issued_token_type: Some(TOKEN_TYPE_ACCESS),
    })
}

async fn exchange_pat_grant(
    svc: &Service,
    client: &TokenClient,
    form: &HashMap<String, String>,
) -> Result<TokenResponse, TokenError> {
    let param = |name: &str| form.get(name).map(String::as_str);
    let Some(subject_token) = param("subject_token") else {
        return Err(TokenError::InvalidRequest);
    };
    if param("scope").is_some() {
        return Err(TokenError::InvalidScope);
    }
    let Some(resource) = param("resource") else {
        return Err(TokenError::InvalidTarget);
    };
    if !subject_token.starts_with(accountsapi::PAT_PREFIX) || subject_token.len() > accountsapi::MAX_OPAQUE_TOKEN_BYTES
    {
        return Err(TokenError::InvalidGrant);
    }
    let secret_hash = Sha256::digest(subject_token.as_bytes());
    let pat = match svc.store.active_pat_by_hash(secret_hash.as_slice()).await {
        Ok(Some(pat)) => pat,
        Ok(None) => return Err(TokenError::InvalidGrant),
        Err(e) => return Err(unavailable("pat lookup", e)),
    };
    let mut answer = query_resource_access(svc, &pat.user_id, resource).await?;
    let Some(grant) = answer.grant.as_mut() else {
        return Err(TokenError::AccessDenied);
    };
    if let Some(scoped) = pat.scope_resource.as_deref() {
        if grant.resource_id != scoped {
            return Err(TokenError::AccessDenied);
        }
    }
    match pat.scope_access.as_str() {
        accountsapi::PAT_ACCESS_READ => {
            grant.permission.retain(|a| a == "read" || a == "presign");
        }
        accountsapi::PAT_ACCESS_WRITE => {
            grant
                .permission
                .retain(|a| a == "read" || a == "presign" || a == "write");
        }
        _ => return Err(TokenError::AccessDenied),
    }
    if !grant.permission.iter().any(|a| a == "read") {
        return Err(TokenError::AccessDenied);
    }
    let mut tx = svc
        .store
        .pool
        .begin()
        .await
        .map_err(|e| unavailable("pat exchange transaction", e))?;
    let (token, claims) = match mint_pat_exchange_tx(svc, &mut tx, client, &pat, answer).await {
        Ok(minted) => minted,
        Err(e) => {
            tx.rollback().await.ok();
            return Err(e);
        }
    };
    tx.commit().await.map_err(|e| unavailable("pat exchange commit", e))?;
    Ok(TokenResponse {
        access_token: token,
        token_type: "Bearer",
        expires_in: claims.exp.saturating_sub(claims.iat),
        refresh_token: None,
        scope: None,
        id_token: None,
        issued_token_type: Some(TOKEN_TYPE_ACCESS),
    })
}

async fn mint_pat_exchange_tx(
    svc: &Service,
    conn: &mut PgConnection,
    client: &TokenClient,
    pat: &crate::store::ActivePat,
    answer: ResourceAnswer,
) -> Result<(String, AccessClaims), TokenError> {
    let allowed = svc
        .store
        .client_allows_tx(conn, &client.client_id, Some(TOKEN_EXCHANGE))
        .await
        .map_err(|e| unavailable("pat exchange client check", e))?;
    if allowed.is_none() {
        return Err(TokenError::InvalidGrant);
    }
    let Some(handle) = svc
        .store
        .key_share_user_handle_tx(conn, &pat.user_id)
        .await
        .map_err(|e| unavailable("pat exchange user lock", e))?
    else {
        return Err(TokenError::InvalidGrant);
    };
    let suspended = svc
        .store
        .suspended_tx(conn, &pat.user_id)
        .await
        .map_err(|e| unavailable("pat exchange suspension check", e))?;
    if suspended {
        return Err(TokenError::AccountSuspended);
    }
    let Some((pat_expires_at_unix, now)) = svc
        .store
        .lock_active_pat_tx(conn, &pat.id, &pat.user_id, &client.client_id)
        .await
        .map_err(|e| unavailable("pat exchange token lock", e))?
    else {
        return Err(TokenError::InvalidGrant);
    };
    if now >= pat_expires_at_unix {
        return Err(TokenError::InvalidGrant);
    }
    refuse_unsafe_audience(svc, conn, &answer.audience).await?;
    let (token, claims) = svc
        .tokens
        .mint_pat_resource(
            conn,
            crate::jwt::PatMintParams {
                user_id: &pat.user_id,
                pat_id: &pat.id,
                client_id: &client.client_id,
                handle: &handle,
                pat_expires_at_unix,
                now,
            },
            answer,
        )
        .await
        .map_err(|e| unavailable("pat resource token mint", format!("{e:#}")))?;
    svc.store
        .stamp_pat_used_tx(conn, &pat.id, claims.exp)
        .await
        .map_err(|e| unavailable("pat exchange stamp", e))?;
    Ok((token, claims))
}

/// Lock order: the client row, then the subject's user and family rows FOR KEY SHARE, the
/// order of a login (client, then user) and of a refresh (user, then family), so neither a
/// client delete nor a Revoke all, which take those rows FOR UPDATE in the same order, can
/// deadlock with it. Each of them deletes what it revokes, so a row gone here is a revocation
/// committed after [`Tokens::verify_subject`] read the token state: `invalid_grant`, as is a
/// client that no longer lists the grant. A suspension keeps both rows, and its
/// `suspend_user` holds the user row FOR UPDATE, so the suspension check after the lock sees
/// one committed before it. Then [`refuse_unsafe_audience`].
async fn mint_exchange_tx(
    svc: &Service,
    conn: &mut PgConnection,
    client: &TokenClient,
    subject: &AccessClaims,
    answer: ResourceAnswer,
    now: i64,
) -> Result<(String, AccessClaims), TokenError> {
    let allowed = svc
        .store
        .client_allows_tx(conn, &client.client_id, Some(TOKEN_EXCHANGE))
        .await
        .map_err(|e| unavailable("exchange client check", e))?;
    if allowed.is_none() {
        return Err(TokenError::InvalidGrant);
    }
    let held = svc
        .store
        .key_share_subject_tx(conn, &subject.sub, &subject.sid)
        .await
        .map_err(|e| unavailable("exchange subject lock", e))?;
    if !held {
        return Err(TokenError::InvalidGrant);
    }
    let suspended = svc
        .store
        .suspended_tx(conn, &subject.sub)
        .await
        .map_err(|e| unavailable("exchange suspension check", e))?;
    if suspended {
        return Err(TokenError::AccountSuspended);
    }
    refuse_unsafe_audience(svc, conn, &answer.audience).await?;
    svc.tokens
        .mint_resource(conn, subject, answer, now)
        .await
        .map_err(|e| unavailable("resource token mint", format!("{e:#}")))
}

/// Refuses (`temporarily_unavailable`, logged) an audience authz answered that
/// `Store::audience_refusal_tx` refuses, read on `conn`, so a minted token never passes the
/// gateway's or a relying party's audience check, nor a login token the resource server's. Every
/// mint of a resource server's token calls it inside its transaction.
async fn refuse_unsafe_audience(svc: &Service, conn: &mut PgConnection, audience: &str) -> Result<(), TokenError> {
    let refusal = svc
        .store
        .audience_refusal_tx(conn, audience)
        .await
        .map_err(|e| unavailable("audience check", e))?;
    if let Some(why) = refusal {
        tracing::error!(%audience, why, "token: authz answered an audience no minted token may carry; refused to mint");
        return Err(TokenError::Unavailable);
    }
    Ok(())
}

/// What a `client_credentials` request names: one resource of a resource server, as a token
/// exchange does, or the server itself by its audience.
enum Target<'a> {
    Resource(&'a str),
    Audience(&'a str),
}

/// Whether `audience`, as sent, may name a resource server: at most
/// [`MAX_RESOURCE_AUDIENCE_BYTES`], with no leading or trailing whitespace and no control
/// character. authz compares audiences as parsed URLs, and a parse strips those, so only the
/// declared spelling is taken.
pub(crate) fn exact_audience(audience: &str) -> bool {
    audience.len() <= MAX_RESOURCE_AUDIENCE_BYTES
        && audience.trim() == audience
        && !audience.chars().any(char::is_control)
}

/// The client credentials grant (RFC 6749 §4.4) by a confidential client: a service token of the
/// client itself for the resource server of the `resource` or of the `audience` (RFC 8693's
/// parameter) the request names, never both, or of the client's default audience when it names
/// neither, minted by [`service_token`]. No refresh token.
async fn client_credentials_grant(
    svc: &Service,
    client: &TokenClient,
    form: &HashMap<String, String>,
) -> Result<TokenResponse, TokenError> {
    let param = |name: &str| form.get(name).map(String::as_str);
    if param("scope").is_some() {
        return Err(TokenError::InvalidScope);
    }
    let target = match (param("resource"), param("audience")) {
        (Some(_), Some(_)) => return Err(TokenError::InvalidRequest),
        (Some(resource), None) => Target::Resource(resource),
        (None, Some(audience)) if exact_audience(audience) => Target::Audience(audience),
        (None, Some(_)) => return Err(TokenError::InvalidTarget),
        (None, None) => match client.default_audience.as_deref() {
            Some(audience) if exact_audience(audience) => Target::Audience(audience),
            _ => return Err(TokenError::InvalidTarget),
        },
    };
    let (token, claims) = service_token(svc, client, target, ListOnly::Mint).await?;
    Ok(TokenResponse {
        access_token: token,
        token_type: "Bearer",
        expires_in: claims.exp.saturating_sub(claims.iat),
        refresh_token: None,
        scope: None,
        id_token: None,
        issued_token_type: None,
    })
}

/// What [`service_token`] does with a list-only answer (`authzapi::ResourceAccess::Listing`) for
/// an audience: `/token` mints it, the bridge's [`wire_service_token`] refuses it.
#[derive(Clone, Copy)]
enum ListOnly {
    Mint,
    Refuse,
}

/// The service token of `client`, already authenticated and confidential, for `target`. authz
/// answers for the client principal OUTSIDE any accounts transaction, so no accounts row stays
/// locked while authz is asked; then [`mint_service_tx`] re-checks the client and mints in one
/// transaction. The token carries authz's audience, root domains and grant as answered; a
/// list-only answer for an audience carries no grant (`resources: []`) under [`ListOnly::Mint`]
/// and is `access_denied` under [`ListOnly::Refuse`]. A list-only answer for a resource, which
/// authz never gives, is `server_error`.
async fn service_token(
    svc: &Service,
    client: &TokenClient,
    target: Target<'_>,
    list_only: ListOnly,
) -> Result<(String, ServiceClaims), TokenError> {
    let Some(authz) = svc.authz.get() else {
        tracing::error!("token: a client credentials grant needs authz, and this process resolved no authz query");
        return Err(TokenError::Unavailable);
    };
    let principal = Principal {
        kind: PrincipalKind::Client,
        id: client.client_id.clone(),
    };
    let for_resource = matches!(target, Target::Resource(_));
    let access = match target {
        Target::Resource(resource) => authz.resource_access(principal, resource.to_string()).await,
        Target::Audience(audience) => authz.audience_access(principal, audience.to_string()).await,
    };
    let answer = match access {
        Ok(ResourceAccess::Granted {
            audience,
            root_domains,
            grant,
        }) => ResourceAnswer {
            audience,
            root_domains,
            grant: Some(grant),
        },
        Ok(ResourceAccess::NotAResource) => return Err(TokenError::InvalidTarget),
        Ok(ResourceAccess::Denied) => return Err(TokenError::AccessDenied),
        Ok(ResourceAccess::Listing { audience, .. }) if for_resource => {
            tracing::error!(%audience, "token: authz answered a resource with a list-only token");
            return Err(TokenError::ListOnly);
        }
        Ok(ResourceAccess::Listing { audience, root_domains }) => match list_only {
            ListOnly::Mint => ResourceAnswer {
                audience,
                root_domains,
                grant: None,
            },
            ListOnly::Refuse => return Err(TokenError::AccessDenied),
        },
        Err(e) => return Err(unavailable("authz service access", e)),
    };
    let now = Tokens::unix_now();
    let mut tx = svc
        .store
        .pool
        .begin()
        .await
        .map_err(|e| unavailable("service transaction", e))?;
    let (token, claims) = match mint_service_tx(svc, &mut tx, client, answer, now).await {
        Ok(minted) => minted,
        Err(e) => {
            tx.rollback().await.ok();
            return Err(e);
        }
    };
    tx.commit().await.map_err(|e| unavailable("service commit", e))?;
    Ok((token, claims))
}

/// [`accountsapi::ServiceTokens::mint_service_token`]: the client credentials grant of
/// `client_id` authenticated by `client_secret` for `audience`, answered as an [`Error`]. Every
/// refusal of the client, before or inside the mint, is the one `Unauthorized`; a list-only
/// answer is no token here, `Forbidden`.
pub(crate) async fn wire_service_token(
    svc: &Service,
    client_id: &str,
    client_secret: &str,
    audience: &str,
) -> Result<accountsapi::ServiceToken, Error> {
    if !exact_audience(audience) {
        return Err(Error::invalid(
            "audience must be a resource server's audience as declared",
        ));
    }
    let refused = || Error::unauthorized("client refused");
    let Some(client) = client_by_credentials(svc, client_id, Some(client_secret))
        .await
        .map_err(wire_error)?
    else {
        return Err(refused());
    };
    if !client.grant_types.iter().any(|g| g == CLIENT_CREDENTIALS) {
        return Err(refused());
    }
    let (token, claims) = service_token(svc, &client, Target::Audience(audience), ListOnly::Refuse)
        .await
        .map_err(wire_error)?;
    Ok(accountsapi::ServiceToken {
        token,
        expires_in_secs: claims.exp.saturating_sub(claims.iat),
    })
}

/// A [`TokenError`] of the client credentials path as the wire's [`Error`].
fn wire_error(e: TokenError) -> Error {
    match e {
        TokenError::InvalidClient { .. } | TokenError::UnauthorizedClient => Error::unauthorized("client refused"),
        TokenError::InvalidTarget => Error::invalid("audience names no resource server"),
        TokenError::AccessDenied => Error::forbidden("the client holds no access to the audience"),
        TokenError::Unavailable => Error::unavailable("service token unavailable"),
        other => {
            tracing::error!(
                ?other,
                "token: the client credentials path answered an error it never makes"
            );
            Error::internal("service token failed")
        }
    }
}

/// Takes the client row FOR KEY SHARE, so a client delete, which takes it FOR UPDATE, either
/// committed before (the row is gone: `unauthorized_client`, as is a client that no longer lists
/// the grant) or waits for this mint; then [`refuse_unsafe_audience`].
async fn mint_service_tx(
    svc: &Service,
    conn: &mut PgConnection,
    client: &TokenClient,
    answer: ResourceAnswer,
    now: i64,
) -> Result<(String, ServiceClaims), TokenError> {
    let allowed = svc
        .store
        .client_allows_tx(conn, &client.client_id, Some(CLIENT_CREDENTIALS))
        .await
        .map_err(|e| unavailable("service client check", e))?;
    if allowed.is_none() {
        return Err(TokenError::UnauthorizedClient);
    }
    refuse_unsafe_audience(svc, conn, &answer.audience).await?;
    svc.tokens
        .mint_service(conn, &client.client_id, answer, now)
        .await
        .map_err(|e| unavailable("service token mint", format!("{e:#}")))
}

/// RFC 7636 §4.1: 43 to 128 unreserved characters.
fn well_formed_verifier(verifier: &str) -> bool {
    (MIN_VERIFIER_CHARS..=MAX_VERIFIER_CHARS).contains(&verifier.len())
        && verifier
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
}

/// Redeems the code in its own committed statement, then checks it against the request and
/// mints; every refusal after the redemption leaves the code consumed. A code found already
/// redeemed revokes what its first redemption minted.
async fn code_grant(
    svc: &Service,
    client: &TokenClient,
    form: &HashMap<String, String>,
) -> Result<TokenResponse, TokenError> {
    let Some(code) = form.get("code") else {
        return Err(TokenError::InvalidRequest);
    };
    let redeemed = match svc.store.redeem_oidc_code(&svc.store.pool, code).await {
        Ok(Some(redeemed)) => redeemed,
        Ok(None) => return Err(refuse_unredeemable(svc, code).await),
        Err(e) => return Err(unavailable("code redemption", e)),
    };
    if redeemed.client_id != client.client_id
        || form.get("redirect_uri").is_none_or(|uri| *uri != redeemed.redirect_uri)
    {
        return Err(TokenError::InvalidGrant);
    }
    let Some(verifier) = form.get("code_verifier").filter(|v| well_formed_verifier(v)) else {
        return Err(TokenError::InvalidRequest);
    };
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    if !ct_eq(challenge.as_bytes(), redeemed.code_challenge.as_bytes()) {
        return Err(TokenError::InvalidGrant);
    }
    let (session, id_token) = mint_code(svc, &redeemed)
        .await
        .map_err(|e| grant_error("code mint", e))?;
    let mut answer = TokenResponse::new(session);
    answer.scope = Some(redeemed.scope).filter(|s| !s.is_empty());
    answer.id_token = id_token;
    Ok(answer)
}

/// Polls a device code (D6): the store answers every check before the redemption, revoking a
/// replay's first family itself; an approved code is redeemed in its own committed statement
/// and minted in a separate transaction, as an authorization code is.
async fn device_grant(
    svc: &Service,
    client: &TokenClient,
    form: &HashMap<String, String>,
) -> Result<TokenResponse, TokenError> {
    let Some(device_code) = form.get("device_code") else {
        return Err(TokenError::InvalidRequest);
    };
    let poll = svc
        .store
        .poll_device_code(device_code, &client.client_id)
        .await
        .map_err(|e| unavailable("device poll", e))?;
    let redeemed = match poll {
        DevicePoll::Redeemed(redeemed) => redeemed,
        DevicePoll::Unknown => return Err(TokenError::InvalidGrant),
        DevicePoll::Replayed { family_id } => {
            tracing::warn!(%family_id, "device code replayed — revoked the tokens of its first redemption");
            return Err(TokenError::InvalidGrant);
        }
        DevicePoll::Expired => return Err(TokenError::ExpiredToken),
        DevicePoll::SlowDown => return Err(TokenError::SlowDown),
        DevicePoll::Pending => return Err(TokenError::AuthorizationPending),
        DevicePoll::Denied => return Err(TokenError::AccessDenied),
    };
    let (session, id_token) = mint_code(svc, &redeemed)
        .await
        .map_err(|e| grant_error("device mint", e))?;
    let mut answer = TokenResponse::new(session);
    answer.scope = Some(redeemed.scope).filter(|s| !s.is_empty());
    answer.id_token = id_token;
    Ok(answer)
}

/// The answer to a code the redemption did not take: `invalid_grant`, after revoking the
/// first redemption's tokens when the code is a replay (RFC 6749 §4.1.2).
async fn refuse_unredeemable(svc: &Service, code: &str) -> TokenError {
    let family_id = match svc.store.replayed_code_family(&svc.store.pool, code).await {
        Ok(Some(family_id)) => family_id,
        Ok(None) => return TokenError::InvalidGrant,
        Err(e) => return unavailable("replay lookup", e),
    };
    tracing::warn!(%family_id, "authorization code replayed — revoking the tokens of its first redemption");
    let revoked = async {
        let mut tx = svc.store.pool.begin().await?;
        svc.store.revoke_replayed_family_tx(&mut tx, &family_id).await?;
        tx.commit().await
    };
    match revoked.await {
        Ok(()) => TokenError::InvalidGrant,
        Err(e) => unavailable("replay revocation", e),
    }
}

/// Mints the tokens of a redeemed authorization code or device code in one transaction, under
/// the family id its redemption chose, with an id_token when the granted scope has `openid`.
pub(crate) async fn mint_code<'a>(
    svc: &Service,
    grant: impl Into<RedeemedGrant<'a>>,
) -> Result<(accountsapi::Session, Option<String>), Error> {
    let grant = grant.into();
    let mut tx = svc.store.pool.begin().await.map_err(internal)?;
    match mint_code_tx(svc, &mut tx, &grant).await {
        Ok(minted) => {
            tx.commit().await.map_err(internal)?;
            Ok(minted)
        }
        Err(e) => {
            tx.rollback().await.ok();
            Err(e)
        }
    }
}

/// Lock order: the code family's advisory lock (which a replay's revocation takes first
/// too), then the client row and the user row FOR KEY SHARE, the order of every login.
/// The client must list the grant's name. After the user's key share it re-reads the
/// grant's row in its own table, which a reset or Revoke all that held the user first has
/// deleted, so no grant redeemed before one mints after it, and refuses a suspended user.
async fn mint_code_tx(
    svc: &Service,
    conn: &mut PgConnection,
    code: &RedeemedGrant<'_>,
) -> Result<(accountsapi::Session, Option<String>), Error> {
    let invalid_grant = || Error::unauthorized("invalid grant");
    svc.store
        .lock_code_family_tx(conn, code.family_id)
        .await
        .map_err(internal)?;
    if svc
        .store
        .family_revoked_tx(conn, code.family_id)
        .await
        .map_err(internal)?
    {
        return Err(invalid_grant());
    }
    let Some(grants) = svc
        .store
        .client_allows_tx(conn, code.client_id, Some(code.grant))
        .await
        .map_err(internal)?
    else {
        return Err(invalid_grant());
    };
    if !svc
        .store
        .key_share_user_tx(conn, code.user_id)
        .await
        .map_err(internal)?
    {
        return Err(invalid_grant());
    }
    if svc.store.suspended_tx(conn, code.user_id).await.map_err(internal)? {
        return Err(crate::account_suspended());
    }
    if !svc.store.redeemed_grant_kept_tx(conn, code).await.map_err(internal)? {
        return Err(invalid_grant());
    }
    let meta = crate::store::SessionMeta {
        grant_kind: code.kept_in.grant_kind(),
        user_agent: code.user_agent,
        ip: code.requested_ip,
    };
    let (session, minted) = svc
        .mint_session_tx(conn, code.user_id, code.client_id, grants, Some(code.family_id), meta)
        .await?;
    if !code.scope.split(' ').any(|s| s == OPENID) {
        return Ok((session, None));
    }
    let claims = svc.tokens.id_claims(IdClaimsParams {
        sub: code.user_id,
        client_id: code.client_id,
        iat: minted.iat,
        auth_time: code.auth_time,
        nonce: code.nonce,
        sid: Some(code.family_id),
        handle: &minted.handle,
    });
    let id_token = svc
        .tokens
        .sign_id(conn, &claims)
        .await
        .map_err(|e| internal(format!("{e:#}")))?;
    Ok((session, Some(id_token)))
}
