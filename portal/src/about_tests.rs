//! The About panel and the description lorehub keeps, over the fake issuer, loreserver and gateway.

use axum::http::StatusCode;
use lore_wire::lore::thin_client::v1::{NodeType, Revision};
use lore_wire::urc::model::Revision as ListedRevision;
use tonic::codegen::Bytes;

use crate::browse_pages::tests::{
    anonymous_page, anonymous_portal, hex, lore, node, page, portal_over, rooted, sig, typed, REPO, SHARED, STALE,
};
use crate::fake_gateway::FakeGateway;
use crate::fake_issuer::FakeIssuer;
use crate::lore::fake_lore::FakeLore;

/// What lorehub stores of `REPO`.
fn store(gateway: &FakeGateway, fields: serde_json::Value) {
    let fields = fields.as_object().unwrap().clone();
    gateway.state.lock().unwrap().details.insert(REPO.to_string(), fields);
}

/// The repository's record at loreserver describes it as `text`.
fn lore_describes(fake: &FakeLore, text: &str) {
    fake.state.lock().unwrap().repositories[0].description = text.to_string();
}

/// `main` with one revision per name of `authors`, the last one the tip, numbered from 1.
fn walked(fake: &FakeLore, authors: &[&str]) {
    let mut state = fake.state.lock().unwrap();
    let mut parent = None;
    for (i, author) in authors.iter().enumerate() {
        let name = format!("r{i}");
        let revision = ListedRevision {
            id: sig(&name),
            parent_self: parent.clone(),
            number: i as u64 + 1,
            created_by: author.to_string(),
            ..Default::default()
        };
        state.graph.insert(sig(&name).to_vec(), revision);
        parent = Some(sig(&name));
    }
    state.branches[0].latest = parent.unwrap();
}

fn handles(gateway: &FakeGateway, ids: &[&str]) {
    gateway.state.lock().unwrap().users = ids
        .iter()
        .map(|id| serde_json::json!({ "id": id, "handle": format!("{id}-handle"), "display_name": "x" }))
        .collect();
}

