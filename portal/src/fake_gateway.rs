//! A fake Swarog gateway in-process over loopback HTTP/1: `POST /lorehub/repositories/list` answering
//! the repositories of a fake loreserver's state (`repositories`, the signed-in user's) as `lorehub.list`
//! pages, `POST /lorehub/public/repositories/list` its `public` ones as `lorehub.publicList` pages,
//! `POST /lorehub/repositories` (`lorehub.create`), `POST /lorehub/repositories/{id}/delete`
//! (`lorehub.delete`), `POST /lorehub/repositories/{id}/members/list` (`lorehub.members`) and the member
//! writes `POST /lorehub/repositories/{id}/members`, `.../members/change` and `.../members/remove`
//! (`lorehub.addMember`, `lorehub.changeMember`, `lorehub.removeMember`), `.../protect` (`lorehub.protect`),
//! `.../visibility` (`lorehub.setVisibility`), `.../details` (`lorehub.updateDetails`), `.../locks/list` (`lorehub.locks`) and
//! `POST /lorehub/public/repositories/{id}/locks/list` (`lorehub.publicLocks`), `POST /lorehub/my-locks/list` (`lorehub.myLocks`), `.../users` (`lorehub.users`) and `POST /lorehub/public/repositories/{id}/users` (`lorehub.publicUsers`), `POST /lorehub/activity`
//! (`lorehub.activity`), `POST /lorehub/pins/list` (`lorehub.pinned`), `.../pin` and `.../unpin` (`lorehub.pin`,
//! `lorehub.unpin`), `.../marks`, `.../star` and `.../watch` (`lorehub.marks`, `lorehub.setStar`, `lorehub.setWatch`), the review ops (`review`, `review_revisions`), the inbox ops (`inbox`), the five agent account ops (`accounts`) and the webhooks ops (`webhooks`). It records each call's method, path, `X-Api-Key`, bearer and body, and can answer every
//! call, or only the writes, with one status instead. A call no route takes is recorded too and answered 404.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::extract::{FromRequestParts, Path, State as Extract};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use lore_wire::lore::model::v1::Repository;
use lore_wire::lore::thin_client::v1::RevisionTreeResponse;
use tokio::net::TcpListener;

use crate::gateway::API_KEY_HEADER;
use crate::lore::fake_lore::FakeLore;
use crate::lore::RepositoryId;

pub(crate) mod accounts;
pub(crate) mod inbox;
pub(crate) mod review;
pub(crate) mod tracker;
pub(crate) mod webhooks;

/// One call as the fake took it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Call {
    pub(crate) method: String,
    pub(crate) path: String,
    pub(crate) api_key: Option<String>,
    pub(crate) bearer: Option<String>,
    pub(crate) forwarded_for: Option<String>,
    pub(crate) body: serde_json::Value,
}

impl Call {
    /// One of the shell's review counts for `user`: the one-row `review.list` of their open merge requests as
    /// reviewer or as author.
    pub(crate) fn is_shell_count(&self, user: &str) -> bool {
        let mine = self.body["reviewer_id"] == user || self.body["author_id"] == user;
        self.path.ends_with("/merge-requests/list") && self.body["limit"] == 1 && self.body["state"] == "open" && mine
    }

    /// One of the three calls the shell makes on every signed-in page for `user`: an [`Call::is_shell_count`] or the
    /// first page of `lorehub.myLocks` it counts.
    pub(crate) fn is_shell_call(&self, user: &str) -> bool {
        let my_locks = self.path == "/lorehub/my-locks/list"
            && self.body["cursor"] == ""
            && self.body["limit"] == crate::shell::COUNT_CAP;
        self.is_shell_count(user) || my_locks
    }
}

