//! The portal's client of Swarog's lorehub and review user ops (`api/lorehub/api/src/lib.rs` `lorehub.User`,
//! `api/review/api/src/lib.rs` `review.User` in [`review`]), the inbox ops ([`inbox`]) and the agent account ops
//! ([`accounts`]): JSON over HTTP to the gateway's front door, every op a `POST` with its arguments in the body but
//! `accounts.listAgents`, a `GET` with none, each sent once and never retried.
//! Each call carries the portal's API key as `X-Api-Key` and, but for `lorehub.publicList`, `lorehub.publicLocks` and `lorehub.publicUsers`, the signed-in
//! user's access token as its bearer; neither ever reaches a log or an error's text. An answer's status maps to an [`OpError`].

use std::collections::HashMap;
use std::time::Duration;

use reqwest::header::{HeaderValue, AUTHORIZATION};
use reqwest::StatusCode;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use url::Url;

use crate::auth::Timeouts;
use crate::config::Config;
use crate::lore::{ListedRepository, Listing, RepositoryId, LISTING_CAP};
use crate::reasons::REASON_TEXT;

pub(crate) mod accounts;
pub(crate) mod changes;
pub(crate) mod inbox;
pub(crate) mod review;
pub(crate) mod tracker;
pub(crate) mod tracker_roadmap_types;
pub(crate) mod tracker_types;
pub(crate) mod webhooks;

/// The header the gateway reads the API key from.
pub(crate) const API_KEY_HEADER: &str = "x-api-key";

/// The `limit` of one `lorehub.list` or `lorehub.publicList` page: the ops' own clamp.
pub(crate) const LIST_PAGE: u32 = 100;

/// The HTTP method an op is bound to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Method {
    Get,
    Post,
}

/// Why an op gave no answer.
#[derive(Debug, thiserror::Error)]
pub(crate) enum OpError {
    /// 401: the gateway refused the API key or the session's token.
    #[error("the gateway refused the portal's API key or the session's token (401)")]
    Unauthorized,
    /// 403, with the start of the answer's body: the op's reason, or the gateway's own refusal of
    /// the API key's policy.
    #[error("forbidden (403): {0}")]
    Forbidden(String),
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
    description: Option<String>,
    default_branch: Option<String>,
    #[serde(default)]
    topics: Vec<String>,
    #[serde(default)]
    registered_at: Option<String>,
    last_push_at: Option<String>,
    last_push_handle: Option<String>,
    locks: Option<u32>,
    #[serde(default)]
    stars: u32,
    #[serde(default)]
    watchers: u32,
}

/// The answer of `lorehub.marks`: whether the caller starred and watches the repository.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
pub(crate) struct Marks {
    pub(crate) starred: bool,
    pub(crate) watching: bool,
}

/// [`ActivityEvent::actor_kind`] and `review::ReviewActivityEvent::actor_kind` of an agent account
/// (`lorehubapi::ACTOR_AGENT`, `reviewapi::ACTOR_AGENT`).
pub(crate) const ACTOR_AGENT: &str = "agent";
/// The actor kind of a person, set only after the accounts lookups answered (`ACTOR_PERSON` of both contracts).
pub(crate) const ACTOR_PERSON: &str = "person";
/// The actor kind when accounts did not answer or the actor is no longer a user (`ACTOR_UNKNOWN` of both contracts).
#[allow(dead_code)] // the home counts every kind but agent and person as unknown (invariant 3), so it never compares to this
pub(crate) const ACTOR_UNKNOWN: &str = "unknown";

/// The `limit` of one `lorehub.activity` page: the op's own clamp (`lorehubapi::MAX_ACTIVITY_LIMIT`).
#[cfg(test)]
pub(crate) const ACTIVITY_PAGE: u32 = 50;

