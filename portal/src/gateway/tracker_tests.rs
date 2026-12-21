use std::time::Duration;

use axum::http::StatusCode;
use serde_json::json;

use super::{
    CommitFilter, LinkChange, MilestoneEdit, NewItem, NewMilestone, NewRoadmap, PlanEdit, PlanEditOp, RecordDecision,
    RoadmapEdit, SetFields, SetState, ViewFields, ROUTES,
};
use crate::gateway::tests::{client, Case, API_KEY, BEARER};
use crate::gateway::OpError;

const REPO: &str = "00112233445566778899aabbccddeeff";

fn seed_public_and_private(fake: &crate::fake_gateway::FakeGateway) {
    let mut state = fake.state.lock().unwrap();
    let t = &mut state.tracker;
    let pub_proj = t.add_project("PUB", "Public", true);
    let priv_proj = t.add_project("PRIV", "Private", false);
    let pub_id = pub_proj["id"].as_str().unwrap().to_string();
    let priv_id = priv_proj["id"].as_str().unwrap().to_string();
    t.projects.iter_mut().find(|p| p["id"] == pub_id).unwrap()["repository"] = json!(REPO);
    t.add_area(&pub_id, "gameplay");
    t.add_item(&pub_id, "Public bug", "bug", "open");
    t.add_item(&priv_id, "Secret bug", "bug", "open");
    t.add_comment("PUB-1", "first comment");
    t.add_comment("PUB-1", "second comment");
    t.history.insert(
        "PUB-1".to_string(),
        vec![json!({
            "version": 1, "actor": "Ann#1234", "on_behalf_of": "", "model": "",
            "at": "2026-12-10T12:00:00Z", "reason": "create",
            "changes": {
                "links": [
                    null,
                    [
                        { "kind": "mentions", "to_kind": "item", "to": "PRIV-1" },
                        { "kind": "mentions", "to_kind": "item", "to": "PUB-1" }
                    ]
                ]
            },
        })],
    );
    t.links.push(json!({
        "from": "PUB-1", "kind": "mentions", "to_kind": "item", "to": "PRIV-1",
        "source": "manual", "source_ref": "", "created_by": "Ann#1234",
        "on_behalf_of": "", "model": "", "created_at": "2026-12-10T12:00:00Z",
    }));
    t.add_decision(
        &pub_id,
        json!({ "item": "PUB-1", "document": "", "recorded_by": "Ann#1234", "on_behalf_of": "", "model": "", "decided_by": "Ann#1234", "what": "use pub", "quote": "" }),
    );
    t.add_document(&pub_id, "plan-one", "plan", "in progress", "Plan One", "Body text");
    t.add_doc_step(
        &pub_id,
        "plan-one",
        json!({ "id": "1", "key": "PUB-1", "title": "1: Step", "state": "done", "claimed_for": null }),
    );
    t.add_doc_revision(
        &pub_id,
        "plan-one",
        json!({ "version": 1, "title": "Plan One", "body": "Body text", "author": "Ann#1234", "on_behalf_of": "", "model": "", "at": "2026-12-10T12:00:00Z" }),
    );
    t.add_commit(
        &pub_id,
        json!({
            "repository": REPO, "signature": "a".repeat(64), "branch": "main",
            "pushed_by": "user-ann", "committed_by": "Ann", "created_by": "Ann",
            "committed_at": "2026-12-10T12:00:00Z", "subject": "Fix (plan-one step 1)",
            "model": null, "agent_type": null, "session": null, "kind": null,
            "task_key": "PUB-1", "task_item": null, "plan": "plan-one", "step": "1",
            "trailers": [], "metadata_read": true, "seen_at": "2026-12-10T12:00:00Z",
            "pushed_by_handle": "Ann#1234",
        }),
    );
}

