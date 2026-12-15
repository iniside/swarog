//! `tracker.itemsLinkedTo` and `tracker.publicItemsLinkedTo` on the fake tracker.

use axum::response::IntoResponse;
use axum::Json;
use serde_json::{json, Value};

use super::{Tracker, INVALID};
use crate::fake_gateway::review::{text, Answer};

impl Tracker {
    /// The items readable to the caller with an `implemented-by` link to (`to_kind`, `to`), once `project` reads. An
    /// item's `plan` and `step` fields, when a test sets them, are answered as its document and step id.
    pub(super) fn items_linked_to(&self, project: &str, body: &Value, public: bool) -> Answer {
        self.readable_project(project, public)?;
        let (to_kind, to) = (text(body, "to_kind"), text(body, "to"));
        if to_kind.is_empty() || to.is_empty() {
            return Err((INVALID, "to_kind and to are required"));
        }
        let items: Vec<Value> = self
            .links
            .iter()
            .filter(|l| l["kind"] == "implemented-by" && l["to_kind"] == to_kind.as_str() && l["to"] == to.as_str())
            .filter_map(|l| self.readable_item(&text(l, "from"), public).ok())
            .map(|i| json!({ "key": i["key"], "title": i["title"], "state": i["state"], "plan": text(&i, "plan"), "step": text(&i, "step") }))
            .collect();
        Ok(Json(json!({ "items": items, "more": false })).into_response())
    }
}