#[derive(Default)]
pub(crate) struct State {
    /// Every call answers this status, with `body` as its text.
    pub(crate) status: Option<(StatusCode, String)>,
    /// The most repositories one page holds, below the request's `limit`; 0 is no bound of its own.
    pub(crate) page: usize,
    /// `lorehub.list` answers this status, with `body` as its text.
    pub(crate) list_status: Option<(StatusCode, String)>,
    /// The caller's actions on every listed repository; none set answers `["read"]`.
    pub(crate) actions: Option<Vec<String>>,
    /// The caller's actions on the listed repository of this 32-hex id, over `actions`.
    pub(crate) actions_on: std::collections::HashMap<String, Vec<String>>,
    /// Fields added to every row of both lists (`last_push_at`, `locks`, ...).
    pub(crate) row: serde_json::Map<String, serde_json::Value>,
    /// What lorehub stores of the listed repository of this 32-hex id (`description`, `topics`, `registered_at`):
    /// the fields are put on its row of both lists and of the pins, over the fake loreserver's, and
    /// `lorehub.updateDetails` rewrites them.
    pub(crate) details: std::collections::HashMap<String, serde_json::Map<String, serde_json::Value>>,
    /// `lorehub.publicList` and `lorehub.publicSearch` answer this status, with `body` as its text.
    pub(crate) public_status: Option<(StatusCode, String)>,
    /// `lorehub.publicList` alone answers this status, with `body` as its text.
    pub(crate) public_list_status: Option<(StatusCode, String)>,
    /// Every create, delete, member write, protect and visibility write answers this status, with `body` as its text.
    pub(crate) write_status: Option<(StatusCode, String)>,
    /// A create's `visibility`; none set answers what the create asked for.
    pub(crate) visibility: Option<&'static str>,
    /// The answer of `lorehub.members`; none set answers no member and no grantable role.
    pub(crate) members: Option<serde_json::Value>,
    /// The answer of `lorehub.reviewerCandidates`; none set answers not found, as a gateway without the op.
    pub(crate) reviewer_candidates: Option<serde_json::Value>,
    /// `lorehub.reviewerCandidates` answers this status, with `body` as its text.
    pub(crate) reviewer_candidates_status: Option<(StatusCode, String)>,
    /// How long `lorehub.reviewerCandidates` waits before it answers.
    pub(crate) reviewer_candidates_delay: Option<std::time::Duration>,
    /// The rows `lorehub.locks` and `lorehub.publicLocks` page: those whose `branch` the request names, or every row
    /// when it names none.
    pub(crate) locks: Vec<serde_json::Value>,
    /// `lorehub.locks`, `lorehub.publicLocks` and `lorehub.myLocks` answer this status, with `body` as its text.
    pub(crate) locks_status: Option<(StatusCode, String)>,
    /// When set, `locks_status` spares the shell's `lorehub.myLocks` count ([`Call::is_shell_call`]), so a page's own
    /// locks read fails alone.
    pub(crate) locks_status_spares_shell: bool,
    /// Every `lorehub.locks` call answers after this long.
    pub(crate) locks_delay: Option<std::time::Duration>,
    /// Every `lorehub.myLocks` call answers after this long.
    pub(crate) my_locks_delay: Option<std::time::Duration>,
    /// When set, `my_locks_delay` spares the shell's `lorehub.myLocks` count, so a page's own locks read is slow alone.
    pub(crate) my_locks_delay_spares_shell: bool,
    /// The accounts `lorehub.users` knows (`id`, `handle`, `display_name`); it answers those whose `id` the request names,
    /// `lorehub.publicUsers` their handles.
    pub(crate) users: Vec<serde_json::Value>,
    /// `lorehub.users` and `lorehub.publicUsers` answer this status, with `body` as its text.
    pub(crate) users_status: Option<(StatusCode, String)>,
    /// The rows `lorehub.activity` pages (`lorehubapi::ActivityEvent` objects), newest first.
    pub(crate) activity: Vec<serde_json::Value>,
    /// `lorehub.activity` answers this status, with `body` as its text.
    pub(crate) activity_status: Option<(StatusCode, String)>,
    /// The 32-hex ids of the caller's pinned repositories, newest pin first.
    pub(crate) pins: Vec<String>,
    /// `lorehub.pinned` answers this status, with `body` as its text.
    pub(crate) pinned_status: Option<(StatusCode, String)>,
    /// `lorehub.pin` and `lorehub.unpin` answer this status, with `body` as its text.
    pub(crate) pin_status: Option<(StatusCode, String)>,
    /// The caller's (starred, watching) by 32-hex repository id; `lorehub.setStar` and `lorehub.setWatch` rewrite it and
    /// move the repository's `stars` and `watchers` in `details`.
    pub(crate) marks: std::collections::HashMap<String, (bool, bool)>,
    /// `lorehub.marks` answers this status, with `body` as its text.
    pub(crate) marks_status: Option<(StatusCode, String)>,
    /// The answer of `lorehub.commitChange` and `review.proposeChange`; none set answers not found, as a gateway without the op.
    pub(crate) commit_answer: Option<(StatusCode, String)>,
    /// The head and the root level the first branch of the fake loreserver has once `lorehub.commitChange` was called.
    pub(crate) commit_moves: Option<(tonic::codegen::Bytes, Vec<RevisionTreeResponse>)>,
    /// `review.activity` answers this status, with `body` as its text; `review_status` leaves it alone.
    pub(crate) review_activity_status: Option<(StatusCode, String)>,
    /// `notifications.list` answers this status, with `body` as its text.
    pub(crate) inbox_list_status: Option<(StatusCode, String)>,
    /// `review.list` and `review.openCounts` answer this status, with `body` as its text.
    pub(crate) review_status: Option<(StatusCode, String)>,
    /// When set, `review_status` answers only the `review.list` and `review.openCounts` calls whose body this keeps.
    pub(crate) review_status_when: Option<fn(&serde_json::Value) -> bool>,
    /// Every `review.list` and `review.openCounts` call answers after this long.
    pub(crate) review_delay: Option<std::time::Duration>,
    /// When set, `review_delay` holds back only the calls whose body this keeps.
    pub(crate) review_delay_when: Option<fn(&serde_json::Value) -> bool>,
    /// The merge requests the review ops serve.
    pub(crate) reviews: review::Reviews,
    /// The notifications the inbox ops serve, for the caller of `reviews`.
    pub(crate) inbox: inbox::Inbox,
    /// The agents the agent account ops serve.
    pub(crate) agents: accounts::Agents,
    /// Every agent account write (create, disable, enable, delete) answers this status, with `body` as its text;
    /// `accounts.listAgents` still answers.
    pub(crate) agents_write_status: Option<(StatusCode, String)>,
    /// The signed-in user's profile, login sessions, and Personal Access Tokens served by `accounts.me` and
    /// `accountsapi::Profile` ops.
    pub(crate) profile: accounts::Profile,
    /// The tracker projects, items, documents and injection knobs served by the tracker ops.
    pub(crate) tracker: tracker::Tracker,
    /// The subscriptions, deliveries and injection knobs served by the webhooks ops.
    pub(crate) webhooks: webhooks::Webhooks,
    pub(crate) calls: Vec<Call>,
}

