//! Sign-in through Swarog's OIDC issuer: the discovery document, the authorization request
//! (code with PKCE S256, `state` and `nonce`), the code redemption and the ID token check; then
//! the session's refresh ([`refresh`]), its per-repository token exchange ([`exchange`]) and the
//! revocation at sign-out. Every issuer call is bounded by [`Timeouts`].

pub(crate) mod exchange;
pub(crate) mod public;
pub(crate) mod refresh;
pub(crate) mod routes;
#[cfg(test)]
mod session_tests;
#[cfg(test)]
mod tests;

use std::time::{Duration, Instant};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{decode, decode_header, Algorithm, DecodingKey, Validation};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::sync::OnceCell;
use url::Url;

use crate::config::{Config, PublicClient};
use crate::session::PreLogin;
use crate::visitor::forward;

/// The bounds of one issuer or loreserver call: its dial and the whole call.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Timeouts {
    pub(crate) connect: Duration,
    pub(crate) request: Duration,
}

impl Timeouts {
    pub(crate) const DEFAULT: Timeouts = Timeouts {
        connect: Duration::from_secs(5),
        request: Duration::from_secs(10),
    };
}

/// The longest lifetime the portal takes from an issuer's `expires_in`; a larger one is cut to it.
pub(crate) const MAX_TOKEN_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);

/// When a token the issuer answered at `now` with `expires_in` expires, at most
/// [`MAX_TOKEN_LIFETIME`] away; `None` when even that does not fit in an [`Instant`].
pub(crate) fn deadline(now: Instant, expires_in: u64) -> Option<Instant> {
    now.checked_add(Duration::from_secs(expires_in).min(MAX_TOKEN_LIFETIME))
}

/// Why a sign-in step failed.
#[derive(Debug, thiserror::Error)]
pub(crate) enum AuthError {
    #[error("the issuer did not answer in time")]
    Timeout,
    #[error("the issuer is unreachable: {0}")]
    Unreachable(String),
    /// The token endpoint's OAuth error code.
    #[error("the issuer refused: {0}")]
    Refused(String),
    #[error("the issuer's answer is unusable: {0}")]
    Invalid(String),
}

impl From<reqwest::Error> for AuthError {
    fn from(error: reqwest::Error) -> Self {
        if error.is_timeout() {
            AuthError::Timeout
        } else if error.is_decode() {
            AuthError::Invalid(error.to_string())
        } else {
            AuthError::Unreachable(error.to_string())
        }
    }
}

#[derive(Deserialize)]
struct Discovery {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    jwks_uri: String,
    revocation_endpoint: Option<String>,
}

/// RFC 8693's grant and token type for an access token.
const TOKEN_EXCHANGE: &str = "urn:ietf:params:oauth:grant-type:token-exchange";
const TOKEN_TYPE_ACCESS: &str = "urn:ietf:params:oauth:token-type:access_token";

/// The token endpoint's answer: a code redemption and a refresh carry a refresh token, a code
/// redemption an ID token.
#[derive(Deserialize)]
pub(crate) struct Tokens {
    pub(crate) access_token: String,
    pub(crate) refresh_token: Option<String>,
    pub(crate) expires_in: u64,
    id_token: Option<String>,
}

#[derive(Deserialize)]
struct OAuthError {
    error: String,
}

#[derive(Deserialize)]
struct IdClaims {
    nonce: Option<String>,
    sub: String,
    preferred_username: String,
    #[serde(default)]
    sid: Option<String>,
}

/// Who an ID token names: the user id (`sub`), the handle (`preferred_username`), and optional session family id (`sid`).
pub(crate) struct SignedIn {
    pub(crate) user_id: String,
    pub(crate) handle: String,
    pub(crate) sid: Option<String>,
}

/// OAuth error codes that say "not now" rather than "no": the call may succeed later unchanged.
const NOT_NOW: [&str; 2] = ["temporarily_unavailable", "slow_down"];

