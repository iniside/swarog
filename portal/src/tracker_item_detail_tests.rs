//! End-to-end tests for `GET /t/{key}/i/{item}` and signed-in item mutations.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{to_bytes, Body};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{header, Request, StatusCode};
use axum::response::Response;
use axum::Router;
use serde_json::json;
use tower::ServiceExt as _;

use crate::auth::Timeouts;
use crate::config;
use crate::fake_gateway::{Call, FakeGateway};
use crate::fake_issuer::{FakeIssuer, HANDLE, PUBLIC_CLIENT_ID, PUBLIC_CLIENT_SECRET, USER_ID};
use crate::lore::fake_lore::FakeLore;
use crate::session::{random_token, Login, Session, SESSION_COOKIE};
use crate::{router, Portal};

const REPO_ID: &str = "0123456789abcdef0123456789abcdef";
const REV_SIG: &str = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";
const MR_ID: &str = "10000000-0000-4000-8000-000000000099";

struct Fixture {
    app: Router,
    cookie: String,
    session: Arc<Session>,
    gateway: FakeGateway,
    _issuer: FakeIssuer,
}

async fn fixture(with_public_client: bool) -> Fixture {
    let issuer = FakeIssuer::start().await;
    let fake_lore = FakeLore::default();
    let lore_addr = fake_lore.serve(None).await;
    let gateway = FakeGateway::over(&fake_lore);
    {
        let mut state = gateway.state.lock().unwrap();
        state.tracker.caller_id = USER_ID.to_string();
        state.tracker.caller_handle = HANDLE.to_string();
        state.tracker.users = vec![(USER_ID.to_string(), HANDLE.to_string())];
    }
    let gateway_addr = gateway.serve().await;
    let mut vars = crate::tests::complete();
    vars.insert(config::ISSUER, issuer.issuer.to_string());
    vars.insert(config::LORE_GRPC_URL, format!("http://{lore_addr}"));
    vars.insert(config::GATEWAY_URL, format!("http://{gateway_addr}"));
    if with_public_client {
        vars.insert(config::PUBLIC_CLIENT_ID, PUBLIC_CLIENT_ID.to_string());
        vars.insert(config::PUBLIC_CLIENT_SECRET, PUBLIC_CLIENT_SECRET.to_string());
    }
    let portal = Arc::new(Portal::new(crate::tests::load(&vars).unwrap(), Timeouts::DEFAULT).unwrap());
    let now = Instant::now();
    let expires = now + Duration::from_secs(900);
    let login = Login {
        access_token: issuer.mint_login(),
        refresh_token: None,
        expires,
    };
    let cookie = random_token();
    let session = Session::new(USER_ID.to_string(), HANDLE.to_string(), login);
    portal.sessions.insert(cookie.clone(), session.clone(), expires, now);
    let app = router(portal).layer(MockConnectInfo(SocketAddr::from(([192, 0, 2, 1], 40000))));
    Fixture {
        app,
        cookie,
        session,
        gateway,
        _issuer: issuer,
    }
}

impl Fixture {
    async fn send(&self, request: Request<Body>) -> Response {
        self.app.clone().oneshot(request).await.unwrap()
    }

    async fn get(&self, path: &str) -> Response {
        let request = Request::get(path).header(header::COOKIE, format!("{SESSION_COOKIE}={}", self.cookie));
        self.send(request.body(Body::empty()).unwrap()).await
    }

    async fn get_anon(&self, path: &str) -> Response {
        self.send(Request::get(path).body(Body::empty()).unwrap()).await
    }

    async fn post(&self, path: &str, form: &str) -> Response {
        let request = Request::post(path)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::COOKIE, format!("{SESSION_COOKIE}={}", self.cookie));
        self.send(request.body(Body::from(form.to_string())).unwrap()).await
    }

    async fn post_anon(&self, path: &str, form: &str) -> Response {
        let request = Request::post(path).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        self.send(request.body(Body::from(form.to_string())).unwrap()).await
    }

    fn signed(&self, form: &str) -> String {
        format!("csrf={}&{form}", self.session.csrf)
    }

    fn tracker_calls(&self) -> Vec<Call> {
        self.gateway
            .calls()
            .into_iter()
            .filter(|c| c.path.starts_with("/tracker/"))
            .collect()
    }
}

