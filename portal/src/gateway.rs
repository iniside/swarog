//! The portal's client of Swarog's lore player ops (`api/lore/api/src/lib.rs`, `lore.Player`): JSON
//! over HTTP to the gateway's front door, every op a `POST /lore/...` with its arguments in the body.
//! Each call carries the portal's API key as `X-Api-Key` and the signed-in user's access token as its
//! bearer; neither ever reaches a log or an error's text. An answer's status maps to an [`OpError`].

use reqwest::header::{HeaderValue, AUTHORIZATION};
use reqwest::StatusCode;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use url::Url;

use crate::auth::Timeouts;
use crate::config::Config;
use crate::lore::{ListedRepository, Listing, RepositoryId, LISTING_CAP};
use crate::reasons::REASON_TEXT;

/// The header the gateway reads the API key from.
pub(crate) const API_KEY_HEADER: &str = "x-api-key";

/// The `limit` of one `lore.list` page: the op's own clamp.
pub(crate) const LIST_PAGE: u32 = 100;

/// Why an op gave no answer.
#[derive(Debug, thiserror::Error)]
pub(crate) enum OpError {
    /// 401: the gateway refused the API key or the session's token.
    #[error("the gateway refused the portal's API key or the session's token (401)")]
    Unauthorized,
    /// 403: the API key's policy or the user's grants do not allow the op.
    #[error("the gateway or the op refused the call (403)")]
    Forbidden,
    /// 404: no such repository for this user, or none at all.
    #[error("not found (404)")]
    NotFound,
    /// 400, with the start of the answer's body (the op's reason).
    #[error("invalid (400): {0}")]
    Invalid(String),
    /// 409, with the start of the answer's body (the op's reason).
    #[error("conflict (409): {0}")]
    Conflict(String),
    /// 503, a timeout or a failed dial: the retry page.
    #[error("the gateway is unavailable: {0}")]
    Unavailable(String),
    /// Any other status, or an answer that does not decode.
    #[error("the op failed: {0}")]
    Failed(String),
}

impl From<reqwest::Error> for OpError {
    fn from(error: reqwest::Error) -> Self {
        // A reqwest error names the URL at most, never a header.
        if error.is_timeout() || error.is_connect() {
            OpError::Unavailable(error.to_string())
        } else {
            OpError::Failed(error.to_string())
        }
    }
}

/// The client: one HTTP client, the gateway's base URL and the API key as a sensitive header value.
pub(crate) struct Gateway {
    http: reqwest::Client,
    base: Url,
    api_key: HeaderValue,
}

#[derive(Deserialize)]
struct RepositoryPage {
    repositories: Vec<Repository>,
    next: String,
}

#[derive(Deserialize)]
struct Repository {
    id: String,
    name: String,
    actions: Vec<String>,
}

/// The answer of `lore.create`.
#[derive(Debug, Deserialize)]
pub(crate) struct Created {
    /// 32 lowercase hex digits.
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) visibility: Visibility,
}

/// The visibility `lore.create` left the repository with (`loreapi::Visibility`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Visibility {
    Public,
    /// Private: not asked public, or making it public failed.
    Private,
    /// Making it public lost its answer: it may be either.
    Unknown,
}

impl Gateway {
    /// A client of the gateway `config` names, each call bounded by `timeouts`.
    pub(crate) fn new(config: &Config, timeouts: Timeouts) -> anyhow::Result<Gateway> {
        let http = reqwest::Client::builder()
            .connect_timeout(timeouts.connect)
            .timeout(timeouts.request)
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let mut base = config.gateway_url.clone();
        if !base.path().ends_with('/') {
            base.set_path(&format!("{}/", base.path()));
        }
        // The configuration admits visible ASCII only, so this holds; the error never quotes the key.
        let mut api_key = HeaderValue::from_str(config.api_key.expose())
            .map_err(|_| anyhow::anyhow!("the gateway API key is not a header value"))?;
        api_key.set_sensitive(true);
        Ok(Gateway { http, base, api_key })
    }

