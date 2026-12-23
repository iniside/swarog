use std::time::{Duration, Instant};

use axum::http::StatusCode;
use lore_wire::lore::model::v1::RevisionIdentifier;
use lore_wire::lore::thin_client::v1::Revision;
use serde_json::json;

use crate::browse_pages::COUNT_BUDGET;

use super::{escaped, fixture, sig, sig_hex, Fixture, REPO};

const NUMBER: u64 = 4339;

impl Fixture {
    /// The head of `mine`'s source branch at revision 5, which the fake repository holds as revision `NUMBER`.
    fn head_at_five(&self) {
        self.source(5, None);
        let revision = Revision {
            signature: sig(5),
            identifier: Some(RevisionIdentifier {
                branch_id: super::branch_id(super::MINE),
                number: NUMBER,
            }),
            number: NUMBER,
            ..Default::default()
        };
        self.lore
            .state
            .lock()
            .unwrap()
            .revisions
            .insert(sig(5).to_vec(), revision);
    }

    /// Project ASH linked to `REPO` with one step task ASH-1 implementing `mine`.
    pub(super) fn implementing_item(&self) {
        let mut state = self.gateway.state.lock().unwrap();
        let tracker = &mut state.tracker;
        let project = tracker.add_project("ASH", "Ash", false);
        let id = project["id"].as_str().unwrap().to_string();
        tracker.projects.iter_mut().find(|p| p["id"] == id.as_str()).unwrap()["repository"] = json!(REPO);
        let item = tracker.add_item("ASH", "Rebake lighting", "task", "in-progress");
        let key = item["key"].as_str().unwrap().to_string();
        let stored = tracker.items.iter_mut().find(|i| i["key"] == key.as_str()).unwrap();
        stored["plan"] = json!("night-lighting-plan");
        stored["step"] = json!("4");
        tracker.links.push(json!({
            "from": key, "kind": "implemented-by", "to_kind": "lore-review", "to": self.mine, "source": "", "source_ref": "",
            "created_by": "", "on_behalf_of": "", "model": "", "created_at": "2026-12-15T10:00:00Z",
        }));
    }
}

fn details(body: &str) -> &str {
    let start = body.find(r#"<dl class="props">"#).expect("the Details list");
    &body[start..start + body[start..].find("</dl>").unwrap()]
}

#[tokio::test]
async fn details_show_the_branches_and_the_head_revision_linking_its_page() {
    let f = fixture().await;
    f.head_at_five();
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let details = details(&body);
    let branches = r#"<dt>Branches</dt><dd class="mono small"><span class="ref">feature&#x2f;mine</span> -> <span class="ref">main</span></dd>"#;
    assert!(details.contains(branches), "{details}");
    let short = &sig_hex(5)[..7];
    let head = format!(
        r#"<dt>Head</dt><dd class="mono small"><a href="{}&#x2f;rev&#x2f;{}">rev:{NUMBER} · {short}</a></dd>"#,
        escaped(&format!("/r/{REPO}")),
        sig_hex(5)
    );
    assert!(details.contains(&head), "{details}");
}

#[tokio::test]
async fn a_head_revision_the_repository_cannot_read_leaves_the_head_line_out() {
    let f = fixture().await;
    f.source(5, None);
    f.lore.state.lock().unwrap().revision = None;
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        !details(&body).contains("<dt>Head</dt>"),
        "no raw signature for an unread revision: {body}"
    );
}

#[tokio::test]
async fn a_late_head_revision_leaves_the_head_line_out_and_the_page_renders() {
    let f = fixture().await;
    f.head_at_five();
    f.lore
        .state
        .lock()
        .unwrap()
        .late_revisions
        .insert(sig(5).to_vec(), COUNT_BUDGET * 5);
    let started = Instant::now();
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        started.elapsed() < COUNT_BUDGET * 4,
        "the page waits for the budget, not the read"
    );
    assert!(!details(&body).contains("<dt>Head</dt>"), "{body}");
    assert!(details(&body).contains("<dt>Branches</dt>"), "{body}");
}

#[tokio::test]
async fn a_linked_item_is_listed_with_its_link_state_and_plan_step() {
    let f = fixture().await;
    f.implementing_item();
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let start = body
        .find(r#"<div class="k">Implements</div>"#)
        .unwrap_or_else(|| panic!("the Implements block: {body}"));
    let block = &body[start..start + body[start..].find("Details").unwrap()];
    let row = format!(
        r#"<a class="key mono small" href="{}">ASH-1</a><span class="grow small">Rebake lighting</span><span class="badge accent">in-progress</span>"#,
        escaped(&format!("/r/{REPO}/issues/1"))
    );
    assert!(block.contains(&row), "{block}");
    assert!(
        block.contains(r#"<div class="dim small">plan night-lighting-plan step 4</div>"#),
        "{block}"
    );
    let calls = f.gateway.calls();
    let linked: Vec<_> = calls.iter().filter(|c| c.path.ends_with("/items/linked")).collect();
    assert_eq!(linked.len(), 1, "one itemsLinkedTo call");
    assert_eq!(linked[0].body, json!({ "to_kind": "lore-review", "to": f.mine }));
}

#[tokio::test]
async fn no_linked_project_or_no_linked_item_shows_no_block() {
    let f = fixture().await;
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains("Implements"), "no project: {body}");
    f.implementing_item();
    f.gateway.state.lock().unwrap().tracker.links.clear();
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains("Implements"), "no items: {body}");
}

#[tokio::test]
async fn a_caller_the_op_refuses_sees_no_implements_block() {
    let f = fixture().await;
    f.implementing_item();
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.status = Some((StatusCode::FORBIDDEN, "no".to_string()));
        state.tracker.status_when = Some(|path, _| path.ends_with("/items/linked"));
    }
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        !body.contains("Implements") && !body.contains("ASH-1") && !body.contains("Rebake"),
        "{body}"
    );
}

#[tokio::test]
async fn a_late_tracker_read_leaves_the_block_out_and_the_page_renders() {
    let f = fixture().await;
    f.implementing_item();
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.delay = Some(Duration::from_secs(5));
        state.tracker.delay_when = Some(|path, _| path.ends_with("/items/linked"));
    }
    let started = Instant::now();
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        started.elapsed() < COUNT_BUDGET * 4,
        "the page waits for the budget, not the tracker"
    );
    assert!(!body.contains("Implements") && !body.contains("ASH-1"), "{body}");
}