#[tokio::test]
async fn every_route_in_table_is_called_with_expected_auth_and_headers() {
    let (gateway, fake) = client(Vec::new()).await;
    seed_public_and_private(&fake);
    {
        let mut s = fake.state.lock().unwrap();
        let item = s.tracker.items.iter_mut().find(|i| i["key"] == "PUB-1").unwrap();
        item["claimed_by"] = json!("Ann#1234");
        item["claimed_for"] = json!("Ann#1234");
    }

    let user = gateway.tracker(Some(BEARER));
    let anon = gateway.tracker(None);

    let created = user.create_project("NEW", "New Proj", "desc", false, "").await.unwrap();
    assert_eq!(created.key, "NEW");
    assert_eq!(user.list_projects("", 10).await.unwrap().projects.len(), 3);
    assert_eq!(user.get_project("NEW").await.unwrap().name, "New Proj");
    assert_eq!(user.project_by_repository(REPO).await.unwrap().key, "PUB");
    user.set_visibility("NEW", true, false).await.unwrap();
    user.set_repository("NEW", &"1".repeat(32), "").await.unwrap();
    let bob = user.add_member("NEW", "Bob#5678", "contributor").await.unwrap();
    assert_eq!(user.members("NEW").await.unwrap().members.len(), 2);
    user.change_member("NEW", &bob.user, "maintainer", "contributor")
        .await
        .unwrap();
    user.remove_member("NEW", &bob.user, "maintainer").await.unwrap();
    let area = user.add_area("NEW", "ui").await.unwrap();
    assert_eq!(user.areas("NEW").await.unwrap().areas.len(), 1);
    user.rename_area("NEW", &area.id, "hud").await.unwrap();
    let paths = ["hud/".to_string(), "**/*.glsl".to_string()];
    assert_eq!(
        user.set_area_paths("NEW", &area.id, &paths).await.unwrap().patterns,
        paths
    );
    assert_eq!(
        user.set_scope_mode("NEW", "enforce", "warn").await.unwrap().mode,
        "enforce"
    );
    let scope = user.step_scope("NEW").await.unwrap();
    assert_eq!(scope.mode.mode, "enforce");
    assert_eq!(
        (scope.areas[0].name.as_str(), scope.areas[0].patterns.clone()),
        ("hud", paths.to_vec())
    );
    assert!(matches!(
        user.set_scope_mode("NEW", "off", "warn").await,
        Err(OpError::Conflict(_))
    ));
    user.archive_area("NEW", &area.id).await.unwrap();
    assert!(!user.vocabulary().await.unwrap().doc_types.is_empty());

    let new_item = NewItem {
        title: "Fresh",
        item_type: "task",
        ..Default::default()
    };
    let res = user.create_item("NEW", &new_item).await.unwrap();
    let item = res.created.unwrap();
    assert_eq!(item.key, "NEW-1");
    assert_eq!(user.get_item("PUB-1").await.unwrap().item.key, "PUB-1");
    assert_eq!(user.item_history("PUB-1", "", 10).await.unwrap().entries.len(), 1);
    assert_eq!(user.item_comments("PUB-1", "", 10).await.unwrap().comments.len(), 2);
    fake.state.lock().unwrap().tracker.step_events.insert(
        "PUB-1".to_string(),
        vec![
            json!({ "id": 1, "command": "start", "exit_code": 0, "state": "in-progress", "detail": {}, "extensions": [],
                    "recorded_by": "Ann#1234", "on_behalf_of": "", "model": "", "at": "2026-12-15T10:00:00Z" }),
            json!({ "id": 2, "command": "submit", "exit_code": 0, "state": "waiting-for-review", "detail": { "a": 1 },
                    "extensions": [{ "kind": "path", "value": "a/b", "why": "w" }],
                    "recorded_by": "Ann#1234", "on_behalf_of": "", "model": "sonnet", "at": "2026-12-15T11:00:00Z" }),
        ],
    );
    let steps = user.step_events("PUB-1", "", 1).await.unwrap();
    assert_eq!(
        (
            steps.events.len(),
            steps.events[0].command.as_str(),
            steps.events[0].extensions.len()
        ),
        (1, "submit", 1)
    );
    assert!(!steps.next.is_empty());
    let older = user.step_events("PUB-1", &steps.next, 1).await.unwrap();
    assert_eq!((older.events[0].command.as_str(), older.next.as_str()), ("start", ""));
    assert!(matches!(
        user.step_events("NOPE-1", "", 10).await,
        Err(OpError::NotFound)
    ));
    assert!(
        anon.step_events("PUB-1", "", 10).await.is_err(),
        "the op has no public twin: no bearer, no call"
    );
    assert_eq!(user.item_links("PUB-1", "", 10).await.unwrap().links.len(), 1);
    assert_eq!(user.list_items("PUB", "", &[], "", 10).await.unwrap().items.len(), 1);
    assert_eq!(user.comment("NEW-1", "hi", "", "").await.unwrap().body, "hi");
    let dec = RecordDecision {
        what: "ship it",
        ..Default::default()
    };
    assert_eq!(user.record_decision("NEW-1", &dec).await.unwrap().what, "ship it");
    assert_eq!(
        user.document_decision("PUB", "plan-one", &dec).await.unwrap().document,
        "plan-one"
    );
    let stored = user.get_document("PUB", "plan-one").await.unwrap().document.status;
    let target = if stored == "done" { "draft" } else { "done" };
    let change = user
        .set_document_status("PUB", "plan-one", &stored, target)
        .await
        .unwrap();
    assert_eq!(
        (change.from_status.as_str(), change.status.as_str()),
        (stored.as_str(), target)
    );
    assert_eq!(
        user.decisions("PUB", "doc:plan-one", "", 10)
            .await
            .unwrap()
            .decisions
            .len(),
        1
    );
    let items_before = fake.state.lock().unwrap().tracker.items.len();
    fake.state
        .lock()
        .unwrap()
        .tracker
        .add_structured_plan("PUB", "plan-edit");
    let section = PlanEdit {
        op: PlanEditOp::Section,
        title: Some("Why"),
        body: Some("Because."),
        ..Default::default()
    };
    assert_eq!(
        user.edit_plan("PUB", "plan-edit", 1, &section).await.unwrap().version,
        2
    );
    {
        let mut s = fake.state.lock().unwrap();
        s.tracker.documents.pop();
        s.tracker.items.truncate(items_before);
    }
    let lnk = LinkChange {
        kind: "blocks",
        to_kind: "item",
        to: "PUB-1",
        ..Default::default()
    };
    user.link("NEW-1", &lnk).await.unwrap();
    user.unlink("NEW-1", &lnk).await.unwrap();
    user.set_fields(
        "NEW-1",
        &SetFields {
            expected_version: 1,
            title: "Updated",
            ..Default::default()
        },
    )
    .await
    .unwrap();
    user.set_state(
        "NEW-1",
        &SetState {
            expected_version: 2,
            state: "needs-decision",
            subject: "Which?",
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(user.my_claims("", 10).await.unwrap().items.len(), 1);
    assert_eq!(user.unclaim("PUB-1", "").await.unwrap().state, "open");
    assert_eq!(
        user.commits(
            &CommitFilter {
                project: "PUB",
                plan: "plan-one",
                ..Default::default()
            },
            "",
            10
        )
        .await
        .unwrap()
        .commits
        .len(),
        1
    );
    assert_eq!(user.get_document("PUB", "plan-one").await.unwrap().steps.len(), 1);
    assert_eq!(
        user.list_documents("PUB", "", "", "", 10).await.unwrap().documents[0].steps_done,
        1
    );
    assert_eq!(
        user.document_revisions("PUB", "plan-one", "", 4)
            .await
            .unwrap()
            .revisions
            .len(),
        1
    );
    fake.state.lock().unwrap().tracker.links.push(json!({
        "from": "PUB-1", "kind": "implemented-by", "to_kind": "lore-review", "to": "mr-1", "source": "", "source_ref": "",
        "created_by": "", "on_behalf_of": "", "model": "", "created_at": "2026-12-15T10:00:00Z",
    }));
    let linked = user.items_linked_to("PUB", "lore-review", "mr-1").await.unwrap();
    assert_eq!(
        linked.items.iter().map(|i| i.key.as_str()).collect::<Vec<_>>(),
        ["PUB-1"]
    );
    assert_eq!(
        gateway
            .tracker(None)
            .items_linked_to("PUB", "lore-review", "mr-1")
            .await
            .unwrap()
            .items
            .len(),
        1
    );
    fake.state.lock().unwrap().tracker.links.pop();

    // Milestones, duplicate pairs and the merge (12 ops: 8 on User, 4 on Items).
    let alpha = user
        .create_milestone(
            "NEW",
            &NewMilestone {
                title: "Alpha",
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let edited = user
        .edit_milestone(
            "NEW",
            &alpha.id,
            &MilestoneEdit {
                expected_version: 1,
                description: "First playable",
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!((edited.version, edited.description.as_str()), (2, "First playable"));
    assert_eq!(
        user.set_milestone_state("NEW", &alpha.id, 2, "closed")
            .await
            .unwrap()
            .state,
        "closed"
    );
    assert_eq!(
        user.set_milestone_state("NEW", &alpha.id, 3, "open")
            .await
            .unwrap()
            .version,
        4
    );
    let listed = user.list_milestones("NEW").await.unwrap();
    assert_eq!((listed.milestones.len(), listed.unassigned_open), (1, 1));
    let on_item = user.get_item("NEW-1").await.unwrap().item;
    let placed = user
        .set_item_milestone("NEW-1", on_item.version, &alpha.id)
        .await
        .unwrap();
    assert_eq!(placed.milestone.map(|m| m.title), Some("Alpha".to_string()));
    let detail = user.get_milestone("NEW", &alpha.id).await.unwrap();
    assert_eq!((detail.row.total, detail.row.top[0].key.as_str()), (1, "NEW-1"));
    assert!(!detail.activity.is_empty());
    {
        let mut s = fake.state.lock().unwrap();
        let ms = s.tracker.add_milestone("PUB", "Public alpha");
        let key = "PUB-1";
        s.tracker.put_on_milestone(key, ms["id"].as_str().unwrap());
        s.tracker.add_item("NEW", "Fresh again", "task", "open");
        s.tracker.add_pair("NEW", "NEW-1", "NEW-2", 0.9);
    }
    let public_ms = anon.list_milestones("PUB").await.unwrap();
    assert_eq!((public_ms.milestones.len(), public_ms.milestones[0].total), (1, 1));
    let public_id = public_ms.milestones[0].milestone.id.clone();
    assert_eq!(anon.get_milestone("PUB", &public_id).await.unwrap().row.done, 0);
    {
        let mut s = fake.state.lock().unwrap();
        s.tracker.milestones.retain(|(_, m)| m["title"] != "Public alpha");
    }
    let public_roadmap = fake.state.lock().unwrap().tracker.add_roadmap("PUB", "Public H1")["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(anon.list_roadmaps("PUB").await.unwrap().roadmaps.len(), 1);
    assert_eq!(
        anon.get_roadmap("PUB", &public_roadmap).await.unwrap().row.roadmap.name,
        "Public H1"
    );
    let pairs = user.duplicate_pairs("NEW", "", 10).await.unwrap();
    assert_eq!(pairs.pairs.len(), 1);
    let dismissed = user.resolve_pair("NEW", &pairs.pairs[0].id, "dismiss").await.unwrap();
    assert_eq!(dismissed.state, "dismissed");
    let (from, into) = (
        user.get_item("NEW-2").await.unwrap().item,
        user.get_item("NEW-1").await.unwrap().item,
    );
    let merged = user
        .merge_items("NEW-2", "NEW-1", from.version, into.version)
        .await
        .unwrap();
    assert_eq!(
        (merged.merged.state.as_str(), merged.into.version),
        ("duplicate", into.version + 1)
    );
    let placed = user.get_item("NEW-1").await.unwrap().item;
    user.set_item_milestone("NEW-1", placed.version, "").await.unwrap();
    user.delete_milestone("NEW", &alpha.id, 4).await.unwrap();
    assert!(user.list_milestones("NEW").await.unwrap().milestones.is_empty());

    // Roadmaps (8 ops: 6 on User and the 2 public twins, which run below).
    let roadmap = user
        .create_roadmap(
            "NEW",
            &NewRoadmap {
                name: "H1",
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let edited = user
        .edit_roadmap(
            "NEW",
            &roadmap.id,
            &RoadmapEdit {
                expected_version: 1,
                description: "First half",
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!((edited.version, edited.description.as_str()), (2, "First half"));
    assert_eq!(
        user.set_roadmap_state("NEW", &roadmap.id, 2, "archived")
            .await
            .unwrap()
            .state,
        "archived"
    );
    let detail = user.get_roadmap("NEW", &roadmap.id).await.unwrap();
    assert_eq!((detail.row.roadmap.version, detail.milestones.len()), (3, 0));
    assert_eq!(user.list_roadmaps("NEW").await.unwrap().roadmaps.len(), 1);
    user.delete_roadmap("NEW", &roadmap.id, 3).await.unwrap();
    assert!(user.list_roadmaps("NEW").await.unwrap().roadmaps.is_empty());
    user.delete_project("NEW", "NEW").await.unwrap();

    // Public anonymous reads (the two public milestone reads ran with the milestone block above).
    assert_eq!(anon.list_projects("", 10).await.unwrap().projects.len(), 1);
    let pub_proj = anon.get_project("PUB").await.unwrap();
    assert!(pub_proj.actions.is_empty() && pub_proj.repository.is_empty());
    assert!(anon.project_by_repository(REPO).await.unwrap().repository.is_empty());
    assert_eq!(anon.areas("PUB").await.unwrap().areas.len(), 1);
    assert!(!anon.vocabulary().await.unwrap().types.is_empty());
    let pub_item = anon.get_item("PUB-1").await.unwrap();
    assert!(pub_item.links.is_empty(), "private target link filtered on public read");
    let pub_hist = anon.item_history("PUB-1", "", 10).await.unwrap();
    assert_eq!(
        pub_hist.entries[0].changes["links"],
        vec![
            json!(null),
            json!([{ "kind": "mentions", "to_kind": "item", "to": "PUB-1" }])
        ]
    );
    assert_eq!(anon.item_comments("PUB-1", "", 10).await.unwrap().comments.len(), 2);
    assert!(anon.item_links("PUB-1", "", 10).await.unwrap().links.is_empty());
    assert_eq!(anon.list_items("PUB", "", &[], "", 10).await.unwrap().items.len(), 1);
    assert_eq!(anon.decisions("PUB", "", "", 10).await.unwrap().decisions.len(), 2);
    assert_eq!(
        anon.commits(
            &CommitFilter {
                project: "PUB",
                ..Default::default()
            },
            "",
            10
        )
        .await
        .unwrap()
        .commits
        .len(),
        1
    );
    assert_eq!(
        anon.get_document("PUB", "plan-one").await.unwrap().document.slug,
        "plan-one"
    );
    assert_eq!(
        anon.list_documents("PUB", "", "", "", 10)
            .await
            .unwrap()
            .documents
            .len(),
        1
    );
    assert_eq!(
        anon.document_revisions("PUB", "plan-one", "", 4)
            .await
            .unwrap()
            .revisions
            .len(),
        1
    );

    let columns = ["state".to_string()];
    let fields = ViewFields {
        name: "Open",
        query: "state:open",
        columns: &columns,
    };
    let view = user.create_view("PUB", &fields, false).await.unwrap();
    assert!(view.mine && !view.shared);
    let renamed = ViewFields {
        name: "Open work",
        ..fields
    };
    let view = user.edit_view("PUB", &view.id, view.version, &renamed).await.unwrap();
    let view = user.share_view("PUB", &view.id, view.version).await.unwrap();
    assert_eq!(user.list_views("PUB").await.unwrap().views, vec![view.clone()]);
    assert_eq!(anon.list_views("PUB").await.unwrap().views.len(), 1);
    user.delete_view("PUB", &view.id, view.version).await.unwrap();
    assert!(user.list_views("PUB").await.unwrap().views.is_empty());

    // Every call carried API_KEY; user calls carried bearer, public calls carried none.
    let calls = fake.calls();
    for call in &calls {
        assert_eq!(call.api_key.as_deref(), Some(API_KEY), "{call:?}");
        if call.path.starts_with("/tracker/public/") {
            assert_eq!(call.bearer, None, "{call:?}");
        } else {
            assert_eq!(
                call.bearer.as_deref(),
                Some(format!("Bearer {BEARER}").as_str()),
                "{call:?}"
            );
        }
    }
    // Every route in ROUTES was exercised (substituting concrete id/key for {id}/{key}).
    assert_eq!(ROUTES.len(), 85);
    for r in ROUTES {
        let matched = calls.iter().any(|c| {
            let rp: Vec<&str> = r.path.split('/').collect();
            let cp: Vec<&str> = c.path.split('/').collect();
            rp.len() == cp.len() && rp.iter().zip(cp.iter()).all(|(a, b)| a.starts_with('{') || a == b)
        });
        assert!(matched, "route not called in test: {}", r.wire);
    }
}

#[tokio::test]
async fn the_fake_refuses_what_the_view_ops_of_the_module_refuse() {
    let (gateway, fake) = client(Vec::new()).await;
    seed_public_and_private(&fake);
    let user = gateway.tracker(Some(BEARER));
    let anon = gateway.tracker(None);
    let none: [String; 0] = [];
    let view = |name: &'static str, query: &'static str| ViewFields {
        name,
        query,
        columns: &none,
    };
    fn invalid<T: std::fmt::Debug>(answer: Result<T, OpError>) -> String {
        match answer {
            Err(OpError::Invalid(reason)) => reason,
            other => panic!("expected Invalid: {other:?}"),
        }
    }

    let listed = user
        .list_items("PUB", "has:plan", &["plan".to_string()], "", 10)
        .await
        .unwrap();
    let plan = listed.items[0].plan.as_ref().expect("the plan field was asked for");
    assert_eq!((plan.slug.as_str(), plan.title.as_str()), ("plan-one", "Plan One"));

    let mine = user.create_view("PUB", &view("Mine", ""), false).await.unwrap();
    assert!(mine.columns.is_empty());
    // A name is unique ignoring case in one scope only; a shared view may take a private one's.
    invalid(user.create_view("PUB", &view("MINE", ""), false).await);
    let shared = user.create_view("PUB", &view("Mine", ""), true).await.unwrap();
    invalid(user.create_view("PUB", &view("Bad", "state:bogus"), false).await);
    let bad_column = ["nope".to_string()];
    let columns = ViewFields {
        columns: &bad_column,
        ..view("Bad", "")
    };
    invalid(user.create_view("PUB", &columns, false).await);
    let nothing = user.edit_view("PUB", &mine.id, 1, &view("Mine", "")).await;
    invalid(nothing);
    assert!(matches!(
        user.edit_view("PUB", &mine.id, 9, &view("Other", "")).await,
        Err(OpError::Conflict(_))
    ));
    invalid(user.share_view("PUB", &shared.id, 1).await);
    invalid(user.share_view("PUB", &mine.id, 1).await);
    assert!(matches!(anon.list_views("PRIV").await, Err(OpError::NotFound)));

    // Another user's private view does not exist; a reader writes no shared view.
    {
        let mut state = fake.state.lock().unwrap();
        state.tracker.caller_id = "user-bob".to_string();
        let project = state.tracker.projects.iter_mut().find(|p| p["key"] == "PUB").unwrap();
        project["actions"] = json!(["read"]);
    }
    assert!(matches!(
        user.delete_view("PUB", &mine.id, 1).await,
        Err(OpError::NotFound)
    ));
    assert!(matches!(
        user.delete_view("PUB", &shared.id, 1).await,
        Err(OpError::Forbidden(_))
    ));
    assert!(matches!(
        user.create_view("PUB", &view("Theirs", ""), true).await,
        Err(OpError::Forbidden(_))
    ));
    assert_eq!(user.list_views("PUB").await.unwrap().views.len(), 1);
}

#[tokio::test]
async fn edit_plan_runs_each_op_and_the_fake_refuses_what_the_module_refuses() {
    let (gateway, fake) = client(Vec::new()).await;
    seed_public_and_private(&fake);
    fake.state
        .lock()
        .unwrap()
        .tracker
        .add_structured_plan("PUB", "plan-edit");
    fake.state
        .lock()
        .unwrap()
        .tracker
        .add_document("PUB", "plan-old", "plan", "draft", "Old", "text");
    let user = gateway.tracker(Some(BEARER));
    let tags = ["core".to_string()];
    let edits = [
        PlanEdit {
            op: PlanEditOp::Section,
            title: Some("Why"),
            body: Some("New."),
            ..Default::default()
        },
        PlanEdit {
            op: PlanEditOp::RemoveSection,
            title: Some("Why"),
            ..Default::default()
        },
        PlanEdit {
            op: PlanEditOp::AddStep,
            id: Some("3"),
            title: Some("Third"),
            body: Some("C text."),
            tags: Some(&tags),
            after: Some("1"),
        },
        PlanEdit {
            op: PlanEditOp::MoveStep,
            id: Some("3"),
            ..Default::default()
        },
        PlanEdit {
            op: PlanEditOp::Tags,
            id: Some("1"),
            tags: Some(&["core".to_string(), "x".to_string()]),
            ..Default::default()
        },
        PlanEdit {
            op: PlanEditOp::RemoveStep,
            id: Some("2"),
            ..Default::default()
        },
    ];
    for (i, edit) in edits.iter().enumerate() {
        let version = user
            .edit_plan("PUB", "plan-edit", i as i64 + 1, edit)
            .await
            .unwrap()
            .version;
        assert_eq!(version, i as i64 + 2, "{edit:?}");
    }
    let detail = user.get_document("PUB", "plan-edit").await.unwrap();
    assert_eq!(detail.document.version, 7);
    assert!(!detail.document.body.contains("## Why"), "{}", detail.document.body);
    let ids: Vec<&str> = detail.steps.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["3", "1", "2"], "live steps in plan order, the removed one last");
    let positions: Vec<Option<i64>> = detail.steps.iter().map(|s| s.position).collect();
    assert_eq!(positions, [Some(1), Some(2), None]);
    assert_eq!(detail.steps[2].state, "obsolete");
    assert!(detail.steps[0].key != detail.steps[1].key && detail.steps[0].key != detail.steps[2].key);
    for step in &detail.steps {
        assert_eq!(user.get_item(&step.key).await.unwrap().item.key, step.key);
    }
    let reused = PlanEdit {
        op: PlanEditOp::AddStep,
        id: Some("2"),
        title: Some("Again"),
        body: Some("b"),
        tags: Some(&tags),
        ..Default::default()
    };
    assert!(
        matches!(user.edit_plan("PUB", "plan-edit", 7, &reused).await, Err(OpError::Invalid(m)) if m.contains("never reused"))
    );
    let bad_title = PlanEdit {
        op: PlanEditOp::Section,
        title: Some("a\nb"),
        body: Some("x"),
        ..Default::default()
    };
    assert!(
        matches!(user.edit_plan("PUB", "plan-edit", 7, &bad_title).await, Err(OpError::Invalid(m)) if m.starts_with("edit: a section title is 1 to 255 bytes"))
    );
    let unreadable = PlanEdit {
        op: PlanEditOp::Section,
        title: Some("Why"),
        body: Some("x\n## Sneaky"),
        ..Default::default()
    };
    assert!(
        matches!(user.edit_plan("PUB", "plan-edit", 7, &unreadable).await, Err(OpError::Invalid(m)) if m.starts_with("edit: the plan would not read back"))
    );
    let same = PlanEdit {
        op: PlanEditOp::Tags,
        id: Some("1"),
        tags: Some(&["core".to_string(), "x".to_string()]),
        ..Default::default()
    };
    assert_eq!(
        user.edit_plan("PUB", "plan-edit", 7, &same).await.unwrap().version,
        7,
        "an edit that changes nothing keeps the version"
    );
    let body = &detail.document.body;
    assert!(
        body.find("Step 3").unwrap() < body.find("Step 1").unwrap(),
        "step 3 was moved first: {body}"
    );
    assert!(body.contains("[core, x]"), "{body}");

    let stale = user.edit_plan("PUB", "plan-edit", 1, &edits[0]).await.unwrap_err();
    assert!(
        matches!(&stale, OpError::Conflict(m) if m.starts_with("expected_version:")),
        "{stale:?}"
    );
    let legacy = user.edit_plan("PUB", "plan-old", 1, &edits[0]).await.unwrap_err();
    assert!(
        matches!(&legacy, OpError::Conflict(m) if m.starts_with("slug: the document is not a plan")),
        "{legacy:?}"
    );
    let unused = PlanEdit {
        op: PlanEditOp::RemoveStep,
        id: Some("1"),
        title: Some("t"),
        ..Default::default()
    };
    assert!(
        matches!(user.edit_plan("PUB", "plan-edit", 7, &unused).await, Err(OpError::Invalid(m)) if m.starts_with("title: the remove_step edit does not use"))
    );
    let needs = PlanEdit {
        op: PlanEditOp::AddStep,
        id: Some("4"),
        title: Some("t"),
        body: Some("b"),
        ..Default::default()
    };
    assert!(
        matches!(user.edit_plan("PUB", "plan-edit", 7, &needs).await, Err(OpError::Invalid(m)) if m.starts_with("tags: the add_step edit needs"))
    );
    let no_tags = PlanEdit {
        op: PlanEditOp::Tags,
        id: Some("1"),
        tags: Some(&[]),
        ..Default::default()
    };
    assert!(matches!(
        user.edit_plan("PUB", "plan-edit", 7, &no_tags).await,
        Err(OpError::Invalid(_))
    ));
    let none = PlanEdit::default();
    assert!(
        matches!(user.edit_plan("PUB", "plan-edit", 7, &none).await, Err(OpError::Invalid(m)) if m.starts_with("op:"))
    );
    let sent = fake.calls().last().unwrap().body["edit"].clone();
    assert!(
        sent.get("op").is_none(),
        "a missing op is left out of the body, not sent as null: {sent}"
    );
    assert!(matches!(
        user.edit_plan("PUB", "nope", 7, &edits[0]).await,
        Err(OpError::NotFound)
    ));
    assert!(user.edit_plan("PUB", "plan-edit", -1, &edits[0]).await.is_err());
    assert!(
        gateway
            .tracker(None)
            .edit_plan("PUB", "plan-edit", 7, &edits[0])
            .await
            .is_err(),
        "no public twin: no bearer, no call"
    );
}

#[tokio::test]
async fn anonymous_caller_cannot_see_private_projects_or_call_user_ops() {
    let (gateway, fake) = client(Vec::new()).await;
    seed_public_and_private(&fake);
    let anon = gateway.tracker(None);

    assert!(matches!(anon.get_project("PRIV").await, Err(OpError::NotFound)));
    assert!(matches!(anon.get_item("PRIV-1").await, Err(OpError::NotFound)));
    assert!(matches!(
        anon.list_items("PRIV", "", &[], "", 10).await,
        Err(OpError::NotFound)
    ));
    assert!(matches!(
        anon.list_documents("PRIV", "", "", "", 10).await,
        Err(OpError::NotFound)
    ));

    let calls_before = fake.calls().len();
    assert!(matches!(
        anon.create_project("X", "X", "", false, "").await,
        Err(OpError::Unauthorized)
    ));
    assert!(matches!(anon.my_claims("", 10).await, Err(OpError::Unauthorized)));
    assert_eq!(
        fake.calls().len(),
        calls_before,
        "user-only ops fail closed before sending when bearer is None"
    );
}

#[tokio::test]
async fn duplicate_candidates_and_cas_conflicts_surface_correctly() {
    let (gateway, fake) = client(Vec::new()).await;
    seed_public_and_private(&fake);
    let user = gateway.tracker(Some(BEARER));

    let dup = user
        .create_item(
            "PUB",
            &NewItem {
                title: "Public bug",
                item_type: "bug",
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(dup.created.is_none() && dup.candidates.len() == 1 && dup.candidates[0].key == "PUB-1");

    let forced = user
        .create_item(
            "PUB",
            &NewItem {
                title: "Public bug",
                item_type: "bug",
                distinct_because: "different repro",
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(forced.created.is_some());

    let conflict = user
        .set_fields(
            "PUB-1",
            &SetFields {
                expected_version: 99,
                title: "Nope",
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(
        matches!(conflict, OpError::Conflict(ref msg) if msg.contains("version changed")),
        "{conflict:?}"
    );
}

#[tokio::test]
async fn refusing_statuses_and_fault_injection_preserve_reasons_and_never_retry() {
    let cases: [Case; 7] = [
        (StatusCode::UNAUTHORIZED, |e| matches!(e, OpError::Unauthorized)),
        (
            StatusCode::FORBIDDEN,
            |e| matches!(e, OpError::Forbidden(text) if text == "REASON"),
        ),
        (StatusCode::NOT_FOUND, |e| matches!(e, OpError::NotFound)),
        (
            StatusCode::BAD_REQUEST,
            |e| matches!(e, OpError::Invalid(text) if text == "REASON"),
        ),
        (
            StatusCode::CONFLICT,
            |e| matches!(e, OpError::Conflict(text) if text == "REASON"),
        ),
        (StatusCode::SERVICE_UNAVAILABLE, |e| {
            matches!(e, OpError::Unavailable(_))
        }),
        (StatusCode::INTERNAL_SERVER_ERROR, |e| matches!(e, OpError::Failed(_))),
    ];
    let (gateway, fake) = client(Vec::new()).await;
    for (status, expected) in cases {
        fake.state.lock().unwrap().tracker.status = Some((status, "REASON".to_string()));
        let err = gateway.tracker(Some(BEARER)).get_project("PUB").await.unwrap_err();
        assert!(expected(&err), "{status}: {err:?}");
        let text = format!("{err} {err:?}");
        assert!(!text.contains(API_KEY) && !text.contains(BEARER), "{text}");
    }
    assert_eq!(fake.calls().len(), 7, "no retries on failure");

    fake.state.lock().unwrap().tracker.status = None;
    fake.state.lock().unwrap().tracker.delay = Some(Duration::from_millis(20));
    seed_public_and_private(&fake);
    assert_eq!(gateway.tracker(None).get_project("PUB").await.unwrap().key, "PUB");
}

#[tokio::test]
async fn ids_and_keys_stay_one_path_segment() {
    let (gateway, fake) = client(Vec::new()).await;
    let err = gateway
        .tracker(Some(BEARER))
        .get_project("a/../../b?")
        .await
        .unwrap_err();
    assert!(matches!(err, OpError::NotFound));
    assert_eq!(fake.calls()[0].path, "/tracker/projects/a%2F..%2F..%2Fb%3F/get");
    for bad in ["", ".", ".."] {
        assert!(matches!(
            gateway.tracker(Some(BEARER)).get_item(bad).await,
            Err(OpError::NotFound)
        ));
    }
    assert_eq!(fake.calls().len(), 1);
}

#[tokio::test]
async fn incoming_addresses_links_filter_by_document_readability() {
    let (gateway, fake) = client(Vec::new()).await;
    seed_public_and_private(&fake);
    {
        let mut s = fake.state.lock().unwrap();
        let t = &mut s.tracker;
        t.add_document("PRIV", "priv-plan", "plan", "draft", "Private Plan", "Secret");
        for from in ["plan-one", "priv-plan"] {
            t.links.push(json!({
                "from": from, "kind": "addresses", "to_kind": "item", "to": "PUB-1",
                "source": "doc", "source_ref": from, "created_by": "Ann#1234",
                "on_behalf_of": "", "model": "", "created_at": "2026-12-10T12:00:00Z",
            }));
        }
    }

    let user = gateway.tracker(Some(BEARER));
    let anon = gateway.tracker(None);

    let signed_detail = user.get_item("PUB-1").await.unwrap();
    let signed_addrs: Vec<&str> = signed_detail
        .links
        .iter()
        .filter(|l| l.kind == "addresses")
        .map(|l| l.from.as_str())
        .collect();
    assert_eq!(signed_addrs, vec!["plan-one", "priv-plan"]);
    let signed_page = user.item_links("PUB-1", "", 10).await.unwrap();
    let signed_page_addrs: Vec<&str> = signed_page
        .links
        .iter()
        .filter(|l| l.kind == "addresses")
        .map(|l| l.from.as_str())
        .collect();
    assert_eq!(signed_page_addrs, vec!["plan-one", "priv-plan"]);

    let pub_detail = anon.get_item("PUB-1").await.unwrap();
    assert_eq!(pub_detail.links.len(), 1);
    assert_eq!(pub_detail.links[0].kind, "addresses");
    assert_eq!(pub_detail.links[0].from, "plan-one");
    let pub_page = anon.item_links("PUB-1", "", 10).await.unwrap();
    assert_eq!(pub_page.links.len(), 1);
    assert_eq!(pub_page.links[0].from, "plan-one");

    fake.state.lock().unwrap().tracker.unreadable.push("PRIV".to_string());
    let restricted_detail = user.get_item("PUB-1").await.unwrap();
    let restricted_addrs: Vec<&str> = restricted_detail
        .links
        .iter()
        .filter(|l| l.kind == "addresses")
        .map(|l| l.from.as_str())
        .collect();
    assert_eq!(restricted_addrs, vec!["plan-one"]);
    let restricted_page = user.item_links("PUB-1", "", 10).await.unwrap();
    let restricted_page_addrs: Vec<&str> = restricted_page
        .links
        .iter()
        .filter(|l| l.kind == "addresses")
        .map(|l| l.from.as_str())
        .collect();
    assert_eq!(restricted_page_addrs, vec!["plan-one"]);
}

#[tokio::test]
async fn item_history_filters_link_sides_and_omits_when_all_hidden() {
    let (gateway, fake) = client(Vec::new()).await;
    seed_public_and_private(&fake);
    {
        let mut s = fake.state.lock().unwrap();
        let t = &mut s.tracker;
        t.add_document("PRIV", "priv-plan", "plan", "draft", "Private Plan", "Secret");
        t.history.insert(
            "PUB-1".to_string(),
            vec![
                json!({
                    "version": 1, "actor": "Ann#1234", "on_behalf_of": "", "model": "",
                    "at": "2026-12-10T12:00:00Z", "reason": "link",
                    "changes": {
                        "links": [
                            [{ "kind": "mentions", "to_kind": "item", "to": "PRIV-1" }],
                            [{ "kind": "relates", "to_kind": "document", "to": "priv-plan" }]
                        ]
                    },
                }),
                json!({
                    "version": 2, "actor": "Ann#1234", "on_behalf_of": "", "model": "",
                    "at": "2026-12-10T12:01:00Z", "reason": "link",
                    "changes": {
                        "links": [
                            [{ "kind": "mentions", "to_kind": "item", "to": "PRIV-1" }],
                            [
                                { "kind": "relates", "to_kind": "document", "to": "priv-plan" },
                                { "kind": "relates", "to_kind": "document", "to": "plan-one" }
                            ]
                        ]
                    },
                }),
            ],
        );
    }

    let user = gateway.tracker(Some(BEARER));
    let anon = gateway.tracker(None);

    let full = user.item_history("PUB-1", "", 10).await.unwrap();
    assert_eq!(full.entries.len(), 2);
    assert!(full.entries[0].changes.contains_key("links"));
    assert!(full.entries[1].changes.contains_key("links"));

    let pub_hist = anon.item_history("PUB-1", "", 10).await.unwrap();
    assert_eq!(pub_hist.entries.len(), 2);
    assert_eq!(
        pub_hist.entries[0].changes["links"],
        vec![
            json!(null),
            json!([{ "kind": "relates", "to_kind": "document", "to": "plan-one" }])
        ]
    );
    assert!(!pub_hist.entries[1].changes.contains_key("links"));

    fake.state.lock().unwrap().tracker.unreadable.push("PRIV".to_string());
    let restricted = user.item_history("PUB-1", "", 10).await.unwrap();
    assert_eq!(restricted.entries, pub_hist.entries);
}