/// One branch event of `lorehub.activity` (`lorehubapi::ActivityEvent`): a push, a created or a deleted branch.
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct ActivityEvent {
    /// 32 lowercase hex digits.
    #[allow(dead_code)] // the home names a push's repository by repository_name and links no repository
    pub(crate) repository: String,
    pub(crate) repository_name: String,
    /// `pushed`, `branch_created` or `branch_deleted`.
    pub(crate) kind: String,
    pub(crate) branch_name: String,
    /// RFC3339 in UTC, to the microsecond.
    pub(crate) at: String,
    /// The verified pusher's user id, or `client:<id>`; none for a deleted branch and a branch first seen without
    /// a pusher.
    #[allow(dead_code)] // the home shows the actor by actor_handle only
    pub(crate) actor_id: Option<String>,
    /// None without an actor, for a client, a user accounts no longer knows, and when the lookup failed.
    pub(crate) actor_handle: Option<String>,
    /// [`ACTOR_AGENT`], [`ACTOR_PERSON`] or [`ACTOR_UNKNOWN`].
    pub(crate) actor_kind: String,
    /// The handle of the agent's owner; none unless `actor_kind` is [`ACTOR_AGENT`].
    pub(crate) agent_of_handle: Option<String>,
    /// Lore's number of the new head; none when the push hint did not name it, and for a created or deleted branch.
    pub(crate) revision_number: Option<u64>,
    /// The revisions the event carries; 0 for a deleted branch.
    pub(crate) revision_count: u32,
    /// Those revisions may not be all the event put on the branch.
    pub(crate) revisions_truncated: bool,
    /// The first line of the newest revision's message; none without revisions.
    pub(crate) message: Option<String>,
}

/// One page of `lorehub.activity` (`lorehubapi::ActivityPage`), newest first; `next` is empty on the last page.
#[derive(Debug, Deserialize)]
pub(crate) struct ActivityPage {
    pub(crate) items: Vec<ActivityEvent>,
    /// Only tests read it: the home draws the first page alone.
    #[cfg(test)]
    pub(crate) next: String,
}

/// The answer of `lorehub.create`.
#[derive(Debug, Deserialize)]
pub(crate) struct Created {
    /// 32 lowercase hex digits.
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) visibility: Visibility,
}

/// A user holding a role on a repository (`lorehubapi::Member`).
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Member {
    /// The user's id, which names the member in a change or a remove.
    pub(crate) user: String,
    /// The user's `Name#1234` handle.
    pub(crate) handle: String,
    pub(crate) role: String,
}

/// The answer of `lorehub.members` (`lorehubapi::Members`).
#[derive(Debug, Deserialize)]
pub(crate) struct Members {
    /// Ordered by handle.
    pub(crate) members: Vec<Member>,
    /// The roles the caller may give a member.
    pub(crate) grantable: Vec<String>,
}

/// The handles a writer may pick reviewers from (`lorehubapi::ReviewerCandidates`).
#[derive(Debug, Deserialize)]
pub(crate) struct ReviewerCandidates {
    /// `Name#1234` handles by name.
    pub(crate) handles: Vec<String>,
    /// Holders are left out of `handles`.
    pub(crate) more: bool,
}

/// A file lock lorehub holds (`lorehubapi::Lock`).
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Lock {
    /// The repository (hex) the lock is in; empty in an answer of one repository's locks.
    #[serde(default)]
    pub(crate) repository: String,
    /// The name of `repository`; empty where `repository` is.
    #[serde(default)]
    pub(crate) repository_name: String,
    /// The branch the lock holds on; empty in an answer that names none.
    #[serde(default)]
    pub(crate) branch: String,
    pub(crate) path: String,
    /// The holder's user id; any string for a lock an operator took.
    pub(crate) owner_id: String,
    /// Empty when `owner_id` names no user accounts knows.
    pub(crate) owner_handle: String,
    /// RFC3339 in UTC; none when Lore sent no time.
    pub(crate) locked_at: Option<String>,
    /// Lore holds the lock past its stale age; false in an answer that says nothing.
    #[serde(default)]
    pub(crate) stale: bool,
}

/// Whether the user `user_id` holds `lock`: its owner id against theirs, ASCII case ignored, never a handle.
pub(crate) fn is_mine(lock: &Lock, user_id: &str) -> bool {
    owned_by(&lock.owner_id, user_id)
}

/// Whether a lock whose owner id is `owner` is held by the user `user_id`: ASCII case ignored. The
/// one comparison for a bridge lock ([`is_mine`]) and a lock Lore answers (`lore::locks::holds`).
pub(crate) fn owned_by(owner: &str, user_id: &str) -> bool {
    owner.eq_ignore_ascii_case(user_id)
}

