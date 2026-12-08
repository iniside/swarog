//! Sign-in through Swarog's OIDC issuer: the discovery document, the authorization request
//! (code with PKCE S256, `state` and `nonce`), the code redemption and the ID token check.
//! Every issuer call is bounded by [`Timeouts`].

pub(crate) mod routes;
#[cfg(test)]
mod tests;

use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{decode, decode_header, Algorithm, DecodingKey, Validation};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::sync::OnceCell;
use url::Url;

use crate::config::Config;
use crate::session::PreLogin;

/// The bounds of one issuer call.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Timeouts {
    pub(crate) connect: Duration,
    pub(crate) request: Duration,
}

impl Timeouts {
    pub(crate) const DEFAULT: Timeouts = Timeouts { connect: Duration::from_secs(5), request: Duration::from_secs(10) };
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
}

/// The token endpoint's answer to a code redemption.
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
    preferred_username: String,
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
        Ok(Issuer { http, discovery: OnceCell::new() })
    }

    /// The discovery document, fetched once; its `issuer` must be the configured one.
    async fn discovery(&self, config: &Config) -> Result<&Discovery, AuthError> {
        self.discovery
            .get_or_try_init(|| async {
                let url = format!("{}/.well-known/openid-configuration", config.issuer.as_str().trim_end_matches('/'));
                let found: Discovery = self.http.get(url).send().await?.error_for_status()?.json().await?;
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

    /// Redeems `code` for `login` and checks the ID token: the tokens and the user's handle.
    pub(crate) async fn redeem(
        &self,
        config: &Config,
        code: &str,
        login: &PreLogin,
    ) -> Result<(Tokens, String), AuthError> {
        let discovery = self.discovery(config).await?;
        let response = self
            .http
            .post(&discovery.token_endpoint)
            .form(&[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("redirect_uri", config.redirect_uri.as_str()),
                ("code_verifier", &login.verifier),
                ("client_id", &config.client_id),
                ("client_secret", config.client_secret.expose()),
            ])
            .send()
            .await?;
        if !response.status().is_success() {
            let status = response.status();
            return Err(match response.json::<OAuthError>().await {
                Ok(refusal) => AuthError::Refused(refusal.error),
                Err(_) => AuthError::Invalid(format!("token endpoint answered {status}")),
            });
        }
        let tokens: Tokens = response.json().await?;
        let id_token = tokens.id_token.as_deref().ok_or_else(|| AuthError::Invalid("no id_token".into()))?;
        let handle = self.check_id_token(config, discovery, id_token, &login.nonce).await?;
        Ok((tokens, handle))
    }

    /// The handle in `id_token` once its signature, `typ`, issuer, audience, expiry and nonce hold.
    async fn check_id_token(
        &self,
        config: &Config,
        discovery: &Discovery,
        id_token: &str,
        nonce: &str,
    ) -> Result<String, AuthError> {
        let invalid = |what: &str| AuthError::Invalid(format!("id_token: {what}"));
        let header = decode_header(id_token).map_err(|e| invalid(&e.to_string()))?;
        // An access token is `at+jwt`; only an ID token is `JWT`.
        if header.alg != Algorithm::ES256 || header.typ.as_deref() != Some("JWT") {
            return Err(invalid("not an ES256 JWT"));
        }
        let keys: JwkSet = self.http.get(&discovery.jwks_uri).send().await?.error_for_status()?.json().await?;
        let jwk = header.kid.as_deref().and_then(|kid| keys.find(kid)).ok_or_else(|| invalid("unknown kid"))?;
        let key = DecodingKey::from_jwk(jwk).map_err(|e| invalid(&e.to_string()))?;
        let mut validation = Validation::new(Algorithm::ES256);
        validation.set_issuer(&[&discovery.issuer]);
        validation.set_audience(&[&config.client_id]);
        validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        let claims = decode::<IdClaims>(id_token, &key, &validation).map_err(|e| invalid(&e.to_string()))?.claims;
        if claims.nonce.as_deref() != Some(nonce) {
            return Err(invalid("nonce mismatch"));
        }
        if claims.preferred_username.is_empty() {
            return Err(invalid("empty preferred_username"));
        }
        Ok(claims.preferred_username)
    }
}
