//! The webhooks ops on the fake gateway, served from an in-memory store (`Webhooks`): `POST /webhooks/sources/list`
//! (`webhooks.sources`), `POST /webhooks/subscriptions/list` (`webhooks.list`), `POST /webhooks/subscriptions`
//! (`webhooks.create`), `.../{id}/update`, `.../{id}/delete`, `.../{id}/rotate-secret`, `.../{id}/ping` and
//! `.../{id}/deliveries/list` (`webhooks.update`, `webhooks.delete`, `webhooks.rotateSecret`, `webhooks.ping`,
//! `webhooks.deliveries`), `POST /webhooks/deliveries/{id}/get` (`webhooks.delivery`) and `.../redeliver`
//! (`webhooks.redeliver`). Access is the fake's lorehub actions on the resource (`State::actions_on`, else
//! `State::actions`): none is NotFound, any without `admin` or `owner` is Forbidden, as the module answers for a
//! lorehub repository. The caller is `Reviews::caller_id`.

use std::collections::BTreeSet;

use axum::extract::{Path, State as Extract};
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};

use super::review::{answer, text, Answer, NOW};
use super::{record, FakeGateway, Head, State};

/// The module's Forbidden reason for a caller without a manage action.
pub(crate) const MAY_NOT_MANAGE: &str =
    "managing webhooks on this resource needs a manage action of every source of its kind";
// The module's Invalid reason for a create with no event type: the page's own text, one source.
use crate::webhooks_pages::NO_EVENT_TYPES;
/// The fake's Invalid reason for a URL that is not HTTPS.
pub(crate) const NOT_HTTPS: &str = "url must be https and resolve to a public address";

const INVALID: StatusCode = StatusCode::BAD_REQUEST;

/// The fake's subscriptions and deliveries, oldest first, and its injection knobs.
#[derive(Default)]
pub(crate) struct Webhooks {
    /// What `webhooks.sources` answers for the `lorehub` kind; empty answers [`offered`].
    pub(crate) offered: Vec<Value>,
    /// `(resource, webhooksapi::Subscription)`.
    subscriptions: Vec<(String, Value)>,
    /// `webhooksapi::Delivery` objects.
    deliveries: Vec<Value>,
    /// What `webhooks.ping` answers; none answers a 200 `ok` attempt.
    pub(crate) ping: Option<Value>,
    /// Every webhooks call whose path ends with `status_suffix` (empty: every one) answers this status, with
    /// `body` as its text.
    pub(crate) status: Option<(StatusCode, String)>,
    pub(crate) status_suffix: &'static str,
    seq: u64,
}

/// The event types the fake's lorehub and review sources declare.
pub(crate) fn offered() -> Vec<Value> {
    let row = |name: &str, source: &str, description: &str| json!({ "name": name, "version": 1, "description": description, "source": source, "read_action": "read" });
    vec![
        row("branch.pushed", "lorehub", "a branch moved to a new head"),
        row("branch.created", "lorehub", "a branch was created"),
        row("merge_request.opened", "review", "a merge request was opened"),
        row("merge_request.merged", "review", "a merge request was merged"),
    ]
}

impl Webhooks {
    fn next(&mut self, prefix: &str) -> String {
        self.seq += 1;
        format!("{prefix}{:012x}", self.seq)
    }

    /// Adds an active subscription of `creator` on `resource` and answers its id.
    pub(crate) fn add(&mut self, resource: &str, url: &str, event_types: &[&str], creator: &str) -> String {
        let id = self.next("00000000-0000-4000-8000-");
        let value = json!({
            "id": id,
            "url": url,
            "event_types": event_types,
            "description": "",
            "state": "active",
            "disabled_reason": null,
            "creator_id": creator,
            "revision": 1,
            "last_delivery": null,
        });
        self.subscriptions.push((resource.to_string(), value));
        id
    }

    /// The subscription `id`, to change its fields.
    pub(crate) fn subscription(&mut self, id: &str) -> &mut Value {
        self.subscriptions
            .iter_mut()
            .map(|(_, value)| value)
            .find(|value| value["id"] == id)
            .expect("no such subscription")
    }