/// One page of `lorehub.locks` (`lorehubapi::LockPage`); `next` is empty on the last page.
#[derive(Debug, Deserialize)]
pub(crate) struct LockPage {
    pub(crate) locks: Vec<Lock>,
    pub(crate) next: String,
}

/// One account `lorehub.users` named (`lorehubapi::UserProfile`); its display name is not shown.
#[derive(Debug, Deserialize)]
pub(crate) struct Account {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) handle: String,
}

/// The answer of `lorehub.users`.
#[derive(Deserialize)]
struct Accounts {
    users: Vec<Account>,
}

/// The answer of `lorehub.publicUsers` (`lorehubapi::PublicUserHandles`).
#[derive(Deserialize)]
struct PublicHandles {
    handles: Vec<String>,
}

/// The `limit` of one `lorehub.locks` page: the op's own clamp.
pub(crate) const LOCK_PAGE: u32 = 100;

/// The `limit` of one `review.list` page: reviewapi's `MAX_PAGE_LIMIT`.
pub(crate) const REVIEW_PAGE: u32 = 100;

/// `id` as the percent-encoded path segment it stays one as. An id no segment can carry (empty, `.` or `..`, which
/// URL parsing collapses) names nothing: NotFound, before any call.
fn encode_segment(id: &str) -> Result<String, OpError> {
    if matches!(id, "" | "." | "..") {
        return Err(OpError::NotFound);
    }
    let mut segment = String::new();
    for byte in id.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            segment.push(byte as char);
        } else {
            segment.push_str(&format!("%{byte:02X}"));
        }
    }
    Ok(segment)
}