/// What a non-success answer from the issuer's `endpoint` means. A 5xx, a 429, or an OAuth
/// error in [`NOT_NOW`] (whatever the status) is an outage, never a refusal (D4 erratum, owner
/// decision Q7); any other OAuth error is a refusal; an answer with no OAuth error is `no_body`.
async fn failure(endpoint: &str, response: reqwest::Response, no_body: impl FnOnce(String) -> AuthError) -> AuthError {
    let status = response.status();
    let outage = || AuthError::Unreachable(format!("{endpoint} answered {status}"));
    if status.is_server_error() || status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return outage();
    }
    match response.json::<OAuthError>().await {
        Ok(refusal) if NOT_NOW.contains(&refusal.error.as_str()) => {
            AuthError::Unreachable(format!("{endpoint} answered {status} {}", refusal.error))
        }
        Ok(refusal) => AuthError::Refused(refusal.error),
        Err(_) => no_body(format!("{endpoint} answered {status}")),
    }
}

/// The issuer as the portal's confidential client sees it.
pub(crate) struct Issuer {
    http: reqwest::Client,
    discovery: OnceCell<Discovery>,
}

/// The PKCE S256 challenge of `verifier`.
pub(crate) fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

impl Issuer {
    pub(crate) fn new(timeouts: Timeouts) -> reqwest::Result<Self> {
        let http = reqwest::Client::builder()
            .connect_timeout(timeouts.connect)
            .timeout(timeouts.request)
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Issuer {
            http,
            discovery: OnceCell::new(),
        })
    }

    /// The discovery document, fetched once; its `issuer` must be the configured one.
    async fn discovery(&self, config: &Config) -> Result<&Discovery, AuthError> {
        self.discovery
            .get_or_try_init(|| async {
                let url = format!(
                    "{}/.well-known/openid-configuration",
                    config.issuer.as_str().trim_end_matches('/')
                );
                let found: Discovery = forward(self.http.get(url))
                    .send()
                    .await?
                    .error_for_status()?
                    .json()
                    .await?;
                if found.issuer != config.issuer.as_str() {
                    return Err(AuthError::Invalid(format!("discovery names issuer {:?}", found.issuer)));
                }
                Ok(found)
            })
            .await
    }

    /// Where the browser goes to sign in for `login`.
    pub(crate) async fn authorize_url(&self, config: &Config, login: &PreLogin) -> Result<Url, AuthError> {
        let endpoint = &self.discovery(config).await?.authorization_endpoint;
        let mut url = Url::parse(endpoint).map_err(|e| AuthError::Invalid(format!("authorization_endpoint: {e}")))?;
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &config.client_id)
            .append_pair("redirect_uri", config.redirect_uri.as_str())
            .append_pair("scope", "openid")
            .append_pair("state", &login.state)
            .append_pair("nonce", &login.nonce)
            .append_pair("code_challenge", &challenge(&login.verifier))
            .append_pair("code_challenge_method", "S256");
        Ok(url)
    }

    /// Redeems `code` for `login` and checks the ID token: the tokens and who signed in.
    pub(crate) async fn redeem(
        &self,
        config: &Config,
        code: &str,
        login: &PreLogin,
    ) -> Result<(Tokens, SignedIn), AuthError> {
        let grant = [
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", config.redirect_uri.as_str()),
            ("code_verifier", &login.verifier),
        ];
        let tokens = self.token_call(config, &grant).await?;
        let discovery = self.discovery(config).await?;
        let id_token = tokens
            .id_token
            .as_deref()
            .ok_or_else(|| AuthError::Invalid("no id_token".into()))?;
        let signed_in = self.check_id_token(config, discovery, id_token, &login.nonce).await?;
        Ok((tokens, signed_in))
    }

    /// A new login for `refresh_token`; the answer's refresh token replaces it when present.
    pub(crate) async fn refresh(&self, config: &Config, refresh_token: &str) -> Result<Tokens, AuthError> {
        self.token_call(
            config,
            &[("grant_type", "refresh_token"), ("refresh_token", refresh_token)],
        )
        .await
    }

    /// The login `access_token` exchanged for a token of the one `resource` (a URL the issuer's
    /// resource template admits, as [`Config::repo_resource`] renders it).
    pub(crate) async fn exchange(
        &self,
        config: &Config,
        access_token: &str,
        resource: &str,
    ) -> Result<Tokens, AuthError> {
        let grant = [
            ("grant_type", TOKEN_EXCHANGE),
            ("subject_token", access_token),
            ("subject_token_type", TOKEN_TYPE_ACCESS),
            ("resource", resource),
        ];
        self.token_call(config, &grant).await
    }

    /// A token of the anonymous `client` (`client_credentials`) of `resource`.
    pub(crate) async fn client_credentials(
        &self,
        config: &Config,
        client: &PublicClient,
        resource: &str,
    ) -> Result<Tokens, AuthError> {
        let grant = [("grant_type", "client_credentials"), ("resource", resource)];
        self.token_call_as(config, (&client.id, client.secret.expose()), &grant)
            .await
    }

    /// Revokes `refresh_token` and with it its token family (RFC 7009).
    pub(crate) async fn revoke(&self, config: &Config, refresh_token: &str) -> Result<(), AuthError> {
        let discovery = self.discovery(config).await?;
        let endpoint = discovery.revocation_endpoint.as_deref();
        let endpoint = endpoint.ok_or_else(|| AuthError::Invalid("discovery names no revocation_endpoint".into()))?;
        let form = [
            ("token", refresh_token),
            ("token_type_hint", "refresh_token"),
            ("client_id", config.client_id.as_str()),
            ("client_secret", config.client_secret.expose()),
        ];
        let response = forward(self.http.post(endpoint)).form(&form).send().await?;
        if !response.status().is_success() {
            return Err(failure("revocation endpoint", response, AuthError::Invalid).await);
        }
        Ok(())
    }

    /// One call to the token endpoint with `grant` and the portal's own client credentials.
    async fn token_call(&self, config: &Config, grant: &[(&str, &str)]) -> Result<Tokens, AuthError> {
        self.token_call_as(config, (&config.client_id, config.client_secret.expose()), grant)
            .await
    }

    /// One call to the token endpoint with `grant` and `client`'s id and secret: the tokens, the
    /// OAuth error code of a refusal, or an outage ([`failure`]).
    async fn token_call_as(
        &self,
        config: &Config,
        client: (&str, &str),
        grant: &[(&str, &str)],
    ) -> Result<Tokens, AuthError> {
        let endpoint = &self.discovery(config).await?.token_endpoint;
        let mut form = grant.to_vec();
        form.extend([("client_id", client.0), ("client_secret", client.1)]);
        let response = forward(self.http.post(endpoint)).form(&form).send().await?;
        if !response.status().is_success() {
            // No OAuth answer (a proxy's page): the issuer is not refusing this grant.
            return Err(failure("token endpoint", response, AuthError::Unreachable).await);
        }
        Ok(response.json().await?)
    }

    /// Who `id_token` names once its signature, `typ`, issuer, audience, expiry and nonce hold.
    async fn check_id_token(
        &self,
        config: &Config,
        discovery: &Discovery,
        id_token: &str,
        nonce: &str,
    ) -> Result<SignedIn, AuthError> {
        let invalid = |what: &str| AuthError::Invalid(format!("id_token: {what}"));
        let header = decode_header(id_token).map_err(|e| invalid(&e.to_string()))?;
        // An access token is `at+jwt`; only an ID token is `JWT`.
        if header.alg != Algorithm::ES256 || header.typ.as_deref() != Some("JWT") {
            return Err(invalid("not an ES256 JWT"));
        }
        let keys: JwkSet = forward(self.http.get(&discovery.jwks_uri))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let jwk = header
            .kid
            .as_deref()
            .and_then(|kid| keys.find(kid))
            .ok_or_else(|| invalid("unknown kid"))?;
        let key = DecodingKey::from_jwk(jwk).map_err(|e| invalid(&e.to_string()))?;
        let mut validation = Validation::new(Algorithm::ES256);
        validation.set_issuer(&[&discovery.issuer]);
        validation.set_audience(&[&config.client_id]);
        validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        let claims = decode::<IdClaims>(id_token, &key, &validation)
            .map_err(|e| invalid(&e.to_string()))?
            .claims;
        if claims.nonce.as_deref() != Some(nonce) {
            return Err(invalid("nonce mismatch"));
        }
        if claims.sub.is_empty() {
            return Err(invalid("empty sub"));
        }
        if claims.preferred_username.is_empty() {
            return Err(invalid("empty preferred_username"));
        }
        let sid = claims.sid.filter(|s| !s.is_empty());
        Ok(SignedIn {
            user_id: claims.sub,
            handle: claims.preferred_username,
            sid,
        })
    }
}