    /// Adds a delivery of `event_type` in `state` to subscription `subscription` with `request_body` and
    /// `attempts` (`webhooksapi::Attempt` objects), newest so far, and answers its id. The subscription's last delivery
    /// becomes this one.
    pub(crate) fn add_delivery(
        &mut self,
        subscription: &str,
        event_type: &str,
        state: &str,
        request_body: &str,
        attempts: Vec<Value>,
    ) -> String {
        let id = self.next("00000000-0000-4000-9000-");
        let last_status = attempts.last().map_or(Value::Null, |a| a["status"].clone());
        let attempted_at = attempts.last().map_or(Value::Null, |a| a["attempted_at"].clone());
        let delivery = json!({
            "summary": {
                "id": id,
                "event_type": event_type,
                "event_version": 1,
                "state": state,
                "attempts": attempts.len(),
                "created_at": NOW,
                "last_status": last_status,
                "next_attempt_at": null,
            },
            "subscription_id": subscription,
            "request_body": request_body,
            "request_truncated": false,
            "attempts": attempts,
        });
        self.deliveries.push(delivery);
        self.subscription(subscription)["last_delivery"] = json!({
            "delivery_id": id,
            "state": state,
            "attempted_at": attempted_at,
            "status": last_status,
        });
        id
    }

    /// The delivery `id`, to change its fields.
    pub(crate) fn delivery(&mut self, id: &str) -> &mut Value {
        self.deliveries
            .iter_mut()
            .find(|value| value["summary"]["id"] == id)
            .expect("no such delivery")
    }

    /// What `webhooks.sources` answers for the `lorehub` kind.
    fn lorehub_offers(&self) -> Vec<Value> {
        if self.offered.is_empty() {
            offered()
        } else {
            self.offered.clone()
        }
    }

    fn resource_of(&self, id: &str) -> Option<String> {
        self.subscriptions
            .iter()
            .find(|(_, value)| value["id"] == id)
            .map(|(resource, _)| resource.clone())
    }
}

/// NotFound when the caller holds nothing on `resource`, Forbidden without `admin` or `owner`.
fn access(state: &State, resource: &str) -> Result<(), (StatusCode, &'static str)> {
    let default = vec!["read".to_string()];
    let actions = state
        .actions_on
        .get(resource)
        .or(state.actions.as_ref())
        .unwrap_or(&default);
    if actions.is_empty() {
        return Err((StatusCode::NOT_FOUND, ""));
    }
    if !actions.iter().any(|a| a == "admin" || a == "owner") {
        return Err((StatusCode::FORBIDDEN, MAY_NOT_MANAGE));
    }
    Ok(())
}

/// The resource of subscription `id` once the caller may manage it.
fn managed(state: &State, id: &str) -> Result<String, (StatusCode, &'static str)> {
    let resource = state.webhooks.resource_of(id).ok_or((StatusCode::NOT_FOUND, ""))?;
    access(state, &resource)?;
    Ok(resource)
}

fn sources(state: &State, body: &Value) -> Answer {
    let offered = if text(body, "kind") != "lorehub" {
        Vec::new()
    } else {
        state.webhooks.lorehub_offers()
    };
    Ok(Json(offered).into_response())
}

fn list(state: &State, body: &Value) -> Answer {
    let resource = text(body, "resource");
    access(state, &resource)?;
    let rows: Vec<&Value> = state
        .webhooks
        .subscriptions
        .iter()
        .filter(|(on, _)| *on == resource)
        .map(|(_, value)| value)
        .collect();
    Ok(Json(rows).into_response())
}

