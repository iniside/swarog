//! The tracker ops (`api/tracker/api/src/{lib.rs,items.rs}` `tracker.User` and `tracker.Items`) on
//! [`Gateway`]'s call path: every op is `POST` and sent once, never retried. Read ops with a
//! `public*` variant switch on whether `bearer` is `Some` (signed-in) or `None` (`auth = "none"`,
//! the portal API key alone). Five CLI-only ops (`claim`, `renew`, `ready`, `syncDocument`, `recordStepEvent`) are omitted.

use serde::de::DeserializeOwned;
use serde_json::json;

use super::accounts::Route;
pub(crate) use super::tracker_roadmap_types::*;
pub(crate) use super::tracker_types::*;
use super::{encode_segment, Gateway, Method, OpError};

/// Every tracker op the portal calls, the roadmap ops (`tracker_roadmap.rs`) included; `tools/apikeysctl` reads this
/// table as text against the contract's bindings, so each entry stays one `Route { .. }` literal on its own line.
#[rustfmt::skip]
pub(crate) const ROUTES: &[Route] = &[
    Route { wire: "tracker.create", method: Method::Post, path: "/tracker/projects" },
    Route { wire: "tracker.delete", method: Method::Post, path: "/tracker/projects/{id}/delete" },
    Route { wire: "tracker.list", method: Method::Post, path: "/tracker/projects/list" },
    Route { wire: "tracker.get", method: Method::Post, path: "/tracker/projects/{id}/get" },
    Route { wire: "tracker.projectByRepository", method: Method::Post, path: "/tracker/projects/by-repository" },
    Route { wire: "tracker.publicProjects", method: Method::Post, path: "/tracker/public/projects/list" },
    Route { wire: "tracker.publicProject", method: Method::Post, path: "/tracker/public/projects/{id}/get" },
    Route { wire: "tracker.publicProjectByRepository", method: Method::Post, path: "/tracker/public/projects/by-repository" },
    Route { wire: "tracker.setVisibility", method: Method::Post, path: "/tracker/projects/{id}/visibility" },
    Route { wire: "tracker.setRepository", method: Method::Post, path: "/tracker/projects/{id}/repository" },
    Route { wire: "tracker.members", method: Method::Post, path: "/tracker/projects/{id}/members/list" },
    Route { wire: "tracker.addMember", method: Method::Post, path: "/tracker/projects/{id}/members" },
    Route { wire: "tracker.changeMember", method: Method::Post, path: "/tracker/projects/{id}/members/change" },
    Route { wire: "tracker.removeMember", method: Method::Post, path: "/tracker/projects/{id}/members/remove" },
    Route { wire: "tracker.areas", method: Method::Post, path: "/tracker/projects/{id}/areas/list" },
    Route { wire: "tracker.publicAreas", method: Method::Post, path: "/tracker/public/projects/{id}/areas/list" },
    Route { wire: "tracker.addArea", method: Method::Post, path: "/tracker/projects/{id}/areas" },
    Route { wire: "tracker.renameArea", method: Method::Post, path: "/tracker/projects/{id}/areas/rename" },
    Route { wire: "tracker.archiveArea", method: Method::Post, path: "/tracker/projects/{id}/areas/archive" },
    Route { wire: "tracker.setAreaPaths", method: Method::Post, path: "/tracker/projects/{id}/areas/paths" },
    Route { wire: "tracker.setScopeMode", method: Method::Post, path: "/tracker/projects/{id}/scope/mode" },
    Route { wire: "tracker.stepScope", method: Method::Post, path: "/tracker/projects/{id}/scope" },
    Route { wire: "tracker.vocabulary", method: Method::Post, path: "/tracker/vocabulary" },
    Route { wire: "tracker.publicVocabulary", method: Method::Post, path: "/tracker/public/vocabulary" },
    Route { wire: "tracker.createItem", method: Method::Post, path: "/tracker/projects/{id}/items" },
    Route { wire: "tracker.getItem", method: Method::Post, path: "/tracker/items/{key}/get" },
    Route { wire: "tracker.publicItem", method: Method::Post, path: "/tracker/public/items/{key}/get" },
    Route { wire: "tracker.itemHistory", method: Method::Post, path: "/tracker/items/{key}/history" },
    Route { wire: "tracker.publicItemHistory", method: Method::Post, path: "/tracker/public/items/{key}/history" },
    Route { wire: "tracker.stepEvents", method: Method::Post, path: "/tracker/items/{key}/step-events/list" },
    Route { wire: "tracker.itemComments", method: Method::Post, path: "/tracker/items/{key}/comments/list" },
    Route { wire: "tracker.publicItemComments", method: Method::Post, path: "/tracker/public/items/{key}/comments/list" },
    Route { wire: "tracker.itemLinks", method: Method::Post, path: "/tracker/items/{key}/links/list" },
    Route { wire: "tracker.publicItemLinks", method: Method::Post, path: "/tracker/public/items/{key}/links/list" },
    Route { wire: "tracker.itemsLinkedTo", method: Method::Post, path: "/tracker/projects/{id}/items/linked" },
    Route { wire: "tracker.publicItemsLinkedTo", method: Method::Post, path: "/tracker/public/projects/{id}/items/linked" },
    Route { wire: "tracker.listItems", method: Method::Post, path: "/tracker/projects/{id}/items/list" },
    Route { wire: "tracker.publicItems", method: Method::Post, path: "/tracker/public/projects/{id}/items/list" },
    Route { wire: "tracker.comment", method: Method::Post, path: "/tracker/items/{key}/comment" },
    Route { wire: "tracker.recordDecision", method: Method::Post, path: "/tracker/items/{key}/decision" },
    Route { wire: "tracker.documentDecision", method: Method::Post, path: "/tracker/projects/{id}/documents/decision" },
    Route { wire: "tracker.setDocumentStatus", method: Method::Post, path: "/tracker/projects/{id}/documents/status" },
    Route { wire: "tracker.editPlan", method: Method::Post, path: "/tracker/projects/{id}/documents/plan-edit" },
    Route { wire: "tracker.decisions", method: Method::Post, path: "/tracker/projects/{id}/decisions" },
    Route { wire: "tracker.publicDecisions", method: Method::Post, path: "/tracker/public/projects/{id}/decisions" },
    Route { wire: "tracker.link", method: Method::Post, path: "/tracker/items/{key}/link" },
    Route { wire: "tracker.unlink", method: Method::Post, path: "/tracker/items/{key}/unlink" },
    Route { wire: "tracker.setFields", method: Method::Post, path: "/tracker/items/{key}/fields" },
    Route { wire: "tracker.setState", method: Method::Post, path: "/tracker/items/{key}/state" },
    Route { wire: "tracker.unclaim", method: Method::Post, path: "/tracker/items/{key}/unclaim" },
    Route { wire: "tracker.myClaims", method: Method::Post, path: "/tracker/my-claims" },
    Route { wire: "tracker.commits", method: Method::Post, path: "/tracker/commits" },
    Route { wire: "tracker.publicCommits", method: Method::Post, path: "/tracker/public/commits" },
    Route { wire: "tracker.getDocument", method: Method::Post, path: "/tracker/projects/{id}/documents/get" },
    Route { wire: "tracker.publicDocument", method: Method::Post, path: "/tracker/public/projects/{id}/documents/get" },
    Route { wire: "tracker.listDocuments", method: Method::Post, path: "/tracker/projects/{id}/documents/list" },
    Route { wire: "tracker.publicDocuments", method: Method::Post, path: "/tracker/public/projects/{id}/documents/list" },
    Route { wire: "tracker.documentRevisions", method: Method::Post, path: "/tracker/projects/{id}/documents/revisions" },
    Route { wire: "tracker.publicDocumentRevisions", method: Method::Post, path: "/tracker/public/projects/{id}/documents/revisions" },
    Route { wire: "tracker.listMilestones", method: Method::Post, path: "/tracker/projects/{id}/milestones/list" },
    Route { wire: "tracker.publicMilestones", method: Method::Post, path: "/tracker/public/projects/{id}/milestones/list" },
    Route { wire: "tracker.getMilestone", method: Method::Post, path: "/tracker/projects/{id}/milestones/get" },
    Route { wire: "tracker.publicMilestone", method: Method::Post, path: "/tracker/public/projects/{id}/milestones/get" },
    Route { wire: "tracker.createMilestone", method: Method::Post, path: "/tracker/projects/{id}/milestones" },
    Route { wire: "tracker.editMilestone", method: Method::Post, path: "/tracker/projects/{id}/milestones/edit" },
    Route { wire: "tracker.setMilestoneState", method: Method::Post, path: "/tracker/projects/{id}/milestones/state" },
    Route { wire: "tracker.deleteMilestone", method: Method::Post, path: "/tracker/projects/{id}/milestones/delete" },
    Route { wire: "tracker.setItemMilestone", method: Method::Post, path: "/tracker/items/{key}/milestone" },
    Route { wire: "tracker.duplicatePairs", method: Method::Post, path: "/tracker/projects/{id}/duplicates/list" },
    Route { wire: "tracker.resolvePair", method: Method::Post, path: "/tracker/projects/{id}/duplicates/resolve" },
    Route { wire: "tracker.mergeItems", method: Method::Post, path: "/tracker/items/{key}/merge" },
    Route { wire: "tracker.listRoadmaps", method: Method::Post, path: "/tracker/projects/{id}/roadmaps/list" },
    Route { wire: "tracker.publicRoadmaps", method: Method::Post, path: "/tracker/public/projects/{id}/roadmaps/list" },
    Route { wire: "tracker.getRoadmap", method: Method::Post, path: "/tracker/projects/{id}/roadmaps/get" },
    Route { wire: "tracker.publicRoadmap", method: Method::Post, path: "/tracker/public/projects/{id}/roadmaps/get" },
    Route { wire: "tracker.createRoadmap", method: Method::Post, path: "/tracker/projects/{id}/roadmaps" },
    Route { wire: "tracker.editRoadmap", method: Method::Post, path: "/tracker/projects/{id}/roadmaps/edit" },
    Route { wire: "tracker.setRoadmapState", method: Method::Post, path: "/tracker/projects/{id}/roadmaps/state" },
    Route { wire: "tracker.deleteRoadmap", method: Method::Post, path: "/tracker/projects/{id}/roadmaps/delete" },
    Route { wire: "tracker.listViews", method: Method::Post, path: "/tracker/projects/{id}/views/list" },
    Route { wire: "tracker.publicViews", method: Method::Post, path: "/tracker/public/projects/{id}/views/list" },
    Route { wire: "tracker.createView", method: Method::Post, path: "/tracker/projects/{id}/views" },
    Route { wire: "tracker.editView", method: Method::Post, path: "/tracker/projects/{id}/views/edit" },
    Route { wire: "tracker.deleteView", method: Method::Post, path: "/tracker/projects/{id}/views/delete" },
    Route { wire: "tracker.shareView", method: Method::Post, path: "/tracker/projects/{id}/views/share" },
];