#[derive(Clone)]
pub(crate) struct FakeGateway {
    pub(crate) state: Arc<Mutex<State>>,
    pub(crate) lore: FakeLore,
}

impl FakeGateway {
    /// A gateway whose `lorehub.list` answers `lore`'s `repositories` and `lorehub.publicList` its `public`.
    pub(crate) fn over(lore: &FakeLore) -> FakeGateway {
        FakeGateway {
            state: Arc::default(),
            lore: lore.clone(),
        }
    }

    pub(crate) fn calls(&self) -> Vec<Call> {
        self.state.lock().unwrap().calls.clone()
    }

    /// Serves the fake on a loopback port.
    pub(crate) async fn serve(&self) -> SocketAddr {
        let app = Router::new()
            .route("/lorehub/repositories/list", post(list))
            .route("/lorehub/public/repositories/list", post(public_list))
            .route("/lorehub/public/repositories/search", post(public_search))
            .route("/lorehub/repositories", post(create))
            .route("/lorehub/repositories/{id}/delete", post(delete))
            .route("/lorehub/repositories/{id}/members/list", post(members))
            .route(
                "/lorehub/repositories/{id}/reviewer-candidates/list",
                post(reviewer_candidates),
            )
            .route("/lorehub/repositories/{id}/members", post(write))
            .route("/lorehub/repositories/{id}/members/{write}", post(write))
            .route("/lorehub/repositories/{id}/protect", post(write))
            .route("/lorehub/repositories/{id}/details", post(update_details))
            .route("/lorehub/repositories/{id}/visibility", post(write))
            .route("/lorehub/repositories/{id}/locks/list", post(locks))
            .route("/lorehub/repositories/{id}/changes", post(commit_change))
            .route("/review/changes", post(commit_change))
            .route("/lorehub/repositories/{id}/users", post(users))
            .route("/lorehub/public/repositories/{id}/locks/list", post(public_locks))
            .route("/lorehub/public/repositories/{id}/users", post(public_users))
            .route("/lorehub/my-locks/list", post(my_locks))
            .route("/lorehub/activity", post(activity))
            .route("/lorehub/pins/list", post(pinned))
            .route("/lorehub/repositories/{id}/pin", post(pin))
            .route("/lorehub/repositories/{id}/unpin", post(pin))
            .route("/lorehub/repositories/{id}/marks", post(marks))
            .route("/lorehub/repositories/{id}/star", post(set_mark))
            .route("/lorehub/repositories/{id}/watch", post(set_mark))
            .merge(review::routes())
            .merge(inbox::routes())
            .merge(accounts::routes())
            .merge(tracker::routes())
            .merge(webhooks::routes())
            .fallback(unrouted)
            .with_state(self.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        addr
    }
}

/// The method and headers of a call the fake takes.
pub(crate) struct Head {
    method: Method,
    headers: HeaderMap,
}

impl<S: Send + Sync> FromRequestParts<S> for Head {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(Head {
            method: parts.method.clone(),
            headers: parts.headers.clone(),
        })
    }
}

/// Records the call to `path`: the status every call answers, if set.
fn record(fake: &FakeGateway, path: String, head: &Head, body: &serde_json::Value) -> Option<(StatusCode, String)> {
    let text = |name: &str| head.headers.get(name).and_then(|v| v.to_str().ok()).map(str::to_owned);
    let call = Call {
        method: head.method.to_string(),
        path,
        api_key: text(API_KEY_HEADER),
        bearer: text(header::AUTHORIZATION.as_str()),
        forwarded_for: text("x-forwarded-for"),
        body: body.clone(),
    };
    let mut state = fake.state.lock().unwrap();
    state.calls.push(call);
    state.status.clone()
}

async fn unrouted(Extract(fake): Extract<FakeGateway>, uri: Uri, head: Head) -> Response {
    record(&fake, uri.path().to_string(), &head, &serde_json::Value::Null);
    StatusCode::NOT_FOUND.into_response()
}