    /// Calls the op at `path` (relative to the gateway, no leading `/`) with `body`, as the user
    /// whose access token is `bearer`, and decodes its answer.
    async fn call<T: DeserializeOwned>(&self, path: &str, bearer: &str, body: &serde_json::Value) -> Result<T, OpError> {
        let response = self.send(path, bearer, body).await?;
        response.json::<T>().await.map_err(|e| OpError::Failed(format!("{path}: {e}")))
    }

    /// Calls the op at `path` as [`Gateway::call`] does; a success answer's body is not read.
    async fn send(&self, path: &str, bearer: &str, body: &serde_json::Value) -> Result<reqwest::Response, OpError> {
        let url = self.base.join(path).map_err(|e| OpError::Failed(format!("the op path {path}: {e}")))?;
        let mut authorization = HeaderValue::from_str(&format!("Bearer {bearer}"))
            .map_err(|_| OpError::Failed("the session's access token is not a header value".to_string()))?;
        authorization.set_sensitive(true);
        let response = self
            .http
            .post(url)
            .header(API_KEY_HEADER, self.api_key.clone())
            .header(AUTHORIZATION, authorization)
            .json(body)
            .send()
            .await?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        Err(match status {
            StatusCode::UNAUTHORIZED => OpError::Unauthorized,
            StatusCode::FORBIDDEN => OpError::Forbidden,
            StatusCode::NOT_FOUND => OpError::NotFound,
            StatusCode::BAD_REQUEST => {
                let text = response.text().await.unwrap_or_default();
                OpError::Invalid(text.chars().take(REASON_TEXT).collect())
            }
            StatusCode::CONFLICT => {
                let text = response.text().await.unwrap_or_default();
                OpError::Conflict(text.chars().take(REASON_TEXT).collect())
            }
            StatusCode::SERVICE_UNAVAILABLE => OpError::Unavailable(format!("{path} answered {status}")),
            other => OpError::Failed(format!("{path} answered {other}")),
        })
    }

    /// The repositories the user whose access token is `bearer` can read (`lore.list`), paged to
    /// the end, kept up to [`LISTING_CAP`]. The op names no description nor default branch, so those
    /// are empty. An id that is not 32 lowercase hex digits is skipped.
    pub(crate) async fn repositories(&self, bearer: &str) -> Result<Listing<ListedRepository>, OpError> {
        let mut listing = Listing::default();
        let mut cursor = String::new();
        // The pages a full listing needs, plus one; a list still going past them is cut.
        for _ in 0..=LISTING_CAP / LIST_PAGE as usize {
            let body = serde_json::json!({ "cursor": cursor, "limit": LIST_PAGE });
            let page: RepositoryPage = self.call("lore/repositories/list", bearer, &body).await?;
            for repository in page.repositories {
                let Some(id) = RepositoryId::parse(&repository.id) else {
                    tracing::warn!("lore.list answered a repository id that is not 32 hex digits; skipped");
                    continue;
                };
                let entry = ListedRepository {
                    id,
                    name: repository.name,
                    description: String::new(),
                    default_branch: String::new(),
                    public: false,
                    actions: repository.actions,
                };
                if !listing.keep(entry) {
                    return Ok(listing);
                }
            }
            if page.next.is_empty() {
                return Ok(listing);
            }
            cursor = page.next;
        }
        listing.cut = true;
        Ok(listing)
    }

    /// Creates the repository `name` (`lore.create`) as the user whose access token is `bearer`;
    /// `public` asks that it be readable without signing in.
    pub(crate) async fn create(
        &self,
        bearer: &str,
        name: &str,
        description: &str,
        public: bool,
    ) -> Result<Created, OpError> {
        let body = serde_json::json!({ "name": name, "description": description, "public": public });
        self.call("lore/repositories", bearer, &body).await
    }

    /// Deletes the repository `id` (`lore.delete`) as the user whose access token is `bearer`;
    /// `confirm_name` is the name the user typed.
    pub(crate) async fn delete(&self, bearer: &str, id: &RepositoryId, confirm_name: &str) -> Result<(), OpError> {
        let path = format!("lore/repositories/{}/delete", id.hex());
        let body = serde_json::json!({ "confirm_name": confirm_name });
        self.send(&path, bearer, &body).await.map(drop)
    }
}

#[cfg(test)]
#[path = "gateway_tests.rs"]
mod tests;