fn create(state: &mut State, body: &Value) -> Answer {
    let resource = text(body, "resource");
    access(state, &resource)?;
    let url = text(body, "url");
    if !url.starts_with("https://") {
        return Err((INVALID, NOT_HTTPS));
    }
    let types: Vec<String> = body["event_types"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    if types.is_empty() {
        return Err((INVALID, NO_EVENT_TYPES));
    }
    let offers = state.webhooks.lorehub_offers();
    if let Some(name) = types
        .iter()
        .find(|name| !offers.iter().any(|offer| offer["name"] == name.as_str()))
    {
        // The module's Invalid text; owned, so it is answered here rather than as an `Answer` error.
        return Ok((INVALID, format!("event type {name:?} is not offered for this kind")).into_response());
    }
    let caller = state.reviews.caller_id.clone();
    let types: Vec<&str> = types.iter().map(String::as_str).collect();
    let id = state.webhooks.add(&resource, &url, &types, &caller);
    let subscription = state.webhooks.subscription(&id);
    subscription["description"] = json!(text(body, "description"));
    let subscription = subscription.clone();
    let secret = state.webhooks.next("whsec_created");
    Ok((
        StatusCode::CREATED,
        Json(json!({ "subscription": subscription, "secret": secret })),
    )
        .into_response())
}

fn update(state: &mut State, id: &str, body: &Value) -> Answer {
    managed(state, id)?;
    let caller = state.reviews.caller_id.clone();
    let subscription = state.webhooks.subscription(id);
    if subscription["revision"] != body["revision"] {
        return Err((StatusCode::CONFLICT, "revision is stale"));
    }
    // The store's rule: the caller becomes the creator when the type set differs or a disabled one is re-enabled.
    let set = |value: &Value| -> BTreeSet<String> {
        value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect()
    };
    let retyped = !body["event_types"].is_null() && set(&body["event_types"]) != set(&subscription["event_types"]);
    let reenabled = body["active"].as_bool() == Some(true) && subscription["state"] == "disabled";
    for key in ["url", "event_types", "description"] {
        if !body[key].is_null() {
            subscription[key] = body[key].clone();
        }
    }
    if retyped || reenabled {
        subscription["creator_id"] = json!(caller);
    }
    match body["active"].as_bool() {
        Some(true) => {
            subscription["state"] = json!("active");
            subscription["disabled_reason"] = Value::Null;
        }
        Some(false) => {
            subscription["state"] = json!("disabled");
            subscription["disabled_reason"] = json!("manager");
        }
        None => {}
    }
    let revision = subscription["revision"].as_i64().unwrap_or(0) + 1;
    subscription["revision"] = json!(revision);
    Ok(Json(subscription.clone()).into_response())
}

fn delete(state: &mut State, id: &str) -> Answer {
    managed(state, id)?;
    state.webhooks.subscriptions.retain(|(_, value)| value["id"] != id);
    state.webhooks.deliveries.retain(|value| value["subscription_id"] != id);
    Ok(StatusCode::NO_CONTENT.into_response())
}

fn rotate(state: &mut State, id: &str) -> Answer {
    managed(state, id)?;
    let secret = state.webhooks.next("whsec_rotated");
    let subscription = state.webhooks.subscription(id);
    let revision = subscription["revision"].as_i64().unwrap_or(0) + 1;
    subscription["revision"] = json!(revision);
    Ok(Json(json!({ "secret": secret, "revision": revision })).into_response())
}

fn ping(state: &State, id: &str) -> Answer {
    managed(state, id)?;
    let attempt = state.webhooks.ping.clone().unwrap_or_else(|| {
        json!({ "number": 1, "attempted_at": NOW, "status": 200, "error": null, "duration_ms": 48,
                "response_body": "ok", "response_truncated": false })
    });
    Ok(Json(attempt).into_response())
}

fn deliveries(state: &State, id: &str, body: &Value) -> Answer {
    managed(state, id)?;
    let limit = match body["limit"].as_u64().unwrap_or(0) {
        0 => return Err((INVALID, "limit must be positive")),
        limit => limit.min(100) as usize,
    };
    let cursor = text(body, "cursor");
    let skip: usize = if cursor.is_empty() {
        0
    } else {
        cursor.parse().map_err(|_| (INVALID, "malformed cursor"))?
    };
    let rows: Vec<&Value> = state
        .webhooks
        .deliveries
        .iter()
        .rev()
        .filter(|value| value["subscription_id"] == id)
        .collect();
    let page: Vec<&Value> = rows
        .iter()
        .skip(skip)
        .take(limit)
        .map(|value| &value["summary"])
        .collect();
    let next = if skip + limit < rows.len() {
        (skip + limit).to_string()
    } else {
        String::new()
    };
    Ok(Json(json!({ "deliveries": page, "next_cursor": next })).into_response())
}

/// The delivery `id` once the caller may manage its subscription.
fn found(state: &State, id: &str) -> Result<Value, (StatusCode, &'static str)> {
    let delivery = state
        .webhooks
        .deliveries
        .iter()
        .find(|value| value["summary"]["id"] == id)
        .ok_or((StatusCode::NOT_FOUND, ""))?;
    managed(state, delivery["subscription_id"].as_str().unwrap_or_default())?;
    Ok(delivery.clone())
}

fn delivery(state: &State, id: &str) -> Answer {
    Ok(Json(found(state, id)?).into_response())
}

fn redeliver(state: &mut State, id: &str) -> Answer {
    let delivery = found(state, id)?;
    if delivery["summary"]["state"] == "pending" {
        return Err((StatusCode::CONFLICT, "delivery is pending"));
    }
    let subscription = delivery["subscription_id"].as_str().unwrap_or_default().to_string();
    if state.webhooks.subscription(&subscription)["state"] != "active" {
        return Err((StatusCode::CONFLICT, "subscription is disabled"));
    }
    state.webhooks.delivery(id)["summary"]["state"] = json!("pending");
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// The webhooks routes on `fake`'s state.
pub(super) fn routes() -> Router<FakeGateway> {
    Router::new()
        .route("/webhooks/sources/list", post(on_collection))
        .route("/webhooks/subscriptions/list", post(on_collection))
        .route("/webhooks/subscriptions", post(on_collection))
        .route("/webhooks/subscriptions/{id}/{op}", post(on_subscription))
        .route("/webhooks/subscriptions/{id}/deliveries/list", post(on_deliveries))
        .route("/webhooks/deliveries/{id}/{op}", post(on_delivery))
}

/// Records the call and answers the status the webhooks ops are set to fail with.
fn fault(fake: &FakeGateway, uri: &Uri, head: &Head, body: &Value) -> Option<Response> {
    if let Some(status) = record(fake, uri.path().to_string(), head, body) {
        return Some(status.into_response());
    }
    let state = fake.state.lock().unwrap();
    let webhooks = &state.webhooks;
    webhooks
        .status
        .clone()
        .filter(|_| uri.path().ends_with(webhooks.status_suffix))
        .map(IntoResponse::into_response)
}

async fn on_collection(Extract(fake): Extract<FakeGateway>, uri: Uri, head: Head, Json(body): Json<Value>) -> Response {
    if let Some(response) = fault(&fake, &uri, &head, &body) {
        return response;
    }
    let mut state = fake.state.lock().unwrap();
    answer(match uri.path() {
        "/webhooks/sources/list" => sources(&state, &body),
        "/webhooks/subscriptions/list" => list(&state, &body),
        _ => create(&mut state, &body),
    })
}

async fn on_subscription(
    Extract(fake): Extract<FakeGateway>,
    Path((id, op)): Path<(String, String)>,
    uri: Uri,
    head: Head,
    Json(body): Json<Value>,
) -> Response {
    if let Some(response) = fault(&fake, &uri, &head, &body) {
        return response;
    }
    let mut state = fake.state.lock().unwrap();
    answer(match op.as_str() {
        "update" => update(&mut state, &id, &body),
        "delete" => delete(&mut state, &id),
        "rotate-secret" => rotate(&mut state, &id),
        "ping" => ping(&state, &id),
        _ => Err((StatusCode::NOT_FOUND, "")),
    })
}

async fn on_deliveries(
    Extract(fake): Extract<FakeGateway>,
    Path(id): Path<String>,
    uri: Uri,
    head: Head,
    Json(body): Json<Value>,
) -> Response {
    if let Some(response) = fault(&fake, &uri, &head, &body) {
        return response;
    }
    let state = fake.state.lock().unwrap();
    answer(deliveries(&state, &id, &body))
}

async fn on_delivery(
    Extract(fake): Extract<FakeGateway>,
    Path((id, op)): Path<(String, String)>,
    uri: Uri,
    head: Head,
    Json(body): Json<Value>,
) -> Response {
    if let Some(response) = fault(&fake, &uri, &head, &body) {
        return response;
    }
    let mut state = fake.state.lock().unwrap();
    answer(match op.as_str() {
        "get" => delivery(&state, &id),
        "redeliver" => redeliver(&mut state, &id),
        _ => Err((StatusCode::NOT_FOUND, "")),
    })
}