/// The repository id every create answers.
pub(crate) const CREATED_ID: &str = "00112233445566778899aabbccddeeff";

async fn create(Extract(fake): Extract<FakeGateway>, head: Head, Json(body): Json<serde_json::Value>) -> Response {
    let status = record(&fake, "/lorehub/repositories".to_string(), &head, &body);
    let state = fake.state.lock().unwrap();
    if let Some((status, text)) = status.or_else(|| state.write_status.clone()) {
        return (status, text).into_response();
    }
    let created = serde_json::json!({
        "id": CREATED_ID,
        "name": body["name"],
        "visibility": state.visibility.unwrap_or(if body["public"].as_bool().unwrap_or(false) { "public" } else { "private" }),
    });
    (StatusCode::CREATED, Json(created)).into_response()
}

async fn delete(
    Extract(fake): Extract<FakeGateway>,
    Path(id): Path<String>,
    head: Head,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let status = record(&fake, format!("/lorehub/repositories/{id}/delete"), &head, &body);
    let write_status = fake.state.lock().unwrap().write_status.clone();
    if let Some((status, text)) = status.or(write_status) {
        return (status, text).into_response();
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn members(
    Extract(fake): Extract<FakeGateway>,
    Path(id): Path<String>,
    head: Head,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let status = record(&fake, format!("/lorehub/repositories/{id}/members/list"), &head, &body);
    if let Some((status, text)) = status {
        return (status, text).into_response();
    }
    let members = fake.state.lock().unwrap().members.clone();
    Json(members.unwrap_or_else(|| serde_json::json!({ "members": [], "grantable": [] }))).into_response()
}

async fn reviewer_candidates(
    Extract(fake): Extract<FakeGateway>,
    Path(id): Path<String>,
    head: Head,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let path = format!("/lorehub/repositories/{id}/reviewer-candidates/list");
    let status = record(&fake, path, &head, &body);
    let (own, delay, answer) = {
        let state = fake.state.lock().unwrap();
        (
            state.reviewer_candidates_status.clone(),
            state.reviewer_candidates_delay,
            state.reviewer_candidates.clone(),
        )
    };
    if let Some(delay) = delay {
        tokio::time::sleep(delay).await;
    }
    match (status.or(own), answer) {
        (Some((status, text)), _) => (status, text).into_response(),
        (None, Some(answer)) => Json(answer).into_response(),
        (None, None) => StatusCode::NOT_FOUND.into_response(),
    }
}

/// `lorehub.addMember`, `lorehub.changeMember`, `lorehub.removeMember`, `lorehub.protect` and
/// `lorehub.setVisibility`, recorded under the path they were called on.
async fn write(
    Extract(fake): Extract<FakeGateway>,
    uri: axum::http::Uri,
    head: Head,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let status = record(&fake, uri.path().to_string(), &head, &body);
    let write_status = fake.state.lock().unwrap().write_status.clone();
    if let Some((status, text)) = status.or(write_status) {
        return (status, text).into_response();
    }
    StatusCode::NO_CONTENT.into_response()
}

/// `lorehub.commitChange` and `review.proposeChange`: `commit_answer`, after `commit_moves`.
async fn commit_change(
    Extract(fake): Extract<FakeGateway>,
    uri: Uri,
    head: Head,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let status = record(&fake, uri.path().to_string(), &head, &body);
    let (answer, moves) = {
        let mut state = fake.state.lock().unwrap();
        (state.commit_answer.clone(), state.commit_moves.take())
    };
    if let Some((latest, root)) = moves {
        let mut lore = fake.lore.state.lock().unwrap();
        lore.branches[0].latest = latest;
        lore.levels.insert(String::new(), root);
    }
    match status.or(answer) {
        Some((status, text)) => (status, [(header::CONTENT_TYPE, "application/json")], text).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// Whether the fake loreserver lists repository `id`, to the caller or publicly: what lorehub's mark ops read.
fn readable(fake: &FakeGateway, id: &str) -> bool {
    let lore = fake.lore.state.lock().unwrap();
    lore.repositories
        .iter()
        .chain(&lore.public)
        .any(|r| hex(r).as_deref() == Some(id))
}

/// `lorehub.marks`, or `marks_status`; NotFound for a repository the fake does not list.
async fn marks(
    Extract(fake): Extract<FakeGateway>,
    Path(id): Path<String>,
    head: Head,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let status = record(&fake, format!("/lorehub/repositories/{id}/marks"), &head, &body);
    let marks_status = fake.state.lock().unwrap().marks_status.clone();
    if let Some((status, text)) = status.or(marks_status) {
        return (status, text).into_response();
    }
    if !readable(&fake, &id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let (starred, watching) = fake.state.lock().unwrap().marks.get(&id).copied().unwrap_or_default();
    Json(serde_json::json!({ "starred": starred, "watching": watching })).into_response()
}

/// `lorehub.setStar` and `lorehub.setWatch`, or `write_status`: the wanted state, the count moved only when it
/// changes; setting one on a repository the fake does not list is NotFound.
async fn set_mark(
    Extract(fake): Extract<FakeGateway>,
    Path(id): Path<String>,
    uri: Uri,
    head: Head,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let status = record(&fake, uri.path().to_string(), &head, &body);
    let write_status = fake.state.lock().unwrap().write_status.clone();
    if let Some((status, text)) = status.or(write_status) {
        return (status, text).into_response();
    }
    let (key, count) = match uri.path().ends_with("/star") {
        true => ("starred", "stars"),
        false => ("watching", "watchers"),
    };
    let Some(wanted) = body[key].as_bool() else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if wanted && !readable(&fake, &id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let mut state = fake.state.lock().unwrap();
    let mark = state.marks.entry(id.clone()).or_default();
    let held = if key == "starred" { &mut mark.0 } else { &mut mark.1 };
    if *held != wanted {
        *held = wanted;
        let stored = state.details.entry(id).or_default();
        let before = stored.get(count).and_then(serde_json::Value::as_u64).unwrap_or(0);
        let after = if wanted { before + 1 } else { before.saturating_sub(1) };
        stored.insert(count.to_string(), after.into());
    }
    StatusCode::NO_CONTENT.into_response()
}

/// Puts what the fake's `details` hold for `row`'s id on `row`.
fn stored_details(fake: &FakeGateway, row: &mut serde_json::Value) {
    let stored = row["id"]
        .as_str()
        .and_then(|id| fake.state.lock().unwrap().details.get(id).cloned());
    if let (Some(stored), Some(row)) = (stored, row.as_object_mut()) {
        row.extend(stored);
    }
}

/// A description and topics as `lorehub.updateDetails` checks and stores them (`modules/lorehub/src/details.rs`): line
/// endings LF, each topic in lower case and once; the refusal's reason for one the op refuses.
fn checked_details(
    description: &serde_json::Value,
    topics: &serde_json::Value,
) -> Result<(Option<String>, Vec<String>), &'static str> {
    use crate::limits::{MAX_DESCRIPTION_BYTES, MAX_TOPICS, MAX_TOPIC_BYTES};
    let description = description
        .as_str()
        .map(|text| text.replace("\r\n", "\n").replace('\r', "\n"));
    if description
        .as_ref()
        .is_some_and(|text| text.len() > MAX_DESCRIPTION_BYTES || text.contains('\0'))
    {
        return Err(crate::reasons::MALFORMED_DESCRIPTION);
    }
    let mut checked: Vec<String> = Vec::new();
    for topic in topics.as_array().into_iter().flatten() {
        let topic = topic.as_str().unwrap_or_default();
        if topic.is_empty()
            || topic.len() > MAX_TOPIC_BYTES
            || !topic.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || topic.starts_with('-')
            || topic.ends_with('-')
        {
            return Err(crate::reasons::MALFORMED_TOPIC);
        }
        let topic = topic.to_ascii_lowercase();
        if checked.contains(&topic) {
            continue;
        }
        if checked.len() == MAX_TOPICS {
            return Err(crate::reasons::TOO_MANY_TOPICS);
        }
        checked.push(topic);
    }
    Ok((description, checked))
}

/// `lorehub.updateDetails`: `write_status`, else as the real op, Invalid for new or shown values it refuses
/// ([`checked_details`]), Conflict when the stored values are not the shown ones, else the new ones stored.
async fn update_details(
    Extract(fake): Extract<FakeGateway>,
    Path(id): Path<String>,
    head: Head,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let status = record(&fake, format!("/lorehub/repositories/{id}/details"), &head, &body);
    let mut state = fake.state.lock().unwrap();
    if let Some((status, text)) = status.or(state.write_status.clone()) {
        return (status, text).into_response();
    }
    let (new, shown) = match (
        checked_details(&body["description"], &body["topics"]),
        checked_details(&body["shown_description"], &body["shown_topics"]),
    ) {
        (Ok(new), Ok(shown)) => (new, shown),
        (Err(reason), _) | (_, Err(reason)) => return (StatusCode::BAD_REQUEST, reason).into_response(),
    };
    let stored = state.details.entry(id).or_default();
    let held = checked_details(
        stored.get("description").unwrap_or(&serde_json::Value::Null),
        stored.get("topics").unwrap_or(&serde_json::Value::Null),
    );
    if held != Ok(shown) {
        return (StatusCode::CONFLICT, crate::reasons::DETAILS_CHANGED).into_response();
    }
    stored.insert("description".to_string(), new.0.into());
    stored.insert("topics".to_string(), new.1.into());
    StatusCode::NO_CONTENT.into_response()
}

async fn list(Extract(fake): Extract<FakeGateway>, head: Head, Json(body): Json<serde_json::Value>) -> Response {
    let status = record(&fake, "/lorehub/repositories/list".to_string(), &head, &body);
    if let Some((status, text)) = status.or_else(|| fake.state.lock().unwrap().list_status.clone()) {
        return (status, text).into_response();
    }
    let (actions, actions_on) = {
        let state = fake.state.lock().unwrap();
        (
            state.actions.clone().unwrap_or_else(|| vec!["read".to_string()]),
            state.actions_on.clone(),
        )
    };
    let repositories = fake.lore.state.lock().unwrap().repositories.clone();
    let rows = repositories
        .iter()
        .filter_map(|r| {
            let id = hex(r)?;
            let actions = actions_on.get(&id).unwrap_or(&actions);
            Some(serde_json::json!({ "id": id, "name": r.name, "actions": actions }))
        })
        .collect();
    page(&fake, rows, &body, "repositories")
}

async fn locks(
    Extract(fake): Extract<FakeGateway>,
    Path(id): Path<String>,
    head: Head,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let status = record(&fake, format!("/lorehub/repositories/{id}/locks/list"), &head, &body);
    let delay = fake.state.lock().unwrap().locks_delay;
    if let Some(delay) = delay {
        tokio::time::sleep(delay).await;
    }
    let locks_status = fake.state.lock().unwrap().locks_status.clone();
    if let Some((status, text)) = status.or(locks_status) {
        return (status, text).into_response();
    }
    let rows = on_branch(&fake, &body);
    page(&fake, rows, &body, "locks")
}

/// `lorehub.users`: the `users` whose `id` the request's `ids` names, or `users_status`.
async fn users(
    Extract(fake): Extract<FakeGateway>,
    Path(id): Path<String>,
    head: Head,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let status = record(&fake, format!("/lorehub/repositories/{id}/users"), &head, &body);
    let state = fake.state.lock().unwrap();
    if let Some((status, text)) = status.or(state.users_status.clone()) {
        return (status, text).into_response();
    }
    let asked = body["ids"].as_array().cloned().unwrap_or_default();
    let users: Vec<_> = state
        .users
        .iter()
        .filter(|user| asked.contains(&user["id"]))
        .cloned()
        .collect();
    Json(serde_json::json!({ "users": users })).into_response()
}

/// `lorehub.publicUsers`: the handle in `users` of each id the request's `ids` names, in order, "" for an id none has;
/// or `users_status`, as `lorehub.users`.
async fn public_users(
    Extract(fake): Extract<FakeGateway>,
    Path(id): Path<String>,
    head: Head,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let status = record(&fake, format!("/lorehub/public/repositories/{id}/users"), &head, &body);
    let state = fake.state.lock().unwrap();
    if let Some((status, text)) = status.or(state.users_status.clone()) {
        return (status, text).into_response();
    }
    let asked = body["ids"].as_array().cloned().unwrap_or_default();
    let handle = |id: &serde_json::Value| {
        let user = state.users.iter().find(|user| user["id"] == *id);
        user.and_then(|user| user["handle"].as_str())
            .unwrap_or_default()
            .to_string()
    };
    let handles: Vec<String> = asked.iter().map(handle).collect();
    Json(serde_json::json!({ "handles": handles })).into_response()
}

/// The rows of `locks` on the branch the request `body` names; every row for an empty or missing branch.
fn on_branch(fake: &FakeGateway, body: &serde_json::Value) -> Vec<serde_json::Value> {
    let branch = body["branch"].as_str().unwrap_or_default();
    let state = fake.state.lock().unwrap();
    state
        .locks
        .iter()
        .filter(|row| branch.is_empty() || row["branch"] == branch)
        .cloned()
        .collect()
}

/// `lorehub.myLocks`: the rows of `locks` the review fake's caller holds, with `locks_status` as for `lorehub.locks`, after
/// `my_locks_delay`.
async fn my_locks(Extract(fake): Extract<FakeGateway>, head: Head, Json(body): Json<serde_json::Value>) -> Response {
    let status = record(&fake, "/lorehub/my-locks/list".to_string(), &head, &body);
    let delay = {
        let state = fake.state.lock().unwrap();
        let shell = body["cursor"] == "" && body["limit"] == crate::shell::COUNT_CAP;
        state
            .my_locks_delay
            .filter(|_| !(state.my_locks_delay_spares_shell && shell))
    };
    if let Some(delay) = delay {
        tokio::time::sleep(delay).await;
    }
    let (locks_status, rows) = {
        let state = fake.state.lock().unwrap();
        let held = |lock: &&serde_json::Value| lock["owner_id"] == state.reviews.caller_id.as_str();
        let shell = body["cursor"] == "" && body["limit"] == crate::shell::COUNT_CAP;
        let locks_status = state
            .locks_status
            .clone()
            .filter(|_| !(state.locks_status_spares_shell && shell));
        (
            locks_status,
            state.locks.iter().filter(held).cloned().collect::<Vec<_>>(),
        )
    };
    if let Some((status, text)) = status.or(locks_status) {
        return (status, text).into_response();
    }
    page(&fake, rows, &body, "locks")
}

/// `lorehub.publicLocks`: the same `locks` and `locks_status` as `lorehub.locks`.
async fn public_locks(
    Extract(fake): Extract<FakeGateway>,
    Path(id): Path<String>,
    head: Head,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let status = record(
        &fake,
        format!("/lorehub/public/repositories/{id}/locks/list"),
        &head,
        &body,
    );
    let locks_status = fake.state.lock().unwrap().locks_status.clone();
    if let Some((status, text)) = status.or(locks_status) {
        return (status, text).into_response();
    }
    let rows = on_branch(&fake, &body);
    page(&fake, rows, &body, "locks")
}

/// `lorehub.publicList`: the fake loreserver's `public` repositories, each with its description and
/// default branch, no action and no pusher id.
async fn public_list(Extract(fake): Extract<FakeGateway>, head: Head, Json(body): Json<serde_json::Value>) -> Response {
    let status = record(&fake, "/lorehub/public/repositories/list".to_string(), &head, &body);
    let public_status = {
        let state = fake.state.lock().unwrap();
        state.public_list_status.clone().or_else(|| state.public_status.clone())
    };
    if let Some((status, text)) = status.or(public_status) {
        return (status, text).into_response();
    }
    page(&fake, public_rows(&fake), &body, "repositories")
}

/// The fake loreserver's `public` repositories as `lorehub.publicList` answers them, before the added fields.
fn public_rows(fake: &FakeGateway) -> Vec<serde_json::Value> {
    let public = fake.lore.state.lock().unwrap().public.clone();
    public
        .iter()
        .filter_map(|r| {
            let id = hex(r)?;
            Some(serde_json::json!({
                "id": id,
                "name": r.name,
                "actions": [],
                "description": r.description,
                "default_branch": r.default_branch_name,
            }))
        })
        .collect()
}

/// `lorehub.publicSearch`, or `public_status`: as the real op (`modules/lorehub/src/search.rs`), a query over the cap or
/// with a NUL, a topic `updateDetails` would refuse and a cursor the fake did not give are Invalid; the rows of
/// `public_rows` with the added fields that hold the query (ignoring case, in the name, description or a topic) and the
/// topic, the latest push first, those never pushed last.
async fn public_search(
    Extract(fake): Extract<FakeGateway>,
    head: Head,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let status = record(&fake, "/lorehub/public/repositories/search".to_string(), &head, &body);
    let public_status = fake.state.lock().unwrap().public_status.clone();
    if let Some((status, text)) = status.or(public_status) {
        return (status, text).into_response();
    }
    let refused = |reason: &'static str| (StatusCode::BAD_REQUEST, reason).into_response();
    let text = |key: &str| body[key].as_str().unwrap_or_default().to_string();
    let query = text("query");
    if query.len() > crate::limits::MAX_QUERY_BYTES || query.contains('\0') {
        return refused(crate::reasons::MALFORMED_QUERY);
    }
    let topic = match text("topic") {
        topic if topic.is_empty() => topic,
        topic => match checked_details(&serde_json::Value::Null, &serde_json::json!([topic])) {
            Ok((_, mut topics)) => topics.remove(0),
            Err(reason) => return refused(reason),
        },
    };
    let cursor = text("cursor");
    if !cursor.is_empty() && cursor.parse::<usize>().is_err() {
        return refused(crate::reasons::MALFORMED_CURSOR);
    }
    let query = query.to_lowercase();
    let holds = |value: &serde_json::Value| value.as_str().is_some_and(|v| v.to_lowercase().contains(&query));
    let mut rows = decorated(&fake, public_rows(&fake));
    rows.retain(|row| {
        let topics = row["topics"].as_array().cloned().unwrap_or_default();
        (query.is_empty() || holds(&row["name"]) || holds(&row["description"]) || topics.iter().any(holds))
            && (topic.is_empty() || topics.iter().any(|t| t.as_str() == Some(topic.as_str())))
    });
    rows.sort_by(|a, b| b["last_push_at"].as_str().cmp(&a["last_push_at"].as_str()));
    paged(&fake, rows, &body, "repositories")
}

/// `lorehub.activity`: the page of `activity` after the offset `cursor`, `limit` clamped to 50, or `activity_status`. As the
/// real op (`modules/lorehub/src/activity.rs`), a cursor that is not one the fake gave and a limit of 0 are Invalid with
/// lorehub's reasons (`lorehubapi::reasons::MALFORMED_CURSOR`, `ZERO_LIMIT`).
async fn activity(Extract(fake): Extract<FakeGateway>, head: Head, Json(body): Json<serde_json::Value>) -> Response {
    let status = record(&fake, "/lorehub/activity".to_string(), &head, &body);
    let (activity_status, rows) = {
        let state = fake.state.lock().unwrap();
        (state.activity_status.clone(), state.activity.clone())
    };
    if let Some((status, text)) = status.or(activity_status) {
        return (status, text).into_response();
    }
    let start: usize = match body["cursor"].as_str().unwrap_or_default() {
        "" => 0,
        cursor => match cursor.parse() {
            Ok(start) => start,
            Err(_) => return (StatusCode::BAD_REQUEST, "lorehub: malformed cursor").into_response(),
        },
    };
    let limit = match body["limit"].as_u64().unwrap_or(0) {
        0 => return (StatusCode::BAD_REQUEST, "lorehub: zero limit").into_response(),
        limit => limit.min(u64::from(crate::gateway::ACTIVITY_PAGE)) as usize,
    };
    let end = (start + limit).min(rows.len());
    let next = if end < rows.len() {
        end.to_string()
    } else {
        String::new()
    };
    Json(serde_json::json!({ "items": rows[start.min(end)..end].to_vec(), "next": next })).into_response()
}

/// `lorehub.pinned`: the fake loreserver's repositories `pins` names, in `pins` order, each with no action and the
/// fake's added fields, or `pinned_status`.
async fn pinned(Extract(fake): Extract<FakeGateway>, head: Head, Json(body): Json<serde_json::Value>) -> Response {
    let status = record(&fake, "/lorehub/pins/list".to_string(), &head, &body);
    let (pinned_status, pins, extra) = {
        let state = fake.state.lock().unwrap();
        (state.pinned_status.clone(), state.pins.clone(), state.row.clone())
    };
    if let Some((status, text)) = status.or(pinned_status) {
        return (status, text).into_response();
    }
    let repositories = fake.lore.state.lock().unwrap().repositories.clone();
    let rows: Vec<serde_json::Value> = pins
        .iter()
        .filter_map(|pin| repositories.iter().find(|r| hex(r).as_deref() == Some(pin.as_str())))
        .map(|r| {
            let mut row = serde_json::json!({ "id": hex(r), "name": r.name, "actions": [] });
            row.as_object_mut().unwrap().extend(extra.clone());
            stored_details(&fake, &mut row);
            row
        })
        .collect();
    Json(serde_json::json!({ "repositories": rows, "next": "" })).into_response()
}

/// `lorehub.pin` and `lorehub.unpin`: a pin puts a repository of the fake loreserver first in `pins` (NotFound for
/// one it lacks), an unpin takes it out; or `pin_status`.
async fn pin(
    Extract(fake): Extract<FakeGateway>,
    Path(id): Path<String>,
    uri: Uri,
    head: Head,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let status = record(&fake, uri.path().to_string(), &head, &body);
    let pin_status = fake.state.lock().unwrap().pin_status.clone();
    if let Some((status, text)) = status.or(pin_status) {
        return (status, text).into_response();
    }
    let known = fake
        .lore
        .state
        .lock()
        .unwrap()
        .repositories
        .iter()
        .any(|r| hex(r).as_deref() == Some(id.as_str()));
    let mut state = fake.state.lock().unwrap();
    state.pins.retain(|pin| *pin != id);
    if uri.path().ends_with("/pin") {
        if !known {
            return StatusCode::NOT_FOUND.into_response();
        }
        state.pins.insert(0, id);
    }
    StatusCode::NO_CONTENT.into_response()
}

/// `r`'s id as 32 hex digits; `None` for an id that is not 16 bytes.
pub(super) fn hex(r: &Repository) -> Option<String> {
    <[u8; 16]>::try_from(r.id.as_ref())
        .ok()
        .map(|id| RepositoryId(id).hex())
}

/// `rows`, each with the fake's added fields and stored details.
fn decorated(fake: &FakeGateway, mut rows: Vec<serde_json::Value>) -> Vec<serde_json::Value> {
    let extra = fake.state.lock().unwrap().row.clone();
    for row in &mut rows {
        row.as_object_mut().unwrap().extend(extra.clone());
        stored_details(fake, row);
    }
    rows
}

/// The page of `rows` the request `body` asks for under `key`, each with the fake's added fields.
fn page(fake: &FakeGateway, rows: Vec<serde_json::Value>, body: &serde_json::Value, key: &str) -> Response {
    paged(fake, decorated(fake, rows), body, key)
}

/// The page of `rows` the request `body` asks for under `key`.
fn paged(fake: &FakeGateway, rows: Vec<serde_json::Value>, body: &serde_json::Value, key: &str) -> Response {
    let bound = fake.state.lock().unwrap().page;
    let start: usize = body["cursor"].as_str().unwrap_or_default().parse().unwrap_or(0);
    let mut limit = body["limit"].as_u64().unwrap_or(0) as usize;
    if bound > 0 {
        limit = limit.min(bound);
    }
    let end = (start + limit).min(rows.len());
    let next = if end < rows.len() {
        end.to_string()
    } else {
        String::new()
    };
    let rows = rows[start.min(end)..end].to_vec();
    Json(serde_json::json!({ key: rows, "next": next })).into_response()
}