async fn body(response: Response) -> String {
    let bytes = to_bytes(response.into_body(), 1 << 22).await.unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn location(response: &Response) -> &str {
    response.headers().get(header::LOCATION).unwrap().to_str().unwrap()
}

fn escaped(href: &str) -> String {
    href.replace('/', "&#x2f;")
}

fn encoded(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

fn link_href(page: &str, label: &str) -> String {
    let marker = format!(r#">{label}</a>"#);
    let before = page
        .split(&marker)
        .next()
        .unwrap_or_else(|| panic!("expected link {label}: {page}"));
    before
        .rsplit(r#"href=""#)
        .next()
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .replace("&amp;", "&")
        .replace("&#x2f;", "/")
}

#[tokio::test]
async fn signed_in_and_anonymous_item_detail_with_404_parity_and_markdown() {
    let f = fixture(false).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        let proj = state.tracker.add_project("ASH", "Ashfall", true);
        let pid = proj["id"].as_str().unwrap().to_string();
        state.tracker.projects[0]["repository"] = json!(REPO_ID);
        let area = state.tracker.add_area(&pid, "Lighting");
        let area_id = area["id"].as_str().unwrap().to_string();
        state
            .tracker
            .add_item("ASH", "Night fog pops at ridge", "bug", "in-progress");
        let item = &mut state.tracker.items[0];
        item["body"] = json!("Fog <script>alert(1)</script> [bad](javascript:alert(1)) [rel](docs/guide.md)");
        item["priority"] = json!("p1");
        item["flags"] = json!(["regression"]);
        item["area"] = json!(area_id);
        item["on_behalf_of"] = json!("Elena#3307");
        item["model"] = json!("claude-opus-5");
        item["claimed_by"] = json!(HANDLE);
        item["claimed_for"] = json!(HANDLE);
        item["claim_model"] = json!("claude-opus-5");
        item["claim_expires_at"] = json!("2099-01-01T12:00:00Z");

        let mut c = state.tracker.add_comment(
            "ASH-1",
            "Comment <img src=x onerror=alert(1)> [js](JaVaScRiPt:x) [note](notes/a.md)",
        );
        c["on_behalf_of"] = json!("Elena#3307");
        c["model"] = json!("claude-opus-5");
        *state.tracker.comments.get_mut("ASH-1").unwrap().last_mut().unwrap() = c;

        state.tracker.add_project("SECRET", "Secret", false);
        state.tracker.add_item("SECRET", "Hidden item", "task", "open");
    }

    // Anonymous GET works even when public_client is None.
    let anon_res = f.get_anon("/t/ASH/i/ASH-1").await;
    assert_eq!(anon_res.status(), StatusCode::OK);
    let anon_page = body(anon_res).await;
    assert!(anon_page.contains("Night fog pops at ridge"), "{anon_page}");
    assert!(anon_page.contains("ASH-1"), "{anon_page}");
    assert!(anon_page.contains("Lighting"), "{anon_page}");
    assert!(anon_page.contains("Elena#3307"), "{anon_page}");
    assert!(anon_page.contains("claude-opus-5"), "{anon_page}");
    assert!(anon_page.contains("on behalf of"), "{anon_page}");
    // Safe markdown: HTML escaped, javascript: neutralized, relative link untouched.
    assert!(!anon_page.contains("<script>alert(1)</script>"), "{anon_page}");
    assert!(
        anon_page.contains("&lt;script&gt;alert(1)&lt;/script&gt;"),
        "{anon_page}"
    );
    assert!(!anon_page.contains("<img "), "{anon_page}");
    assert!(anon_page.contains("&lt;img src=x onerror=alert(1)&gt;"), "{anon_page}");
    assert!(!anon_page.contains("javascript:alert(1)"), "{anon_page}");
    assert!(!anon_page.contains("JaVaScRiPt:x"), "{anon_page}");
    assert!(anon_page.contains(r#"href="docs/guide.md""#), "{anon_page}");
    assert!(anon_page.contains(r#"href="notes/a.md""#), "{anon_page}");
    // Q6 & anonymous isolation: no Claim, no Renew lease, no Release, no write forms.
    assert!(!anon_page.contains("Renew lease"), "{anon_page}");
    assert!(!anon_page.contains("Claim for"), "{anon_page}");
    assert!(!anon_page.contains("Release</button>"), "{anon_page}");
    assert!(!anon_page.contains("Save changes"), "{anon_page}");
    let anon_calls = f.tracker_calls();
    assert!(
        anon_calls
            .iter()
            .all(|c| c.path.starts_with("/tracker/public/") && c.bearer.is_none()),
        "{anon_calls:?}"
    );

    // Signed-in GET shows write forms and Release button (still no Claim / Renew).
    let signed_page = body(f.get("/t/ASH/i/ASH-1").await).await;
    assert!(signed_page.contains("Save changes"), "{signed_page}");
    assert!(signed_page.contains("Change state"), "{signed_page}");
    assert!(signed_page.contains("Record decision"), "{signed_page}");
    assert!(signed_page.contains("Release</button>"), "{signed_page}");
    assert!(!signed_page.contains("Renew lease"), "{signed_page}");
    assert!(!signed_page.contains("Claim for"), "{signed_page}");

    // Read-only member hides write forms.
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.projects[0]["actions"] = json!(["read"]);
    }
    let ro_page = body(f.get("/t/ASH/i/ASH-1").await).await;
    assert!(!ro_page.contains("Save changes"), "{ro_page}");
    assert!(!ro_page.contains("Record decision"), "{ro_page}");

    // Private vs missing 404 parity (both project-level and cross-project item mismatch).
    let priv_proj = f.get_anon("/t/SECRET/i/SECRET-1").await;
    let miss_proj = f.get_anon("/t/MISSING/i/MISSING-1").await;
    let priv_cross = f.get_anon("/t/ASH/i/SECRET-1").await;
    let miss_item = f.get_anon("/t/ASH/i/ASH-999").await;
    assert_eq!(priv_proj.status(), StatusCode::NOT_FOUND);
    assert_eq!(miss_proj.status(), StatusCode::NOT_FOUND);
    assert_eq!(priv_cross.status(), StatusCode::NOT_FOUND);
    assert_eq!(miss_item.status(), StatusCode::NOT_FOUND);
    let b1 = body(priv_proj).await;
    let b2 = body(miss_proj).await;
    let b3 = body(priv_cross).await;
    let b4 = body(miss_item).await;
    assert_eq!(b1, b2);
    assert_eq!(b2, b3);
    assert_eq!(b3, b4);
    assert!(!b1.contains("SECRET") && !b1.contains("Hidden item"), "{b1}");
}

#[tokio::test]
async fn empty_priority_area_owner_and_delegate_render_the_dimmed_dash() {
    let f = fixture(false).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", true);
        state.tracker.projects[0]["repository"] = json!(REPO_ID);
        state.tracker.add_item("ASH", "Bare item", "task", "open");
        let item = &mut state.tracker.items[0];
        item["priority"] = json!("");
        item["area"] = json!("");
        item["owner"] = json!("");
        item["claimed_for"] = json!("");
        item["claimed_by"] = json!("");
    }
    let page = body(f.get_anon("/t/ASH/i/ASH-1").await).await;
    for label in ["Priority", "Area", "Owner", "Delegate"] {
        let row = format!(r#"class="dim">{label}</th><td><span class="dim">—</span></td>"#);
        assert!(page.contains(&row), "{label} must be a dimmed dash: {page}");
    }
    assert!(!page.contains("<td>—</td>"), "{page}");
}

#[tokio::test]
async fn history_provenance_deleted_user_operator_system_and_empty_changes() {
    let f = fixture(false).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", true);
        state.tracker.add_item("ASH", "History item", "task", "open");
        state.tracker.add_project("PRIV", "Private", false);
        state.tracker.add_item("PRIV", "Private item", "task", "open");
        state.tracker.history.insert(
            "ASH-1".to_string(),
            vec![
                json!({
                    "version": 1,
                    "actor": HANDLE,
                    "on_behalf_of": "",
                    "model": "",
                    "at": "2026-12-10T10:00:00Z",
                    "reason": "create",
                    "changes": {}
                }),
                json!({
                    "version": 2,
                    "actor": "a deleted user",
                    "on_behalf_of": "a deleted user",
                    "model": "claude-opus-5",
                    "at": "2026-12-10T11:00:00Z",
                    "reason": "set-fields",
                    "changes": { "priority": [null, "p1"] }
                }),
                json!({
                    "version": 3,
                    "actor": "operator",
                    "on_behalf_of": "",
                    "model": "",
                    "at": "2026-12-10T12:00:00Z",
                    "reason": "remap",
                    "changes": { "type": ["bug", "defect"] }
                }),
                json!({
                    "version": 4,
                    "actor": HANDLE,
                    "on_behalf_of": "",
                    "model": "",
                    "at": "2026-12-10T13:00:00Z",
                    "reason": "link",
                    "changes": { "links": [null, [{ "kind": "blocks", "to_kind": "item", "to": "PRIV-1" }]] }
                }),
                json!({
                    "version": 5,
                    "actor": "system",
                    "on_behalf_of": "",
                    "model": "",
                    "at": "2026-12-10T14:00:00Z",
                    "reason": "purge",
                    "changes": {}
                }),
            ],
        );
    }

    let res = f.get_anon("/t/ASH/i/ASH-1").await;
    assert_eq!(res.status(), StatusCode::OK);
    let page = body(res).await;
    assert!(page.contains("created the item"), "{page}");
    assert!(page.contains("a deleted user"), "{page}");
    assert!(page.contains("claude-opus-5"), "{page}");
    assert!(page.contains("operator"), "{page}");
    assert!(page.contains("changed type from bug to defect"), "{page}");
    assert!(page.contains("system"), "{page}");
    assert!(page.contains("purged deleted user reference"), "{page}");
    // Redacted private link row (v4 -> changes: {}) must not leak PRIV-1 or render broken v4 line.
    assert!(!page.contains("PRIV-1"), "{page}");
    assert!(!page.contains("v4 ·"), "{page}");
}

#[tokio::test]
async fn links_render_expected_hrefs_and_anonymous_lore_review_fallback() {
    let f = fixture(false).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", true);
        state.tracker.projects[0]["repository"] = json!(REPO_ID);
        state.tracker.add_project("CORE", "Core", true);
        state.tracker.add_item("ASH", "Main item", "bug", "open");
        state.tracker.add_item("ASH", "Blocker item", "task", "open");
        state.tracker.add_item("CORE", "Target item", "task", "open");
        state
            .tracker
            .add_document("ASH", "f1-plan", "plan", "active", "F1 Plan", "Body");
        state.tracker.links.extend([
            json!({
                "from": "ASH-1", "kind": "blocks", "to_kind": "item", "to": "CORE-1",
                "source": "manual", "source_ref": "", "created_by": HANDLE, "on_behalf_of": "", "model": "", "created_at": "2026-12-10T10:00:00Z"
            }),
            json!({
                "from": "ASH-2", "kind": "blocks", "to_kind": "item", "to": "ASH-1",
                "source": "manual", "source_ref": "", "created_by": HANDLE, "on_behalf_of": "", "model": "", "created_at": "2026-12-10T10:00:00Z"
            }),
            json!({
                "from": "ASH-1", "kind": "part-of", "to_kind": "document", "to": "f1-plan",
                "source": "sync", "source_ref": "", "created_by": HANDLE, "on_behalf_of": "", "model": "", "created_at": "2026-12-10T10:00:00Z"
            }),
            json!({
                "from": "f1-plan", "kind": "addresses", "to_kind": "item", "to": "ASH-1",
                "source": "mention", "source_ref": "", "created_by": HANDLE, "on_behalf_of": "", "model": "", "created_at": "2026-12-10T10:00:00Z"
            }),
            json!({
                "from": "ASH-1", "kind": "implemented-by", "to_kind": "lore-revision", "to": format!("{REPO_ID}:{REV_SIG}"),
                "source": "commit", "source_ref": "", "created_by": HANDLE, "on_behalf_of": "", "model": "", "created_at": "2026-12-10T10:00:00Z"
            }),
            json!({
                "from": "ASH-1", "kind": "implemented-by", "to_kind": "lore-review", "to": MR_ID,
                "source": "review", "source_ref": "", "created_by": HANDLE, "on_behalf_of": "", "model": "", "created_at": "2026-12-10T10:00:00Z"
            }),
            json!({
                "from": "ASH-1", "kind": "originates-from", "to_kind": "git-commit", "to": "9c1d4e7a2b",
                "source": "manual", "source_ref": "", "created_by": HANDLE, "on_behalf_of": "", "model": "", "created_at": "2026-12-10T10:00:00Z"
            }),
        ]);
    }

    let signed_page = body(f.get("/t/ASH/i/ASH-1").await).await;
    assert!(
        signed_page.contains(&format!(r#"href="{}""#, escaped("/t/CORE/i/CORE-1"))),
        "{signed_page}"
    );
    assert!(
        signed_page.contains(&format!(r#"href="{}""#, escaped("/t/ASH/i/ASH-2"))),
        "{signed_page}"
    );
    assert!(signed_page.contains("blocked by"), "{signed_page}");
    assert!(
        signed_page.contains(&format!(r#"href="{}""#, escaped("/t/ASH/docs/f1-plan"))),
        "{signed_page}"
    );
    assert!(signed_page.contains("addressed by"), "{signed_page}");
    // Neither Lore target is readable in this fixture: no id and no link, only the placeholders.
    assert!(
        !signed_page.contains(REV_SIG) && !signed_page.contains(MR_ID),
        "{signed_page}"
    );
    assert!(signed_page.contains("not available to you"), "{signed_page}");
    assert!(signed_page.contains("9c1d4e7a2b"), "{signed_page}");

    // Anonymous: lore-review is the plain-text MR badge with no id (no href to /r/.../mr/...).
    let anon_page = body(f.get_anon("/t/ASH/i/ASH-1").await).await;
    assert!(
        anon_page.contains(r#"<span class="badge plain">MR</span>"#),
        "{anon_page}"
    );
    assert!(!anon_page.contains(MR_ID), "{anon_page}");
    assert!(!anon_page.contains(&escaped(&format!("/mr/{MR_ID}"))), "{anon_page}");

    // Signed-in with unlinked project repository: lore-review also falls back to plain-text MR badge.
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.projects[0]["repository"] = json!("");
    }
    let unlinked_page = body(f.get("/t/ASH/i/ASH-1").await).await;
    assert!(
        unlinked_page.contains(r#"<span class="badge plain">MR</span>"#),
        "{unlinked_page}"
    );
    assert!(
        !unlinked_page.contains(&escaped(&format!("/mr/{MR_ID}"))),
        "{unlinked_page}"
    );
}

#[tokio::test]
async fn lore_links_show_commit_subject_and_merge_request_title_the_caller_reads() {
    const HIDDEN_REPO: &str = "fedcba9876543210fedcba9876543210";
    const BRANCH: &str = "11111111111111111111111111111111";
    let f = fixture(false).await;
    {
        let mut lore = f.gateway.lore.state.lock().unwrap();
        let signature = crate::pages_history::unhex(REV_SIG).unwrap();
        let revision = lore_wire::lore::thin_client::v1::Revision {
            signature: signature.clone().into(),
            commit_message: "fix(portal): commit links show their subject\n\nThe body is not the title.".to_string(),
            number: 7,
            ..Default::default()
        };
        lore.revisions.insert(signature, revision);
    }
    let (shown, hidden) = {
        let mut state = f.gateway.state.lock().unwrap();
        state.reviews.users = vec![(USER_ID.to_string(), HANDLE.to_string())];
        let shown = state
            .reviews
            .add(REPO_ID, BRANCH, BRANCH, "Item links show titles", USER_ID, "open");
        let hidden = state
            .reviews
            .add(HIDDEN_REPO, BRANCH, BRANCH, "Secret review title", USER_ID, "open");
        state.reviews.unreadable.push(HIDDEN_REPO.to_string());
        state.tracker.add_project("ASH", "Ashfall", true);
        state.tracker.projects[0]["repository"] = json!(REPO_ID);
        state.tracker.add_item("ASH", "Main item", "bug", "open");
        let link = |to_kind: &str, to: String| {
            json!({
                "from": "ASH-1", "kind": "implemented-by", "to_kind": to_kind, "to": to,
                "source": "commit", "source_ref": "", "created_by": HANDLE, "on_behalf_of": "", "model": "", "created_at": "2026-12-10T10:00:00Z"
            })
        };
        let (shown, hidden) = (
            shown["id"].as_str().unwrap().to_string(),
            hidden["id"].as_str().unwrap().to_string(),
        );
        state.tracker.links.extend([
            link("lore-revision", format!("{REPO_ID}:{REV_SIG}")),
            link("lore-review", shown.clone()),
            link("lore-review", hidden.clone()),
        ]);
        (shown, hidden)
    };

    let page = body(f.get("/t/ASH/i/ASH-1").await).await;
    // A commit shows its subject, linked to its revision page, with the revision number and short signature beside.
    assert_eq!(
        link_href(&page, "fix(portal): commit links show their subject"),
        format!("/r/{REPO_ID}/rev/{REV_SIG}")
    );
    assert!(page.contains("rev:7 \u{b7} abcdef0"), "{page}");
    assert!(!page.contains("The body is not the title"), "{page}");
    assert!(!page.contains(&format!("{REPO_ID}:{REV_SIG}</")), "{page}");
    // A review shows `!<number> <title>`, linked to its merge request page.
    assert_eq!(
        link_href(&page, "!1 Item links show titles"),
        format!("/r/{REPO_ID}/mr/{shown}")
    );
    // A merge request the caller cannot read shows neither its title nor its id.
    assert!(!page.contains(&hidden), "{page}");
    assert!(!page.contains("Secret review title"), "{page}");
    assert!(
        page.contains("merge request") && page.contains("not available to you"),
        "{page}"
    );

    // Anonymous: the private repository's commit and the merge requests show no title and no id.
    let anon = body(f.get_anon("/t/ASH/i/ASH-1").await).await;
    assert!(
        !anon.contains(REV_SIG) && !anon.contains(&shown) && !anon.contains(&hidden),
        "{anon}"
    );
    assert!(!anon.contains("commit links show their subject"), "{anon}");
    assert!(!anon.contains("Item links show titles"), "{anon}");
}

/// Decision 5: an unresolved Lore link reads "commit" or "merge request" and carries no id anywhere in the HTML.
#[tokio::test]
async fn unresolved_lore_links_show_no_id_for_a_signed_out_viewer_and_a_late_read() {
    let f = fixture(false).await;
    let mr = "6f1c2a9e-0b7d-4c55-9a3e-5d2f8b1c7e44";
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", true);
        state.tracker.projects[0]["repository"] = json!(REPO_ID);
        state.tracker.add_item("ASH", "Main item", "bug", "open");
        let mut added = Vec::new();
        for (to_kind, to) in [
            ("lore-revision", format!("{REPO_ID}:{REV_SIG}")),
            ("lore-review", mr.to_string()),
        ] {
            state.tracker.links.push(json!({
                "from": "ASH-1", "kind": "implemented-by", "to_kind": to_kind, "to": to,
                "source": "commit", "source_ref": "", "created_by": HANDLE, "on_behalf_of": "", "model": "", "created_at": "2026-12-10T10:00:00Z"
            }));
            added.push(json!({ "kind": "implemented-by", "to_kind": to_kind, "to": to }));
        }
        // The History panel names the same links: it prints no id either.
        state.tracker.history.insert(
            "ASH-1".to_string(),
            vec![json!({
                "version": 2, "actor": HANDLE, "on_behalf_of": "", "model": "", "at": "2026-12-10T13:00:00Z",
                "reason": "link", "changes": { "links": [null, added] }
            })],
        );
    }
    // The whole page: links panel, History panel and project head.
    let no_id = |page: &str| {
        assert!(page.contains(">commit<") && page.contains(">merge request<"), "{page}");
        assert!(page.contains("not available to you"), "{page}");
        for id in [REPO_ID, REV_SIG, mr] {
            assert!(!page.contains(id), "{id} reached the page: {page}");
        }
    };

    let anon = body(f.get_anon("/t/ASH/i/ASH-1").await).await;
    assert!(
        anon.contains("linked implemented-by commit; linked implemented-by merge request"),
        "{anon}"
    );
    no_id(&anon);

    // A signed-in reader whose revision read runs past the budget gets the same placeholders.
    {
        let mut lore = f.gateway.lore.state.lock().unwrap();
        let signature = crate::pages_history::unhex(REV_SIG).unwrap();
        let revision = lore_wire::lore::thin_client::v1::Revision {
            signature: signature.clone().into(),
            commit_message: "fix: too late".to_string(),
            number: 3,
            ..Default::default()
        };
        lore.revisions.insert(signature.clone(), revision);
        lore.late_revisions
            .insert(signature, crate::browse_pages::COUNT_BUDGET * 5);
    }
    let late = body(f.get("/t/ASH/i/ASH-1").await).await;
    assert!(!late.contains("fix: too late"), "{late}");
    no_id(&late);
}

#[tokio::test]
async fn comment_link_and_decision_paging_works() {
    let f = fixture(false).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.max_shown = 2;
        let proj = state.tracker.add_project("ASH", "Ashfall", true);
        let pid = proj["id"].as_str().unwrap().to_string();
        state.tracker.add_item("ASH", "Paged item", "bug", "open");
        for i in 1..=4 {
            state.tracker.add_comment("ASH-1", &format!("Comment {i}"));
            state.tracker.links.push(json!({
                "from": "ASH-1", "kind": "mentions", "to_kind": "git-commit", "to": format!("sha-{i}"),
                "source": "manual", "source_ref": "", "created_by": HANDLE, "on_behalf_of": "", "model": "", "created_at": "2026-12-10T10:00:00Z"
            }));
            state.tracker.add_decision(
                &pid,
                json!({
                    "item": "ASH-1",
                    "document": "",
                    "recorded_by": HANDLE,
                    "on_behalf_of": "",
                    "model": "",
                    "decided_by": HANDLE,
                    "what": format!("Decision {i}"),
                    "quote": "",
                }),
            );
        }
    }

    let page1 = body(f.get_anon("/t/ASH/i/ASH-1").await).await;
    assert!(page1.contains("Comment 3") && page1.contains("Comment 4"), "{page1}");
    assert!(!page1.contains("Comment 1"), "{page1}");
    assert!(page1.contains("sha-1") && page1.contains("sha-2"), "{page1}");
    assert!(!page1.contains("sha-3"), "{page1}");
    assert!(page1.contains("Decision 3") && page1.contains("Decision 4"), "{page1}");
    assert!(!page1.contains("Decision 1"), "{page1}");

    let comments_href = link_href(&page1, "Older comments");
    assert!(comments_href.contains("comments_cursor="), "{comments_href}");
    let c_page = body(f.get_anon(&comments_href).await).await;
    assert!(c_page.contains("Comment 1") && c_page.contains("Comment 2"), "{c_page}");

    let links_href = link_href(&page1, "More links");
    assert!(links_href.contains("links_cursor="), "{links_href}");
    let l_page = body(f.get_anon(&links_href).await).await;
    assert!(l_page.contains("sha-3") && l_page.contains("sha-4"), "{l_page}");

    let dec_href = link_href(&page1, "Show all decisions");
    assert!(dec_href.contains("decisions_all=1"), "{dec_href}");
    let d_page = body(f.get_anon(&dec_href).await).await;
    assert!(
        d_page.contains("Decision 1") && d_page.contains("Decision 4"),
        "{d_page}"
    );

    let calls = f.tracker_calls();
    assert!(calls
        .iter()
        .any(|c| c.path == "/tracker/public/items/ASH-1/comments/list"));
    assert!(calls.iter().any(|c| c.path == "/tracker/public/items/ASH-1/links/list"));
    assert!(calls
        .iter()
        .any(|c| c.path == "/tracker/public/projects/ASH/decisions" && c.body["query"] == "item:ASH-1"));
}

#[tokio::test]
async fn mutations_enforce_csrf_surface_400_and_409_with_kept_inputs_and_redirect_303() {
    let f = fixture(true).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", false);
        state.tracker.add_item("ASH", "Original title", "bug", "open");
        state.tracker.add_item("ASH", "Target item", "task", "open");
        let item = &mut state.tracker.items[0];
        item["claimed_by"] = json!(HANDLE);
        item["claimed_for"] = json!(HANDLE);
        item["claim_expires_at"] = json!("2099-01-01T12:00:00Z");
    }

    // Anonymous POST redirects to /login.
    let anon_post = f.post_anon("/t/ASH/i/ASH-1/comment", "body=hi").await;
    assert_eq!(anon_post.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&anon_post), "/login?next=%2Ft%2FASH%2Fi%2FASH-1%2Fcomment");

    // Missing CSRF refused 403 before calling gateway.
    let bad_csrf = f.post("/t/ASH/i/ASH-1/comment", "body=hi").await;
    assert_eq!(bad_csrf.status(), StatusCode::FORBIDDEN);
    assert!(f
        .tracker_calls()
        .iter()
        .all(|c| c.path != "/tracker/items/ASH-1/comment"));

    // 409 stale expected_version on set_fields surfaces conflict banner and preserves form inputs.
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.items[0]["version"] = json!(2);
    }
    let stale_res = f
        .post(
            "/t/ASH/i/ASH-1/fields",
            &f.signed("expected_version=1&title=Kept+Title&body=Kept+Body&item_type=task&priority=p1&flags=urgent&owner=&delegate=&on_behalf_of=&model=gpt-5"),
        )
        .await;
    assert_eq!(stale_res.status(), StatusCode::CONFLICT);
    let stale_page = body(stale_res).await;
    assert!(stale_page.contains("item version changed"), "{stale_page}");
    assert!(stale_page.contains(r#"value="Kept Title""#), "{stale_page}");
    assert!(stale_page.contains(">Kept Body</textarea>"), "{stale_page}");
    assert!(stale_page.contains(r#"value="urgent""#), "{stale_page}");
    assert!(stale_page.contains(r#"value="gpt-5""#), "{stale_page}");

    // 400 refusal on set_state (needs-decision without subject) preserves state selection.
    let bad_state = f
        .post(
            "/t/ASH/i/ASH-1/state",
            &f.signed("expected_version=2&state=needs-decision&subject=&model=opus"),
        )
        .await;
    assert_eq!(bad_state.status(), StatusCode::BAD_REQUEST);
    let bad_state_page = body(bad_state).await;
    assert!(
        bad_state_page.contains("subject is required for needs-decision"),
        "{bad_state_page}"
    );
    assert!(
        bad_state_page.contains(r#"value="needs-decision" selected"#),
        "{bad_state_page}"
    );
    assert!(bad_state_page.contains(r#"value="opus""#), "{bad_state_page}");

    // 400 refusal on comment, decision, link preserves inputs.
    let bad_comment = f
        .post(
            "/t/ASH/i/ASH-1/comment",
            &f.signed(&format!("body=&on_behalf_of={}&model=m1", encoded(HANDLE))),
        )
        .await;
    assert_eq!(bad_comment.status(), StatusCode::BAD_REQUEST);
    let bad_comment_page = body(bad_comment).await;
    assert!(
        bad_comment_page.contains("body must not be empty"),
        "{bad_comment_page}"
    );
    assert!(bad_comment_page.contains(r#"value="m1""#), "{bad_comment_page}");

    let bad_dec = f
        .post("/t/ASH/i/ASH-1/decision", &f.signed("what=&quote=Keep+quote"))
        .await;
    assert_eq!(bad_dec.status(), StatusCode::BAD_REQUEST);
    let bad_dec_page = body(bad_dec).await;
    assert!(bad_dec_page.contains("what must not be empty"), "{bad_dec_page}");
    assert!(bad_dec_page.contains(">Keep quote</textarea>"), "{bad_dec_page}");

    let bad_link = f
        .post("/t/ASH/i/ASH-1/link", &f.signed("kind=blocks&to_kind=item&to=ASH-1"))
        .await;
    assert_eq!(bad_link.status(), StatusCode::BAD_REQUEST);
    let bad_link_page = body(bad_link).await;
    assert!(bad_link_page.contains("cannot link item to itself"), "{bad_link_page}");
    assert!(bad_link_page.contains(r#"value="ASH-1""#), "{bad_link_page}");

    // 403 refusal surfaces server message in Banner with preserved inputs.
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.write_status = Some((StatusCode::FORBIDDEN, "decide action required".to_string()));
    }
    let forb_res = f
        .post(
            "/t/ASH/i/ASH-1/decision",
            &f.signed("what=Keep+decision&quote=Keep+verbatim"),
        )
        .await;
    assert_eq!(forb_res.status(), StatusCode::FORBIDDEN);
    let forb_page = body(forb_res).await;
    assert!(forb_page.contains("decide action required"), "{forb_page}");
    assert!(forb_page.contains(">Keep decision</textarea>"), "{forb_page}");
    assert!(forb_page.contains(">Keep verbatim</textarea>"), "{forb_page}");
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.write_status = None;
    }

    // Happy-path 303 for all mutations:
    // 1. setFields
    let ok_fields = f
        .post(
            "/t/ASH/i/ASH-1/fields",
            &f.signed("expected_version=2&title=Updated+title&body=Updated+body&item_type=bug&priority=&flags=&area=&owner=&delegate="),
        )
        .await;
    assert_eq!(ok_fields.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&ok_fields), "/t/ASH/i/ASH-1");

    // 2. setState -> needs-decision (version is now 3)
    let ok_nd = f
        .post(
            "/t/ASH/i/ASH-1/state",
            &f.signed("expected_version=3&state=needs-decision&subject=Which+fog+density%3F"),
        )
        .await;
    assert_eq!(ok_nd.status(), StatusCode::SEE_OTHER);

    // 3. setState leaving needs-decision with decision fields (version is now 4)
    let ok_close_nd = f
        .post(
            "/t/ASH/i/ASH-1/state",
            &f.signed("expected_version=4&state=in-progress&subject=&what=Keep+0.18&quote=Looks+right"),
        )
        .await;
    assert_eq!(ok_close_nd.status(), StatusCode::SEE_OTHER);

    // 4. comment
    let ok_comment = f.post("/t/ASH/i/ASH-1/comment", &f.signed("body=Looks+good")).await;
    assert_eq!(ok_comment.status(), StatusCode::SEE_OTHER);

    // 5. recordDecision
    let ok_dec = f.post("/t/ASH/i/ASH-1/decision", &f.signed("what=Ship+it")).await;
    assert_eq!(ok_dec.status(), StatusCode::SEE_OTHER);

    // 6. link & unlink
    let ok_link = f
        .post("/t/ASH/i/ASH-1/link", &f.signed("kind=blocks&to_kind=item&to=ASH-2"))
        .await;
    assert_eq!(ok_link.status(), StatusCode::SEE_OTHER);
    let ok_unlink = f
        .post("/t/ASH/i/ASH-1/unlink", &f.signed("kind=blocks&to_kind=item&to=ASH-2"))
        .await;
    assert_eq!(ok_unlink.status(), StatusCode::SEE_OTHER);

    // 7. unclaim
    let ok_unclaim = f.post("/t/ASH/i/ASH-1/unclaim", &f.signed("")).await;
    assert_eq!(ok_unclaim.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&ok_unclaim), "/t/ASH/i/ASH-1");

    let item_after = f.gateway.state.lock().unwrap().tracker.items[0].clone();
    assert_eq!(item_after["title"], json!("Updated title"));
    assert_eq!(item_after["state"], json!("open"));
    assert_eq!(item_after["claimed_by"], json!(""));
}

fn step_event(id: i64, command: &str, state: &str, at: &str, extensions: serde_json::Value) -> serde_json::Value {
    json!({
        "id": id, "item": "ASH-1", "command": command, "exit_code": 0, "state": state,
        "detail": { "branch": "swg-12", "n": id },
        "extensions": extensions,
        "recorded_by": "implementer #6669", "on_behalf_of": "", "model": "sonnet", "at": at,
    })
}

#[tokio::test]
async fn step_log_lists_events_newest_first_with_extensions_under_the_submit_row_before_history() {
    let f = fixture(false).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", true);
        state.tracker.add_item("ASH", "Task item", "task", "open");
        state.tracker.step_events.insert(
            "ASH-1".to_string(),
            vec![
                step_event(1, "start", "in-progress", "2026-12-10T10:00:00Z", json!([])),
                step_event(
                    2,
                    "submit",
                    "waiting-for-review",
                    "2026-12-10T11:00:00Z",
                    json!([{ "kind": "path", "value": "render/fog.glsl", "why": "shared fog constant" }]),
                ),
                step_event(3, "finish", "merged", "2026-12-10T12:00:00Z", json!([])),
            ],
        );
    }
    let page = body(f.get("/t/ASH/i/ASH-1").await).await;
    let (finish, submit, start) = (
        page.find(">finish<").expect(&page),
        page.find(">submit<").expect(&page),
        page.find(">start<").expect(&page),
    );
    assert!(finish < submit && submit < start, "newest first: {page}");
    let ext = page.find(&escaped("render/fog.glsl")).expect(&page);
    assert!(
        submit < ext && ext < start,
        "the extension is listed under its submit row: {page}"
    );
    assert!(
        page.contains("shared fog constant") && page.contains("waiting-for-review"),
        "{page}"
    );
    assert!(
        page.contains("implementer #6669") && page.contains(">sonnet<"),
        "{page}"
    );
    assert!(
        page.contains("&quot;branch&quot;: &quot;swg-12&quot;"),
        "the detail JSON is shown: {page}"
    );
    assert!(
        page.find("Step log").unwrap() < page.find(">History<").unwrap(),
        "the panel sits before History: {page}"
    );
    let calls = f.tracker_calls();
    assert!(
        calls.iter().any(|c| c.path == "/tracker/items/ASH-1/step-events/list"),
        "{calls:?}"
    );
}

#[tokio::test]
async fn step_log_pages_older_events_by_cursor() {
    let f = fixture(false).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", true);
        state.tracker.add_item("ASH", "Task item", "task", "open");
        let events = (1..=52)
            .map(|i| step_event(i, "status", &format!("state-{i:02}"), "2026-12-10T10:00:00Z", json!([])))
            .collect();
        state.tracker.step_events.insert("ASH-1".to_string(), events);
    }
    let first = body(f.get("/t/ASH/i/ASH-1").await).await;
    assert!(first.contains("state-52") && first.contains("state-03"), "{first}");
    assert!(!first.contains("state-02") && !first.contains("state-01"), "{first}");
    assert!(!first.contains("Newer step log"), "{first}");
    let older = link_href(&first, "Older step log");
    assert!(older.contains("steps_cursor="), "{older}");
    let second = body(f.get(&older).await).await;
    assert!(second.contains("state-02") && second.contains("state-01"), "{second}");
    assert!(!second.contains("state-52"), "{second}");
    assert!(!second.contains("Older step log"), "{second}");
    let newer = link_href(&second, "Newer step log");
    assert!(!newer.contains("steps_cursor="), "back on the first page: {newer}");
}

#[tokio::test]
async fn a_task_without_events_and_a_visitor_show_no_step_log_panel() {
    let f = fixture(false).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", true);
        state.tracker.add_item("ASH", "Plain item", "task", "open");
        state.tracker.add_item("ASH", "Logged item", "task", "open");
        state.tracker.step_events.insert(
            "ASH-2".to_string(),
            vec![step_event(1, "start", "in-progress", "2026-12-10T10:00:00Z", json!([]))],
        );
    }
    let plain = body(f.get("/t/ASH/i/ASH-1").await).await;
    assert!(!plain.contains("Step log"), "{plain}");
    assert!(plain.contains(">History<"), "{plain}");
    assert!(
        !plain.contains("could not be read"),
        "no events is an answer, not a miss: {plain}"
    );

    let visitor = body(f.get_anon("/t/ASH/i/ASH-2").await).await;
    assert!(!visitor.contains("Step log"), "{visitor}");
    assert!(!visitor.contains("could not be read"), "{visitor}");
    assert!(
        f.tracker_calls()
            .iter()
            .all(|c| c.path != "/tracker/items/ASH-2/step-events/list"),
        "a visitor makes no step log call"
    );
}

#[tokio::test]
async fn a_failed_step_log_read_leaves_the_panel_out_and_marks_the_page_partial() {
    let f = fixture(false).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", true);
        state.tracker.add_item("ASH", "Logged item", "task", "open");
        state.tracker.step_events.insert(
            "ASH-1".to_string(),
            vec![step_event(1, "start", "in-progress", "2026-12-10T10:00:00Z", json!([]))],
        );
        state.tracker.status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
        state.tracker.status_when = Some(|path, _| path.ends_with("/step-events/list"));
    }
    let res = f.get("/t/ASH/i/ASH-1").await;
    assert_eq!(res.status(), StatusCode::OK);
    let page = body(res).await;
    assert!(!page.contains("Step log"), "{page}");
    assert!(
        page.contains("Some of this page could not be read"),
        "a failed read shows the stale banner: {page}"
    );
    assert!(page.contains("Logged item"), "the rest of the page renders: {page}");
}