/// The visibility `lorehub.create` left the repository with (`lorehubapi::Visibility`).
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
    /// whose access token is `bearer` (none: the API key alone), and decodes its answer.
    async fn call<T: DeserializeOwned>(
        &self,
        path: &str,
        bearer: Option<&str>,
        body: &serde_json::Value,
    ) -> Result<T, OpError> {
        let response = self.send(path, bearer, body).await?;
        decode(path, response).await
    }

    /// Calls the op at `path` as [`Gateway::call`] does; a success answer's body is not read.
    async fn send(
        &self,
        path: &str,
        bearer: Option<&str>,
        body: &serde_json::Value,
    ) -> Result<reqwest::Response, OpError> {
        self.request(Method::Post, path, bearer, Some(body)).await
    }

    /// Calls the op at `path` with `method` as the user whose access token is `bearer` (none: the API key alone),
    /// with `body` as JSON when given and no body at all when not; a success answer's body is not read.
    async fn request(
        &self,
        method: Method,
        path: &str,
        bearer: Option<&str>,
        body: Option<&serde_json::Value>,
    ) -> Result<reqwest::Response, OpError> {
        self.request_within(method, path, bearer, body, None).await
    }

    /// [`Gateway::request`] that waits for the answer as long as `within` says, by default as long as every call.
    async fn request_within(
        &self,
        method: Method,
        path: &str,
        bearer: Option<&str>,
        body: Option<&serde_json::Value>,
        within: Option<Duration>,
    ) -> Result<reqwest::Response, OpError> {
        let url = self
            .base
            .join(path)
            .map_err(|e| OpError::Failed(format!("the op path {path}: {e}")))?;
        let request = match method {
            Method::Get => self.http.get(url),
            Method::Post => self.http.post(url),
        };
        let mut request = crate::visitor::forward(request).header(API_KEY_HEADER, self.api_key.clone());
        if let Some(bearer) = bearer {
            let mut authorization = HeaderValue::from_str(&format!("Bearer {bearer}"))
                .map_err(|_| OpError::Failed("the session's access token is not a header value".to_string()))?;
            authorization.set_sensitive(true);
            request = request.header(AUTHORIZATION, authorization);
        }
        if let Some(body) = body {
            request = request.json(body);
        }
        if let Some(within) = within {
            request = request.timeout(within);
        }
        let response = request.send().await?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        Err(match status {
            StatusCode::UNAUTHORIZED => OpError::Unauthorized,
            StatusCode::FORBIDDEN => {
                let text = response.text().await.unwrap_or_default();
                OpError::Forbidden(text.chars().take(REASON_TEXT).collect())
            }
            StatusCode::NOT_FOUND => OpError::NotFound,
            StatusCode::BAD_REQUEST => {
                let text = response.text().await.unwrap_or_default();
                OpError::Invalid(text.chars().take(REASON_TEXT).collect())
            }
            StatusCode::CONFLICT => {
                let text = response.text().await.unwrap_or_default();
                OpError::Conflict(text.chars().take(REASON_TEXT).collect())
            }
            StatusCode::SERVICE_UNAVAILABLE => {
                let text = response.text().await.unwrap_or_default();
                let reason: String = text.chars().take(REASON_TEXT).collect();
                OpError::Unavailable(format!("{path} answered {status}: {reason}"))
            }
            other => OpError::Failed(format!("{path} answered {other}")),
        })
    }

    /// Calls the op at `path` as [`Gateway::request`] does and decodes its answer.
    async fn fetch<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        bearer: Option<&str>,
        body: Option<&serde_json::Value>,
    ) -> Result<T, OpError> {
        let response = self.request(method, path, bearer, body).await?;
        decode(path, response).await
    }

    /// The repositories the user whose access token is `bearer` can read (`lorehub.list`), paged to
    /// the end, kept up to [`LISTING_CAP`]. An id that is not 32 lowercase hex digits is skipped.
    pub(crate) async fn repositories(&self, bearer: &str) -> Result<Listing<ListedRepository>, OpError> {
        self.listing("lorehub/repositories/list", Some(bearer)).await
    }

    /// The repositories Lore's anonymous client can read (`lorehub.publicList`, the API key alone),
    /// paged and kept as [`Gateway::repositories`] does; every row is marked public.
    pub(crate) async fn public_repositories(&self) -> Result<Listing<ListedRepository>, OpError> {
        let mut listing = self.listing("lorehub/public/repositories/list", None).await?;
        for entry in &mut listing.entries {
            entry.public = true;
        }
        Ok(listing)
    }

    /// One `lorehub.publicSearch` page (the API key alone) and the cursor of the next, empty on the last; every row is
    /// marked public. An id that is not 32 lowercase hex digits is skipped.
    pub(crate) async fn public_search(
        &self,
        query: &str,
        topic: &str,
        cursor: &str,
        limit: u32,
    ) -> Result<(Vec<ListedRepository>, String), OpError> {
        const PATH: &str = "lorehub/public/repositories/search";
        let body = serde_json::json!({ "query": query, "topic": topic, "cursor": cursor, "limit": limit });
        let page: RepositoryPage = self.call(PATH, None, &body).await?;
        let rows = page.repositories.into_iter().filter_map(|r| listed(PATH, r));
        let rows = rows.map(|mut row| {
            row.public = true;
            row
        });
        Ok((rows.collect(), page.next))
    }

    /// The names of the repositories on the first `lorehub.list` page ([`LIST_PAGE`] rows) of the user whose access
    /// token is `bearer`, by id, and whether the list goes on past it.
    pub(crate) async fn repository_names(&self, bearer: &str) -> Result<(HashMap<String, String>, bool), OpError> {
        let (repositories, more) = self.first_repositories(bearer).await?;
        Ok((repositories.into_iter().map(|r| (r.id.hex(), r.name)).collect(), more))
    }

    /// The first `lorehub.list` page ([`LIST_PAGE`] rows) of the user whose access token is `bearer`, and whether
    /// the list goes on past it. An id that is not 32 lowercase hex digits is skipped.
    pub(crate) async fn first_repositories(&self, bearer: &str) -> Result<(Vec<ListedRepository>, bool), OpError> {
        const PATH: &str = "lorehub/repositories/list";
        let body = serde_json::json!({ "cursor": "", "limit": LIST_PAGE });
        let page: RepositoryPage = self.call(PATH, Some(bearer), &body).await?;
        let more = !page.next.is_empty();
        Ok((
            page.repositories.into_iter().filter_map(|r| listed(PATH, r)).collect(),
            more,
        ))
    }

    /// The pages of the list op at `path` read to the end, as the user whose access token is
    /// `bearer` when given, kept up to [`LISTING_CAP`].
    async fn listing(&self, path: &str, bearer: Option<&str>) -> Result<Listing<ListedRepository>, OpError> {
        let mut listing = Listing::default();
        let mut cursor = String::new();
        // The pages a full listing needs, plus one; a list still going past them is cut.
        for _ in 0..=LISTING_CAP / LIST_PAGE as usize {
            let body = serde_json::json!({ "cursor": cursor, "limit": LIST_PAGE });
            let page: RepositoryPage = self.call(path, bearer, &body).await?;
            for repository in page.repositories {
                let Some(entry) = listed(path, repository) else {
                    continue;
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

    /// The pinned repositories of the user whose access token is `bearer` that the user still reads, newest pin
    /// first, at most `lorehubapi::MAX_PINS` (`lorehub.pinned`, one call); each row has no actions. An id that is not
    /// 32 lowercase hex digits is skipped.
    pub(crate) async fn pinned(&self, bearer: &str) -> Result<Vec<ListedRepository>, OpError> {
        const PATH: &str = "lorehub/pins/list";
        let page: RepositoryPage = self.call(PATH, Some(bearer), &serde_json::json!({})).await?;
        Ok(page.repositories.into_iter().filter_map(|r| listed(PATH, r)).collect())
    }

    /// Pins repository `id` for the user whose access token is `bearer` (`lorehub.pin`); pinning a pinned one is Ok.
    pub(crate) async fn pin(&self, bearer: &str, id: &RepositoryId) -> Result<(), OpError> {
        let path = format!("lorehub/repositories/{}/pin", id.hex());
        self.send(&path, Some(bearer), &serde_json::json!({})).await.map(drop)
    }

    /// Unpins repository `id` for the user whose access token is `bearer` (`lorehub.unpin`); Ok when it was not pinned.
    pub(crate) async fn unpin(&self, bearer: &str, id: &RepositoryId) -> Result<(), OpError> {
        let path = format!("lorehub/repositories/{}/unpin", id.hex());
        self.send(&path, Some(bearer), &serde_json::json!({})).await.map(drop)
    }

    /// Whether the user whose access token is `bearer` starred and watches repository `id` (`lorehub.marks`).
    pub(crate) async fn marks(&self, bearer: &str, id: &RepositoryId) -> Result<Marks, OpError> {
        let path = format!("lorehub/repositories/{}/marks", id.hex());
        self.call(&path, Some(bearer), &serde_json::json!({})).await
    }

    /// Stars (`starred`) repository `id` for the user whose access token is `bearer`, or takes the star back
    /// (`lorehub.setStar`); Ok when it already is as asked.
    pub(crate) async fn set_star(&self, bearer: &str, id: &RepositoryId, starred: bool) -> Result<(), OpError> {
        let path = format!("lorehub/repositories/{}/star", id.hex());
        let body = serde_json::json!({ "starred": starred });
        self.send(&path, Some(bearer), &body).await.map(drop)
    }

    /// Watches (`watching`) repository `id` for that user, or stops (`lorehub.setWatch`); as [`Gateway::set_star`].
    pub(crate) async fn set_watch(&self, bearer: &str, id: &RepositoryId, watching: bool) -> Result<(), OpError> {
        let path = format!("lorehub/repositories/{}/watch", id.hex());
        let body = serde_json::json!({ "watching": watching });
        self.send(&path, Some(bearer), &body).await.map(drop)
    }

    /// The page after `cursor` (empty: the first) of the branch events of the repositories the user whose access token
    /// is `bearer` reads, newest first, `limit` rows at most (1 to 50; `lorehub.activity`).
    pub(crate) async fn activity(&self, bearer: &str, cursor: &str, limit: u32) -> Result<ActivityPage, OpError> {
        let body = serde_json::json!({ "cursor": cursor, "limit": limit });
        self.call("lorehub/activity", Some(bearer), &body).await
    }

    /// Creates the repository `name` (`lorehub.create`) as the user whose access token is `bearer`;
    /// `public` asks that it be readable without signing in.
    pub(crate) async fn create(
        &self,
        bearer: &str,
        name: &str,
        description: &str,
        public: bool,
    ) -> Result<Created, OpError> {
        let body = serde_json::json!({ "name": name, "description": description, "public": public });
        self.call("lorehub/repositories", Some(bearer), &body).await
    }

    /// Deletes the repository `id` (`lorehub.delete`) as the user whose access token is `bearer`;
    /// `confirm_name` is the name the user typed.
    pub(crate) async fn delete(&self, bearer: &str, id: &RepositoryId, confirm_name: &str) -> Result<(), OpError> {
        let path = format!("lorehub/repositories/{}/delete", id.hex());
        let body = serde_json::json!({ "confirm_name": confirm_name });
        self.send(&path, Some(bearer), &body).await.map(drop)
    }

    /// The members of repository `id` and the roles the caller may give (`lorehub.members`), as the
    /// user whose access token is `bearer`.
    pub(crate) async fn members(&self, bearer: &str, id: &RepositoryId) -> Result<Members, OpError> {
        let path = format!("lorehub/repositories/{}/members/list", id.hex());
        self.call(&path, Some(bearer), &serde_json::json!({})).await
    }

    /// The users who may review repository `id` (`lorehub.reviewerCandidates`), as the user whose access token is
    /// `bearer`; a gateway without the op answers not found.
    pub(crate) async fn reviewer_candidates(
        &self,
        bearer: &str,
        id: &RepositoryId,
    ) -> Result<ReviewerCandidates, OpError> {
        let path = format!("lorehub/repositories/{}/reviewer-candidates/list", id.hex());
        self.call(&path, Some(bearer), &serde_json::json!({})).await
    }

    /// The page after `cursor` (empty: the first) of the locks held on the branch named `branch` of
    /// repository `id`: `lorehub.locks` as the user whose access token is `bearer`, or with no bearer
    /// `lorehub.publicLocks`, the API key alone.
    pub(crate) async fn locks(
        &self,
        bearer: Option<&str>,
        id: &RepositoryId,
        branch: &str,
        cursor: &str,
    ) -> Result<LockPage, OpError> {
        let path = match bearer {
            Some(_) => format!("lorehub/repositories/{}/locks/list", id.hex()),
            None => format!("lorehub/public/repositories/{}/locks/list", id.hex()),
        };
        let body = serde_json::json!({ "branch": branch, "cursor": cursor, "limit": LOCK_PAGE });
        self.call(&path, bearer, &body).await
    }

    /// The accounts of the users `ids` (at most 256) on repository `id` (`lorehub.users`), as the user whose access
    /// token is `bearer`; an id no account has is left out. NotFound when the user cannot read the repository.
    pub(crate) async fn users(&self, bearer: &str, id: &RepositoryId, ids: &[&str]) -> Result<Vec<Account>, OpError> {
        let path = format!("lorehub/repositories/{}/users", id.hex());
        let accounts: Accounts = self
            .call(&path, Some(bearer), &serde_json::json!({ "ids": ids }))
            .await?;
        Ok(accounts.users)
    }

    /// The handles of the users `ids` (at most 256) on repository `id` (`lorehub.publicUsers`), the API key alone: one
    /// per id in the order sent, "" for an id no account has. NotFound when the repository is not public.
    pub(crate) async fn public_users(&self, id: &RepositoryId, ids: &[&str]) -> Result<Vec<String>, OpError> {
        let path = format!("lorehub/public/repositories/{}/users", id.hex());
        let handles: PublicHandles = self.call(&path, None, &serde_json::json!({ "ids": ids })).await?;
        Ok(handles.handles)
    }

    /// The page after `cursor` (empty: the first) of the locks the user whose access token is `bearer` holds, in
    /// the repositories the user reads (`lorehub.myLocks`), `limit` rows at most. Sent once, never retried.
    pub(crate) async fn my_locks(&self, bearer: &str, cursor: &str, limit: u32) -> Result<LockPage, OpError> {
        let body = serde_json::json!({ "cursor": cursor, "limit": limit });
        self.call("lorehub/my-locks/list", Some(bearer), &body).await
    }

    /// Gives the user whose handle is `handle` the role `role` on repository `id`
    /// (`lorehub.addMember`), as the user whose access token is `bearer`.
    pub(crate) async fn add_member(
        &self,
        bearer: &str,
        id: &RepositoryId,
        handle: &str,
        role: &str,
    ) -> Result<(), OpError> {
        let path = format!("lorehub/repositories/{}/members", id.hex());
        let body = serde_json::json!({ "handle": handle, "role": role });
        self.send(&path, Some(bearer), &body).await.map(drop)
    }

    /// Changes the role of member `user` on repository `id` from `shown_role`, the role the page
    /// showed, to `role` (`lorehub.changeMember`), as the user whose access token is `bearer`.
    pub(crate) async fn change_member(
        &self,
        bearer: &str,
        id: &RepositoryId,
        user: &str,
        role: &str,
        shown_role: &str,
    ) -> Result<(), OpError> {
        let path = format!("lorehub/repositories/{}/members/change", id.hex());
        let body = serde_json::json!({ "user": user, "role": role, "shown_role": shown_role });
        self.send(&path, Some(bearer), &body).await.map(drop)
    }

    /// Takes the role `shown_role`, the one the page showed, of member `user` on repository `id`
    /// away (`lorehub.removeMember`), as the user whose access token is `bearer`.
    pub(crate) async fn remove_member(
        &self,
        bearer: &str,
        id: &RepositoryId,
        user: &str,
        shown_role: &str,
    ) -> Result<(), OpError> {
        let path = format!("lorehub/repositories/{}/members/remove", id.hex());
        let body = serde_json::json!({ "user": user, "shown_role": shown_role });
        self.send(&path, Some(bearer), &body).await.map(drop)
    }

    /// Protects (`protected`) or unprotects the branch named `branch` of repository `id`
    /// (`lorehub.protect`), as the user whose access token is `bearer`.
    pub(crate) async fn protect(
        &self,
        bearer: &str,
        id: &RepositoryId,
        branch: &str,
        protected: bool,
    ) -> Result<(), OpError> {
        let path = format!("lorehub/repositories/{}/protect", id.hex());
        let body = serde_json::json!({ "branch": branch, "protected": protected });
        self.send(&path, Some(bearer), &body).await.map(drop)
    }

    /// Sets the description and topics of repository `id` (`lorehub.updateDetails`) as the user whose access token is
    /// `bearer`. `shown_description` and `shown_topics` are the values lorehub stored when the form was drawn (none:
    /// never set); when the stored ones differ the op answers Conflict and writes nothing.
    pub(crate) async fn update_details(
        &self,
        bearer: &str,
        id: &RepositoryId,
        description: &str,
        topics: &[String],
        shown_description: Option<&str>,
        shown_topics: &[String],
    ) -> Result<(), OpError> {
        let path = format!("lorehub/repositories/{}/details", id.hex());
        let body = serde_json::json!({
            "description": description,
            "topics": topics,
            "shown_description": shown_description,
            "shown_topics": shown_topics,
        });
        self.send(&path, Some(bearer), &body).await.map(drop)
    }

    /// Makes repository `id` public (`public`) or private from `shown_public`, the visibility the
    /// page showed (`lorehub.setVisibility`), as the user whose access token is `bearer`.
    pub(crate) async fn set_visibility(
        &self,
        bearer: &str,
        id: &RepositoryId,
        public: bool,
        shown_public: bool,
    ) -> Result<(), OpError> {
        let path = format!("lorehub/repositories/{}/visibility", id.hex());
        let body = serde_json::json!({ "public": public, "shown_public": shown_public });
        self.send(&path, Some(bearer), &body).await.map(drop)
    }
}

/// The listed row of `repository`, a row of the op at `path`; none, with a warning, for an id that is not 32 hex digits.
fn listed(path: &str, repository: Repository) -> Option<ListedRepository> {
    let Some(id) = RepositoryId::parse(&repository.id) else {
        tracing::warn!("{path} answered a repository id that is not 32 hex digits; skipped");
        return None;
    };
    Some(ListedRepository {
        id,
        name: repository.name,
        description: repository.description,
        default_branch: repository.default_branch.unwrap_or_default(),
        topics: repository.topics,
        registered_at: repository.registered_at,
        public: false,
        actions: repository.actions,
        last_push_at: repository.last_push_at,
        last_push_handle: repository.last_push_handle,
        locks: repository.locks,
        stars: repository.stars,
        watchers: repository.watchers,
    })
}

/// The answer of the op at `path` decoded as `T`.
async fn decode<T: DeserializeOwned>(path: &str, response: reqwest::Response) -> Result<T, OpError> {
    response
        .json::<T>()
        .await
        .map_err(|e| OpError::Failed(format!("{path}: {e}")))
}

#[cfg(test)]
#[path = "gateway_tests.rs"]
mod tests;

#[cfg(test)]
mod policy_tests;
