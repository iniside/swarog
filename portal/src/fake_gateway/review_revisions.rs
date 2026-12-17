use axum::extract::{Path, State as Extract};
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};

use super::super::{record, FakeGateway, Head};
use super::{
    answer, is_lore_id, is_revision, is_uuid_text, page, read_fault, text, Answer, Reviews, FILE_OVER_CAP, INVALID,
    MAX_FILE_BYTES, NOW,
};

const MAX_BODY_BYTES: usize = 8_192;
const MAX_ID_BYTES: usize = 64;
const NO_REVISION_THREAD: (StatusCode, &str) = (INVALID, "no comment with that id on this revision");

impl Reviews {
    fn revision_comments(&self, repository: &str, revision: &str, body: &Value) -> Answer {
        if !is_lore_id(repository) {
            return Err((INVALID, "repository must be 32 lowercase hex characters"));
        }
        if !is_revision(revision) {
            return Err((INVALID, "revision must be 64 lowercase hex characters"));
        }
        if body["limit"].as_i64().is_some_and(|limit| limit < 0) {
            return Err((INVALID, "limit must not be negative"));
        }
        page(Vec::new(), body)?;
        if self.unreadable.iter().any(|r| r == repository) {
            return Err((StatusCode::NOT_FOUND, ""));
        }
        let rows = self
            .revision_comments
            .get(&(repository.to_string(), revision.to_string()))
            .cloned()
            .unwrap_or_default();
        let (items, next_cursor) = page(rows, body)?;
        Ok(Json(json!({ "items": items, "next_cursor": next_cursor })).into_response())
    }

    fn comment_revision(&mut self, repository: &str, revision: &str, body: &Value) -> Answer {
        if let Some(refusal) = self.write_refusal {
            return Err(refusal);
        }
        if !is_lore_id(repository) {
            return Err((INVALID, "repository must be 32 lowercase hex characters"));
        }
        if !is_revision(revision) {
            return Err((INVALID, "revision must be 64 lowercase hex characters"));
        }
        let comment_body = text(body, "body");
        if comment_body.is_empty() {
            return Err((INVALID, "body must not be empty"));
        }
        if comment_body.len() > MAX_BODY_BYTES {
            return Err((INVALID, "body exceeds 8192 bytes"));
        }
        if comment_body.contains('\0') {
            return Err((INVALID, "body must not contain a NUL byte"));
        }
        let (file, side) = (text(body, "file"), text(body, "side"));
        if file.len() > MAX_FILE_BYTES {
            return Err(FILE_OVER_CAP);
        }
        if file.contains('\0') {
            return Err((INVALID, "file must not contain a NUL byte"));
        }
        let line = body["line"].as_i64().unwrap_or(0);
        if line < 0 {
            return Err((INVALID, "line must not be negative"));
        }
        if line > 0 && file.is_empty() {
            return Err((INVALID, "a line needs a file"));
        }
        if line > 0 && side != "old" && side != "new" {
            return Err((INVALID, r#"a line needs side "old" or "new""#));
        }
        if line == 0 && !side.is_empty() {
            return Err((INVALID, "a side needs a line"));
        }
        let root = text(body, "thread_root");
        if root.len() > MAX_ID_BYTES {
            return Err((INVALID, "thread_root exceeds 64 bytes"));
        }
        if !root.is_empty() && !is_uuid_text(&root) {
            return Err(NO_REVISION_THREAD);
        }
        let root = root.to_ascii_lowercase();
        if self.unreadable.iter().any(|r| r == repository) {
            return Err((StatusCode::NOT_FOUND, ""));
        }
        if !root.is_empty() {
            let existing = self
                .revision_comments
                .get(&(repository.to_string(), revision.to_string()))
                .and_then(|rows| rows.iter().find(|c| c["id"] == root))
                .ok_or(NO_REVISION_THREAD)?;
            if existing["thread_root"] != "" {
                return Err((INVALID, "a reply does not start a thread"));
            }
        }
        let comment = json!({
            "id": self.next_uuid(),
            "repository": repository,
            "revision": revision,
            "author_id": self.caller_id,
            "author_handle": self.handle_of(&self.caller_id),
            "body": comment_body,
            "file": file,
            "line": line,
            "side": side,
            "thread_root": root,
            "created_at": NOW,
        });
        self.revision_comments
            .entry((repository.to_string(), revision.to_string()))
            .or_default()
            .push(comment.clone());
        Ok((StatusCode::CREATED, Json(comment)).into_response())
    }
}

pub(super) fn routes() -> Router<FakeGateway> {
    Router::new()
        .route(
            "/review/repositories/{repository}/revisions/{revision}/comments/list",
            post(list),
        )
        .route(
            "/review/repositories/{repository}/revisions/{revision}/comments",
            post(comment),
        )
}

async fn list(
    Extract(fake): Extract<FakeGateway>,
    Path((repository, revision)): Path<(String, String)>,
    uri: Uri,
    head: Head,
    Json(body): Json<Value>,
) -> Response {
    if let Some(fault) = read_fault(&fake, &uri, &head, &body).await {
        return fault;
    }
    answer(
        fake.state
            .lock()
            .unwrap()
            .reviews
            .revision_comments(&repository, &revision, &body),
    )
}

async fn comment(
    Extract(fake): Extract<FakeGateway>,
    Path((repository, revision)): Path<(String, String)>,
    uri: Uri,
    head: Head,
    Json(body): Json<Value>,
) -> Response {
    if let Some(status) = record(&fake, uri.path().to_string(), &head, &body) {
        return status.into_response();
    }
    answer(
        fake.state
            .lock()
            .unwrap()
            .reviews
            .comment_revision(&repository, &revision, &body),
    )
}