fn route(wire: &str) -> &'static Route {
    ROUTES
        .iter()
        .find(|r| r.wire == wire)
        .unwrap_or_else(|| panic!("portal: no route for {wire}"))
}

fn path_for(wire: &str, placeholder: &str, value: &str) -> Result<(Method, String), OpError> {
    let r = route(wire);
    let seg = encode_segment(value)?;
    Ok((r.method, r.path.trim_start_matches('/').replacen(placeholder, &seg, 1)))
}

/// The tracker ops; `bearer` is `Some` for a signed-in user and `None` for anonymous public reads.
pub(crate) struct Tracker<'a> {
    gateway: &'a Gateway,
    bearer: Option<&'a str>,
}

impl Gateway {
    /// The tracker ops as the signed-in user (`Some(bearer)`) or anonymously (`None`, `auth = "none"` reads).
    pub(crate) fn tracker<'a>(&'a self, bearer: Option<&'a str>) -> Tracker<'a> {
        Tracker { gateway: self, bearer }
    }
}

impl Tracker<'_> {
    fn require_bearer(&self) -> Result<&str, OpError> {
        self.bearer.ok_or(OpError::Unauthorized)
    }

    async fn call_user<T: DeserializeOwned>(&self, wire: &str, body: &serde_json::Value) -> Result<T, OpError> {
        let bearer = self.require_bearer()?;
        let r = route(wire);
        self.gateway
            .fetch(r.method, r.path.trim_start_matches('/'), Some(bearer), Some(body))
            .await
    }

    async fn call_user_at<T: DeserializeOwned>(
        &self,
        wire: &str,
        placeholder: &str,
        arg: &str,
        body: &serde_json::Value,
    ) -> Result<T, OpError> {
        let bearer = self.require_bearer()?;
        let (method, path) = path_for(wire, placeholder, arg)?;
        self.gateway.fetch(method, &path, Some(bearer), Some(body)).await
    }

    async fn send_user_at(
        &self,
        wire: &str,
        placeholder: &str,
        arg: &str,
        body: &serde_json::Value,
    ) -> Result<(), OpError> {
        let bearer = self.require_bearer()?;
        let (method, path) = path_for(wire, placeholder, arg)?;
        self.gateway
            .request(method, &path, Some(bearer), Some(body))
            .await
            .map(drop)
    }

    async fn call_dual<T: DeserializeOwned>(
        &self,
        user_wire: &str,
        public_wire: &str,
        body: &serde_json::Value,
    ) -> Result<T, OpError> {
        let r = route(if self.bearer.is_some() { user_wire } else { public_wire });
        self.gateway
            .fetch(r.method, r.path.trim_start_matches('/'), self.bearer, Some(body))
            .await
    }

    async fn call_dual_at<T: DeserializeOwned>(
        &self,
        user_wire: &str,
        public_wire: &str,
        placeholder: &str,
        arg: &str,
        body: &serde_json::Value,
    ) -> Result<T, OpError> {
        let wire = if self.bearer.is_some() { user_wire } else { public_wire };
        let (method, path) = path_for(wire, placeholder, arg)?;
        self.gateway.fetch(method, &path, self.bearer, Some(body)).await
    }

    pub(crate) async fn create_project(
        &self,
        key: &str,
        name: &str,
        description: &str,
        public: bool,
        repository: &str,
    ) -> Result<Project, OpError> {
        let body =
            json!({ "key": key, "name": name, "description": description, "public": public, "repository": repository });
        self.call_user("tracker.create", &body).await
    }

    pub(crate) async fn delete_project(&self, project: &str, confirm_key: &str) -> Result<(), OpError> {
        self.send_user_at(
            "tracker.delete",
            "{id}",
            project,
            &json!({ "confirm_key": confirm_key }),
        )
        .await
    }

    pub(crate) async fn list_projects(&self, cursor: &str, limit: i64) -> Result<ProjectPage, OpError> {
        let body = json!({ "cursor": cursor, "limit": limit });
        self.call_dual("tracker.list", "tracker.publicProjects", &body).await
    }

    pub(crate) async fn get_project(&self, project: &str) -> Result<Project, OpError> {
        self.call_dual_at("tracker.get", "tracker.publicProject", "{id}", project, &json!({}))
            .await
    }

    pub(crate) async fn project_by_repository(&self, repository: &str) -> Result<Project, OpError> {
        let body = json!({ "repository": repository });
        self.call_dual(
            "tracker.projectByRepository",
            "tracker.publicProjectByRepository",
            &body,
        )
        .await
    }

    pub(crate) async fn set_visibility(&self, project: &str, public: bool, shown_public: bool) -> Result<(), OpError> {
        let body = json!({ "public": public, "shown_public": shown_public });
        self.send_user_at("tracker.setVisibility", "{id}", project, &body).await
    }

    pub(crate) async fn set_repository(
        &self,
        project: &str,
        repository: &str,
        shown_repository: &str,
    ) -> Result<(), OpError> {
        let body = json!({ "repository": repository, "shown_repository": shown_repository });
        self.send_user_at("tracker.setRepository", "{id}", project, &body).await
    }

    pub(crate) async fn members(&self, project: &str) -> Result<Members, OpError> {
        self.call_user_at("tracker.members", "{id}", project, &json!({})).await
    }

    pub(crate) async fn add_member(&self, project: &str, handle: &str, role: &str) -> Result<Member, OpError> {
        let body = json!({ "handle": handle, "role": role });
        self.call_user_at("tracker.addMember", "{id}", project, &body).await
    }

    pub(crate) async fn change_member(
        &self,
        project: &str,
        user: &str,
        role: &str,
        shown_role: &str,
    ) -> Result<Member, OpError> {
        let body = json!({ "user": user, "role": role, "shown_role": shown_role });
        self.call_user_at("tracker.changeMember", "{id}", project, &body).await
    }

    pub(crate) async fn remove_member(&self, project: &str, user: &str, shown_role: &str) -> Result<(), OpError> {
        let body = json!({ "user": user, "shown_role": shown_role });
        self.send_user_at("tracker.removeMember", "{id}", project, &body).await
    }

    pub(crate) async fn areas(&self, project: &str) -> Result<Areas, OpError> {
        self.call_dual_at("tracker.areas", "tracker.publicAreas", "{id}", project, &json!({}))
            .await
    }

    pub(crate) async fn add_area(&self, project: &str, name: &str) -> Result<Area, OpError> {
        self.call_user_at("tracker.addArea", "{id}", project, &json!({ "name": name }))
            .await
    }

    pub(crate) async fn rename_area(&self, project: &str, area: &str, name: &str) -> Result<Area, OpError> {
        let body = json!({ "area": area, "name": name });
        self.call_user_at("tracker.renameArea", "{id}", project, &body).await
    }

    pub(crate) async fn archive_area(&self, project: &str, area: &str) -> Result<(), OpError> {
        self.send_user_at("tracker.archiveArea", "{id}", project, &json!({ "area": area }))
            .await
    }

    /// Replaces the path patterns of `area` of `project` with `patterns`, in order; an empty list clears them.
    pub(crate) async fn set_area_paths(
        &self,
        project: &str,
        area: &str,
        patterns: &[String],
    ) -> Result<AreaPaths, OpError> {
        let body = json!({ "area": area, "patterns": patterns });
        self.call_user_at("tracker.setAreaPaths", "{id}", project, &body).await
    }

    /// Sets the scope mode of `project` to `mode` while it is `from_mode`; a stale `from_mode` is a Conflict naming
    /// the current mode.
    pub(crate) async fn set_scope_mode(
        &self,
        project: &str,
        mode: &str,
        from_mode: &str,
    ) -> Result<ScopeMode, OpError> {
        let body = json!({ "mode": mode, "from_mode": from_mode });
        self.call_user_at("tracker.setScopeMode", "{id}", project, &body).await
    }

    /// The scope mode of `project` and each live area with its path patterns.
    pub(crate) async fn step_scope(&self, project: &str) -> Result<StepScope, OpError> {
        self.call_user_at("tracker.stepScope", "{id}", project, &json!({}))
            .await
    }

    pub(crate) async fn vocabulary(&self) -> Result<Vocabulary, OpError> {
        self.call_dual("tracker.vocabulary", "tracker.publicVocabulary", &json!({}))
            .await
    }

    pub(crate) async fn create_item(&self, project: &str, item: &NewItem<'_>) -> Result<CreateResult, OpError> {
        let body = json!({
            "title": item.title,
            "body": item.body,
            "item_type": item.item_type,
            "priority": item.priority,
            "flags": item.flags,
            "area": item.area,
            "owner": item.owner,
            "delegate": item.delegate,
            "on_behalf_of": item.on_behalf_of,
            "model": item.model,
            "distinct_because": item.distinct_because,
            "claim_token": item.claim_token,
        });
        self.call_user_at("tracker.createItem", "{id}", project, &body).await
    }

    pub(crate) async fn get_item(&self, key: &str) -> Result<ItemDetail, OpError> {
        self.call_dual_at("tracker.getItem", "tracker.publicItem", "{key}", key, &json!({}))
            .await
    }

    pub(crate) async fn item_history(&self, key: &str, cursor: &str, limit: i64) -> Result<ItemHistoryPage, OpError> {
        let body = json!({ "cursor": cursor, "limit": limit });
        self.call_dual_at("tracker.itemHistory", "tracker.publicItemHistory", "{key}", key, &body)
            .await
    }

    /// The step events logged on item `key`, newest first. The op is for signed-in callers only (no public
    /// variant): a call without a bearer is refused before any request.
    pub(crate) async fn step_events(&self, key: &str, cursor: &str, limit: i64) -> Result<StepEventPage, OpError> {
        let body = json!({ "cursor": cursor, "limit": limit });
        self.call_user_at("tracker.stepEvents", "{key}", key, &body).await
    }

    pub(crate) async fn item_comments(&self, key: &str, cursor: &str, limit: i64) -> Result<CommentPage, OpError> {
        let body = json!({ "cursor": cursor, "limit": limit });
        self.call_dual_at(
            "tracker.itemComments",
            "tracker.publicItemComments",
            "{key}",
            key,
            &body,
        )
        .await
    }

    pub(crate) async fn item_links(&self, key: &str, cursor: &str, limit: i64) -> Result<LinkPage, OpError> {
        let body = json!({ "cursor": cursor, "limit": limit });
        self.call_dual_at("tracker.itemLinks", "tracker.publicItemLinks", "{key}", key, &body)
            .await
    }

    /// The items of the projects the caller reads with an `implemented-by` link to `to` of kind `to_kind`; `project`
    /// gates the call (NotFound when the caller cannot read it).
    pub(crate) async fn items_linked_to(&self, project: &str, to_kind: &str, to: &str) -> Result<LinkedItems, OpError> {
        let body = json!({ "to_kind": to_kind, "to": to });
        self.call_dual_at(
            "tracker.itemsLinkedTo",
            "tracker.publicItemsLinkedTo",
            "{id}",
            project,
            &body,
        )
        .await
    }

    pub(crate) async fn list_items(
        &self,
        project: &str,
        query: &str,
        fields: &[String],
        cursor: &str,
        limit: i64,
    ) -> Result<ItemPage, OpError> {
        let body = json!({ "query": query, "fields": fields, "cursor": cursor, "limit": limit });
        self.call_dual_at("tracker.listItems", "tracker.publicItems", "{id}", project, &body)
            .await
    }

    pub(crate) async fn comment(
        &self,
        key: &str,
        body: &str,
        on_behalf_of: &str,
        model: &str,
    ) -> Result<Comment, OpError> {
        let payload = json!({ "body": body, "on_behalf_of": on_behalf_of, "model": model });
        self.call_user_at("tracker.comment", "{key}", key, &payload).await
    }

    pub(crate) async fn record_decision(&self, key: &str, decision: &RecordDecision<'_>) -> Result<Decision, OpError> {
        let body = json!({
            "decided_by": decision.decided_by,
            "what": decision.what,
            "quote": decision.quote,
            "on_behalf_of": decision.on_behalf_of,
            "model": decision.model,
        });
        self.call_user_at("tracker.recordDecision", "{key}", key, &body).await
    }

    pub(crate) async fn document_decision(
        &self,
        project: &str,
        slug: &str,
        decision: &RecordDecision<'_>,
    ) -> Result<Decision, OpError> {
        let body = json!({
            "slug": slug,
            "decided_by": decision.decided_by,
            "what": decision.what,
            "quote": decision.quote,
            "on_behalf_of": decision.on_behalf_of,
            "model": decision.model,
        });
        self.call_user_at("tracker.documentDecision", "{id}", project, &body)
            .await
    }

    /// Sets the status of document `slug` of `project` from `from_status` to `status`; a document no longer holding
    /// `from_status` is a Conflict naming its status.
    pub(crate) async fn set_document_status(
        &self,
        project: &str,
        slug: &str,
        from_status: &str,
        status: &str,
    ) -> Result<DocumentStatusChange, OpError> {
        let body = json!({
            "slug": slug,
            "from_status": from_status,
            "status": status,
            "on_behalf_of": "",
            "model": "",
        });
        self.call_user_at("tracker.setDocumentStatus", "{id}", project, &body)
            .await
    }

    /// Applies `edit` to the structured plan `slug` of `project` read at `expected_version`; a plan at another version, or
    /// one not stored with its structure, is a Conflict, a field the op does not read or lacks Invalid.
    pub(crate) async fn edit_plan(
        &self,
        project: &str,
        slug: &str,
        expected_version: i64,
        edit: &PlanEdit<'_>,
    ) -> Result<PlanEdited, OpError> {
        let mut wire_edit = json!({
            "title": edit.title,
            "body": edit.body,
            "id": edit.id,
            "tags": edit.tags,
            "after": edit.after,
        });
        // A missing op is left out, not sent as null: the module maps only a missing key to "op: the edit needs one".
        if let Some(op) = edit.op.wire() {
            wire_edit["op"] = json!(op);
        }
        let body = json!({
            "slug": slug,
            "expected_version": expected_version,
            "edit": wire_edit,
            "on_behalf_of": "",
            "model": "",
        });
        self.call_user_at("tracker.editPlan", "{id}", project, &body).await
    }

    pub(crate) async fn decisions(
        &self,
        project: &str,
        query: &str,
        cursor: &str,
        limit: i64,
    ) -> Result<DecisionPage, OpError> {
        let body = json!({ "query": query, "cursor": cursor, "limit": limit });
        self.call_dual_at("tracker.decisions", "tracker.publicDecisions", "{id}", project, &body)
            .await
    }

    pub(crate) async fn link(&self, key: &str, change: &LinkChange<'_>) -> Result<Link, OpError> {
        let body = json!({
            "kind": change.kind,
            "to_kind": change.to_kind,
            "to": change.to,
            "on_behalf_of": change.on_behalf_of,
            "model": change.model,
        });
        self.call_user_at("tracker.link", "{key}", key, &body).await
    }

    pub(crate) async fn unlink(&self, key: &str, change: &LinkChange<'_>) -> Result<(), OpError> {
        let body = json!({
            "kind": change.kind,
            "to_kind": change.to_kind,
            "to": change.to,
            "on_behalf_of": change.on_behalf_of,
            "model": change.model,
        });
        self.send_user_at("tracker.unlink", "{key}", key, &body).await
    }

    pub(crate) async fn set_fields(&self, key: &str, fields: &SetFields<'_>) -> Result<Item, OpError> {
        let body = json!({
            "expected_version": fields.expected_version,
            "title": fields.title,
            "body": fields.body,
            "item_type": fields.item_type,
            "priority": fields.priority,
            "flags": fields.flags,
            "area": fields.area,
            "owner": fields.owner,
            "delegate": fields.delegate,
            "clear": fields.clear,
            "on_behalf_of": fields.on_behalf_of,
            "model": fields.model,
        });
        self.call_user_at("tracker.setFields", "{key}", key, &body).await
    }

    pub(crate) async fn set_state(&self, key: &str, state: &SetState<'_>) -> Result<Item, OpError> {
        let body = json!({
            "expected_version": state.expected_version,
            "state": state.state,
            "subject": state.subject,
            "decided_by": state.decided_by,
            "what": state.what,
            "quote": state.quote,
            "on_behalf_of": state.on_behalf_of,
            "model": state.model,
        });
        self.call_user_at("tracker.setState", "{key}", key, &body).await
    }

    pub(crate) async fn unclaim(&self, key: &str, token: &str) -> Result<Item, OpError> {
        self.call_user_at("tracker.unclaim", "{key}", key, &json!({ "token": token }))
            .await
    }

    pub(crate) async fn my_claims(&self, cursor: &str, limit: i64) -> Result<ItemPage, OpError> {
        self.call_user("tracker.myClaims", &json!({ "cursor": cursor, "limit": limit }))
            .await
    }

    pub(crate) async fn commits(
        &self,
        filter: &CommitFilter<'_>,
        cursor: &str,
        limit: i64,
    ) -> Result<CommitPage, OpError> {
        let body = json!({
            "project": filter.project,
            "pushed_by": filter.pushed_by,
            "model": filter.model,
            "agent_type": filter.agent_type,
            "kind": filter.kind,
            "task": filter.task,
            "item": filter.item,
            "repository": filter.repository,
            "plan": filter.plan,
            "cursor": cursor,
            "limit": limit,
        });
        self.call_dual("tracker.commits", "tracker.publicCommits", &body).await
    }

    pub(crate) async fn get_document(&self, project: &str, slug: &str) -> Result<DocumentDetail, OpError> {
        self.call_dual_at(
            "tracker.getDocument",
            "tracker.publicDocument",
            "{id}",
            project,
            &json!({ "slug": slug }),
        )
        .await
    }

    pub(crate) async fn list_documents(
        &self,
        project: &str,
        doc_type: &str,
        query: &str,
        cursor: &str,
        limit: i64,
    ) -> Result<DocumentPage, OpError> {
        let body = json!({ "doc_type": doc_type, "query": query, "cursor": cursor, "limit": limit });
        self.call_dual_at(
            "tracker.listDocuments",
            "tracker.publicDocuments",
            "{id}",
            project,
            &body,
        )
        .await
    }

    pub(crate) async fn document_revisions(
        &self,
        project: &str,
        slug: &str,
        cursor: &str,
        limit: i64,
    ) -> Result<RevisionPage, OpError> {
        let body = json!({ "slug": slug, "cursor": cursor, "limit": limit });
        self.call_dual_at(
            "tracker.documentRevisions",
            "tracker.publicDocumentRevisions",
            "{id}",
            project,
            &body,
        )
        .await
    }

    /// The saved views of `project` the caller sees: shared ones, then the caller's own; anonymous reads the shared ones
    /// of a public project.
    #[cfg_attr(not(test), expect(dead_code))]
    pub(crate) async fn list_views(&self, project: &str) -> Result<SavedViews, OpError> {
        self.call_dual_at("tracker.listViews", "tracker.publicViews", "{id}", project, &json!({}))
            .await
    }

    #[cfg_attr(not(test), expect(dead_code))]
    pub(crate) async fn create_view(
        &self,
        project: &str,
        fields: &ViewFields<'_>,
        shared: bool,
    ) -> Result<SavedView, OpError> {
        let body = json!({
            "name": fields.name,
            "query": fields.query,
            "columns": fields.columns,
            "shared": shared,
        });
        self.call_user_at("tracker.createView", "{id}", project, &body).await
    }

    /// Replaces the name, query and columns of `view` read at `expected_version`.
    #[cfg_attr(not(test), expect(dead_code))]
    pub(crate) async fn edit_view(
        &self,
        project: &str,
        view: &str,
        expected_version: i64,
        fields: &ViewFields<'_>,
    ) -> Result<SavedView, OpError> {
        let body = json!({
            "view": view,
            "expected_version": expected_version,
            "name": fields.name,
            "query": fields.query,
            "columns": fields.columns,
        });
        self.call_user_at("tracker.editView", "{id}", project, &body).await
    }

    #[cfg_attr(not(test), expect(dead_code))]
    pub(crate) async fn delete_view(&self, project: &str, view: &str, expected_version: i64) -> Result<(), OpError> {
        let body = json!({ "view": view, "expected_version": expected_version });
        self.send_user_at("tracker.deleteView", "{id}", project, &body).await
    }

    /// Turns the caller's private `view` into a shared one.
    #[cfg_attr(not(test), expect(dead_code))]
    pub(crate) async fn share_view(
        &self,
        project: &str,
        view: &str,
        expected_version: i64,
    ) -> Result<SavedView, OpError> {
        let body = json!({ "view": view, "expected_version": expected_version });
        self.call_user_at("tracker.shareView", "{id}", project, &body).await
    }

    /// The milestones of `project` with their counts over the items the caller reads.
    pub(crate) async fn list_milestones(&self, project: &str) -> Result<Milestones, OpError> {
        self.call_dual_at(
            "tracker.listMilestones",
            "tracker.publicMilestones",
            "{id}",
            project,
            &json!({}),
        )
        .await
    }

    /// The milestone `milestone` (an id) of `project` with its plans and recent activity.
    pub(crate) async fn get_milestone(&self, project: &str, milestone: &str) -> Result<MilestoneDetail, OpError> {
        self.call_dual_at(
            "tracker.getMilestone",
            "tracker.publicMilestone",
            "{id}",
            project,
            &json!({ "milestone": milestone }),
        )
        .await
    }

    pub(crate) async fn create_milestone(&self, project: &str, new: &NewMilestone<'_>) -> Result<Milestone, OpError> {
        let body = json!({
            "title": new.title,
            "description": new.description,
            "due_date": new.due_date,
            "roadmap": new.roadmap,
            "on_behalf_of": new.on_behalf_of,
            "model": new.model,
        });
        self.call_user_at("tracker.createMilestone", "{id}", project, &body)
            .await
    }

    /// Changes `milestone` read at `edit.expected_version`; a milestone at another version is a Conflict.
    pub(crate) async fn edit_milestone(
        &self,
        project: &str,
        milestone: &str,
        edit: &MilestoneEdit<'_>,
    ) -> Result<Milestone, OpError> {
        let body = json!({
            "milestone": milestone,
            "expected_version": edit.expected_version,
            "title": edit.title,
            "description": edit.description,
            "due_date": edit.due_date,
            "roadmap": edit.roadmap,
            "clear": edit.clear,
            "on_behalf_of": edit.on_behalf_of,
            "model": edit.model,
        });
        self.call_user_at("tracker.editMilestone", "{id}", project, &body).await
    }

    /// Closes or reopens `milestone` (`state` is `open` or `closed`) read at `expected_version`.
    pub(crate) async fn set_milestone_state(
        &self,
        project: &str,
        milestone: &str,
        expected_version: i64,
        state: &str,
    ) -> Result<Milestone, OpError> {
        let body = json!({
            "milestone": milestone,
            "expected_version": expected_version,
            "state": state,
            "on_behalf_of": "",
            "model": "",
        });
        self.call_user_at("tracker.setMilestoneState", "{id}", project, &body)
            .await
    }

    /// Deletes `milestone` read at `expected_version`; its items stay, on no milestone.
    pub(crate) async fn delete_milestone(
        &self,
        project: &str,
        milestone: &str,
        expected_version: i64,
    ) -> Result<(), OpError> {
        let body = json!({
            "milestone": milestone,
            "expected_version": expected_version,
            "on_behalf_of": "",
            "model": "",
        });
        self.send_user_at("tracker.deleteMilestone", "{id}", project, &body)
            .await
    }

    /// Puts item `key` read at `expected_version` on `milestone` (an id), or on none when it is empty.
    pub(crate) async fn set_item_milestone(
        &self,
        key: &str,
        expected_version: i64,
        milestone: &str,
    ) -> Result<Item, OpError> {
        let body = json!({
            "expected_version": expected_version,
            "milestone": milestone,
            "on_behalf_of": "",
            "model": "",
        });
        self.call_user_at("tracker.setItemMilestone", "{key}", key, &body).await
    }

    /// The pending duplicate pairs of `project`, most alike first.
    pub(crate) async fn duplicate_pairs(
        &self,
        project: &str,
        cursor: &str,
        limit: i64,
    ) -> Result<DuplicatePairs, OpError> {
        let body = json!({ "cursor": cursor, "limit": limit });
        self.call_user_at("tracker.duplicatePairs", "{id}", project, &body)
            .await
    }

    /// Resolves the pending pair `pair` of `project` by `action` (`dismiss` or `later`).
    pub(crate) async fn resolve_pair(&self, project: &str, pair: &str, action: &str) -> Result<DuplicatePair, OpError> {
        let body = json!({ "pair": pair, "action": action, "on_behalf_of": "", "model": "" });
        self.call_user_at("tracker.resolvePair", "{id}", project, &body).await
    }

    /// Merges item `from` into item `into`, each read at its expected version.
    pub(crate) async fn merge_items(
        &self,
        from: &str,
        into: &str,
        expected_from_version: i64,
        expected_into_version: i64,
    ) -> Result<Merged, OpError> {
        let body = json!({
            "into": into,
            "expected_from_version": expected_from_version,
            "expected_into_version": expected_into_version,
            "on_behalf_of": "",
            "model": "",
        });
        self.call_user_at("tracker.mergeItems", "{key}", from, &body).await
    }
}

#[cfg(test)]
#[path = "tracker_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "tracker_milestone_tests.rs"]
mod milestone_tests;

#[path = "tracker_roadmap.rs"]
mod roadmap;