/// The text of the About panel.
fn about(body: &str) -> &str {
    let start = body
        .find(r#"<div class="panel-title">About</div>"#)
        .expect("an About panel");
    &body[start..body[start..].find("</main>").map_or(body.len(), |end| start + end)]
}

/// `body` with the slashes the templates escape in attribute values read back.
fn unslashed(body: String) -> String {
    body.replace("&#x2f;", "/")
}

async fn root(fake: &FakeLore, gateway: &FakeGateway) -> String {
    let issuer = FakeIssuer::start().await;
    let (app, session) = portal_over(&issuer, fake, gateway).await;
    let (status, body) = page(&app, &format!("/r/{REPO}"), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    unslashed(body)
}

#[tokio::test]
async fn the_root_page_names_the_description_topics_files_revision_date_and_contributors() {
    let fake = rooted(
        lore(Vec::new()),
        vec![node("README.md", 0), node("copying", 0), node("src.LICENSE", 0)],
    );
    // Ten authors, the newest last, one of them twice.
    let ids = ["u0", "u1", "u2", "u3", "u4", "u5", "u6", "u7", "u8", "u9"];
    let mut authors = ids.to_vec();
    authors.push("u9");
    walked(&fake, &authors);
    let gateway = FakeGateway::over(&fake);
    store(
        &gateway,
        serde_json::json!({
            "description": "Ashfall", "topics": ["unreal", "game"], "registered_at": "2026-03-12T08:00:00.000000Z"
        }),
    );
    handles(&gateway, &ids);
    let body = root(&fake, &gateway).await;
    let panel = about(&body);
    for part in [
        r#"<div style="font-size: 13px">Ashfall</div>"#,
        r#"<a class="tag" href="/explore?topic=unreal" style="text-decoration: none">unreal</a><a class="tag" href="/explore?topic=game""#,
        &format!(r#"<dt>README</dt><dd><a href="/r/{REPO}/blob/README.md">README.md</a></dd>"#),
        &format!(r#"<dt>License</dt><dd><a href="/r/{REPO}/blob/copying">copying</a></dd>"#),
        &format!(r#"<dt>Latest revision</dt><dd><a href="/r/{REPO}/history">rev 11</a></dd>"#),
        &format!(r#"<dt>Branches</dt><dd><a href="/r/{REPO}/branches">1</a></dd>"#),
        "<dt>Added</dt><dd>12 Mar 2026</dd>",
        "<dt>Recent contributors</dt>",
    ] {
        assert!(panel.contains(part), "{part}: {panel}");
    }
    // Newest first, each once, at most eight.
    let shown: Vec<usize> = (2..10)
        .rev()
        .map(|i| {
            panel
                .find(&format!("u{i}-handle"))
                .unwrap_or_else(|| panic!("u{i}: {panel}"))
        })
        .collect();
    assert!(shown.windows(2).all(|w| w[0] < w[1]), "{panel}");
    assert_eq!(panel.matches("u9-handle").count(), 1, "{panel}");
    assert!(!panel.contains("u1-handle") && !panel.contains("u0-handle"), "{panel}");
}

#[tokio::test]
async fn a_part_with_nothing_to_show_is_left_out() {
    let fake = rooted(
        lore(Vec::new()),
        vec![node("NOLICENSE.txt", 0), typed("LICENSE", NodeType::Directory, 0)],
    );
    let gateway = FakeGateway::over(&fake);
    let body = root(&fake, &gateway).await;
    let panel = about(&body);
    for absent in [
        "font-size: 13px\">",
        "class=\"tag\"",
        "<dt>README</dt>",
        "<dt>License</dt>",
        "<dt>Added</dt>",
        "<dt>Recent contributors</dt>",
    ] {
        assert!(!panel.contains(absent), "{absent}: {panel}");
    }
    assert!(panel.contains("<dt>Default branch</dt>"), "{panel}");
}

#[tokio::test]
async fn lorehubs_description_wins_over_loreservers_and_a_cleared_one_shows_none() {
    for (stored, shown) in [
        (serde_json::json!({}), Some("from loreserver")),
        (serde_json::json!({ "description": "edited" }), Some("edited")),
        (serde_json::json!({ "description": "" }), None),
    ] {
        let fake = lore(Vec::new());
        lore_describes(&fake, "from loreserver");
        let gateway = FakeGateway::over(&fake);
        store(&gateway, stored.clone());
        let body = root(&fake, &gateway).await;
        match shown {
            Some(text) => {
                assert!(about(&body).contains(&format!(">{text}</div>")), "{stored}: {body}");
                assert!(body.contains(&format!(r#"<div class="muted">{text}</div>"#)), "{body}");
            }
            None => assert!(body.contains(r#"<div class="muted"></div>"#), "{body}"),
        }
        assert_eq!(
            body.contains("from loreserver"),
            shown == Some("from loreserver"),
            "{stored}"
        );
    }
}

#[tokio::test]
async fn a_folder_page_has_no_panel_rows_of_its_own_files() {
    let fake = rooted(lore(Vec::new()), vec![typed("docs", NodeType::Directory, 0)]);
    fake.state.lock().unwrap().tree = vec![node("docs/README.md", 0), node("docs/LICENSE", 0)];
    let gateway = FakeGateway::over(&fake);
    let issuer = FakeIssuer::start().await;
    let (app, session) = portal_over(&issuer, &fake, &gateway).await;
    for path in [format!("/r/{REPO}"), format!("/r/{REPO}/tree/docs")] {
        let (status, body) = page(&app, &path, &session).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let panel = about(&body);
        assert!(
            !panel.contains("<dt>README</dt>") && !panel.contains("<dt>License</dt>"),
            "{path}: {panel}"
        );
        assert_eq!(panel.contains("<dt>Branches</dt>"), !path.ends_with("docs"), "{panel}");
    }
}

#[tokio::test]
async fn an_empty_repository_shows_its_description_topics_and_date_only() {
    let fake = lore(Vec::new());
    fake.state.lock().unwrap().branches[0].latest = Bytes::from_static(&[0; 32]);
    let gateway = FakeGateway::over(&fake);
    store(
        &gateway,
        serde_json::json!({
            "description": "Not pushed yet", "topics": ["unreal"], "registered_at": "2026-03-12T08:00:00.000000Z"
        }),
    );
    let body = root(&fake, &gateway).await;
    let panel = about(&body);
    for part in [
        ">Not pushed yet</div>",
        ">unreal</a>",
        "<dt>Added</dt><dd>12 Mar 2026</dd>",
    ] {
        assert!(panel.contains(part), "{part}: {panel}");
    }
    assert!(body.contains("This repository is empty"), "{body}");
    for absent in ["Latest revision", "Recent contributors", "<dt>README</dt>"] {
        assert!(!body.contains(absent), "{absent}: {body}");
    }
}

#[tokio::test]
async fn a_failed_history_read_leaves_the_page_without_revision_and_contributors() {
    let fake = lore(Vec::new());
    walked(&fake, &["u0"]);
    fake.state.lock().unwrap().refuse_method = Some(("BranchRevisionList", tonic::Code::Unavailable));
    let gateway = FakeGateway::over(&fake);
    let body = root(&fake, &gateway).await;
    assert!(
        !body.contains("Recent contributors") && !body.contains("Latest revision"),
        "{body}"
    );
    assert!(body.contains(STALE), "{body}");
}

#[tokio::test]
async fn a_pinned_root_page_names_the_heads_revision_and_contributors() {
    let fake = lore(Vec::new());
    walked(&fake, &["u0", "u1", "u2"]);
    // The pinned revision is the oldest; `RevisionInfo` answers its number.
    let pinned = Revision {
        number: 1,
        ..Default::default()
    };
    fake.state.lock().unwrap().revisions.insert(sig("r0").to_vec(), pinned);
    let gateway = FakeGateway::over(&fake);
    handles(&gateway, &["u0", "u1", "u2"]);
    let issuer = FakeIssuer::start().await;
    let (app, session) = portal_over(&issuer, &fake, &gateway).await;
    let (status, body) = page(&app, &format!("/r/{REPO}?rev={}", hex(&sig("r0"))), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body = unslashed(body);
    let panel = about(&body);
    for part in [">rev 3</a>", "u2-handle", "u1-handle", "u0-handle"] {
        assert!(panel.contains(part), "{part}: {panel}");
    }
}

#[tokio::test]
async fn a_visitor_sees_the_panel() {
    let issuer = FakeIssuer::start().await;
    let fake = lore(Vec::new());
    let listed = fake.state.lock().unwrap().repositories.clone();
    fake.state.lock().unwrap().public = listed;
    walked(&fake, &["u0"]);
    let (app, _, _, gateway) = anonymous_portal(&issuer, &fake, true).await;
    assert_eq!(REPO, SHARED);
    store(
        &gateway,
        serde_json::json!({ "description": "Public one", "topics": ["unreal"] }),
    );
    handles(&gateway, &["u0"]);
    let (status, body) = anonymous_page(&app, &format!("/r/{REPO}"), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let panel = about(&body);
    for part in [">Public one</div>", ">unreal</a>", "u0-handle", "none — sign in"] {
        assert!(panel.contains(part), "{part}: {panel}");
    }
}

#[tokio::test]
async fn a_description_and_a_topic_with_markup_are_escaped() {
    let fake = lore(Vec::new());
    let gateway = FakeGateway::over(&fake);
    store(
        &gateway,
        serde_json::json!({ "description": "<script>d()</script>", "topics": ["<b>t</b>"] }),
    );
    let body = root(&fake, &gateway).await;
    assert!(!body.contains("<script>d()") && !body.contains("<b>t"), "{body}");
    assert!(
        body.contains("&lt;script&gt;d()") && body.contains("&lt;b&gt;t"),
        "{body}"
    );
}
