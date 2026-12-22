//! The fake's draft comments: `review.saveDraft`, `review.deleteDraft`, `review.drafts` and the drafts a review
//! sends, each user's own, with reviewapi's refusals.

use super::*;

/// `reviewapi::MAX_DRAFT_COMMENTS`.
const MAX_DRAFTS: usize = 50;
const NO_DRAFT: (StatusCode, &str) = (StatusCode::NOT_FOUND, "no draft with that id");
pub(super) const DRAFTS_MOVED: (StatusCode, &str) = (
    StatusCode::CONFLICT,
    "a draft comment changed or is gone; reload your drafts",
);

pub(super) fn routes() -> Router<FakeGateway> {
    Router::new()
        .route("/review/merge-requests/{id}/drafts/list", post(list))
        .route("/review/merge-requests/{id}/drafts/delete", post(delete))
}

async fn list(
    Extract(fake): Extract<FakeGateway>,
    Path(id): Path<String>,
    uri: Uri,
    head: Head,
    Json(body): Json<Value>,
) -> Response {
    if let Some(status) = record(&fake, uri.path().to_string(), &head, &body) {
        return status.into_response();
    }
    let delay = fake.state.lock().unwrap().reviews.drafts_delay;
    if let Some(delay) = delay {
        tokio::time::sleep(delay).await;
    }
    let mut state = fake.state.lock().unwrap();
    let reviews = &mut state.reviews;
    if reviews.without_drafts {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Some(status) = reviews.drafts_status {
        return status.into_response();
    }
    let key = (reviews.caller_id.clone(), id);
    Json(json!(reviews.drafts.get(&key).cloned().unwrap_or_default())).into_response()
}

async fn delete(
    Extract(fake): Extract<FakeGateway>,
    Path(id): Path<String>,
    uri: Uri,
    head: Head,
    Json(body): Json<Value>,
) -> Response {
    if let Some(status) = record(&fake, uri.path().to_string(), &head, &body) {
        return status.into_response();
    }
    answer(fake.state.lock().unwrap().reviews.delete_draft(&id, &body))
}

impl Reviews {
    fn delete_draft(&mut self, id: &str, body: &Value) -> Answer {
        if let Some(refusal) = self.write_refusal {
            return Err(refusal);
        }
        let draft_id = text(body, "draft_id");
        let held = self.drafts.entry((self.caller_id.clone(), id.to_string())).or_default();
        let before = held.len();
        held.retain(|d| d["id"] != draft_id.as_str());
        if self.without_drafts || held.len() == before {
            return Err(NO_DRAFT);
        }
        Ok(StatusCode::NO_CONTENT.into_response())
    }

    pub(super) fn save_draft(&mut self, id: &str, body: &Value) -> Answer {
        if self.without_drafts {
            return Err((StatusCode::NOT_FOUND, ""));
        }
        if text(body, "body").is_empty() {
            return Err((INVALID, "body must not be empty"));
        }
        self.open(id)?;
        let key = (self.caller_id.clone(), id.to_string());
        let draft_id = text(body, "draft_id");
        if !draft_id.is_empty() {
            let held = self.drafts.entry(key).or_default();
            let draft = held.iter_mut().find(|d| d["id"] == draft_id.as_str()).ok_or(NO_DRAFT)?;
            draft["body"] = body["body"].clone();
            return Ok(Json(draft.clone()).into_response());
        }
        if self.drafts.get(&key).map_or(0, Vec::len) >= MAX_DRAFTS {
            return Err((
                StatusCode::CONFLICT,
                "too many unsent draft comments on this merge request",
            ));
        }
        let draft = json!({
            "id": self.next_uuid(),
            "body": body["body"],
            "file": text(body, "file"),
            "line": body["line"].as_i64().unwrap_or(0),
            "side": text(body, "side"),
            "revision": text(body, "revision"),
            "thread_root": text(body, "thread_root"),
            "created_at": NOW,
        });
        self.drafts.entry(key).or_default().push(draft.clone());
        Ok(Json(draft).into_response())
    }

    /// The drafts `body`'s `draft_ids` names, oldest first; [`DRAFTS_MOVED`] unless each is the caller's on `id`.
    pub(super) fn named_drafts(&self, id: &str, body: &Value) -> Result<Vec<Value>, (StatusCode, &'static str)> {
        let named = texts(body, "draft_ids");
        if named.len() > MAX_DRAFTS {
            return Err((INVALID, "at most 50 drafts"));
        }
        let held = self.drafts.get(&(self.caller_id.clone(), id.to_string()));
        let found: Vec<Value> = held
            .into_iter()
            .flatten()
            .filter(|d| named.iter().any(|id| d["id"] == id.as_str()))
            .cloned()
            .collect();
        if found.len() != named.len() {
            return Err(DRAFTS_MOVED);
        }
        Ok(found)
    }

    /// Turns `drafts` into comments of `id`.
    pub(super) fn send_drafts(&mut self, id: &str, drafts: &[Value]) {
        if let Some(held) = self.drafts.get_mut(&(self.caller_id.clone(), id.to_string())) {
            held.retain(|d| !drafts.iter().any(|sent| sent["id"] == d["id"]));
        }
        for draft in drafts {
            let root = text(draft, "thread_root");
            self.push_comment(id, draft, &root);
        }
    }
}
