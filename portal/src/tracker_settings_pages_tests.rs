//! End-to-end tests for `/t/{key}/settings` and its admin mutations, and the same under the project's repository
//! (`/r/{id}/settings/tracker`).

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{to_bytes, Body};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{header, Request, StatusCode};
use axum::response::Response;
use axum::Router;
use lore_wire::lore::model::v1::{Branch, Repository};
use serde_json::json;
use tonic::codegen::Bytes;
use tower::ServiceExt as _;

use crate::auth::Timeouts;
use crate::config;
use crate::fake_gateway::{Call, FakeGateway};
use crate::fake_issuer::{FakeIssuer, HANDLE, USER_ID};
use crate::lore::fake_lore::FakeLore;
use crate::session::{random_token, Login, Session, SESSION_COOKIE};
use crate::{router, Portal};

const REPO_ID: &str = "0123456789abcdef0123456789abcdef";

struct Fixture {
    app: Router,
    cookie: String,
    session: Arc<Session>,
    gateway: FakeGateway,
    _issuer: FakeIssuer,
}

async fn fixture(with_repo: bool) -> Fixture {
    let issuer = FakeIssuer::start().await;
    let fake_lore = FakeLore::default();
    if with_repo {
        let id: Vec<u8> = (0..16)
            .map(|i| u8::from_str_radix(&REPO_ID[i * 2..i * 2 + 2], 16).unwrap())
            .collect();
        let repo = Repository {
            id: Bytes::from(id),
            name: "ashfall-game".to_string(),
            default_branch_name: "main".to_string(),
            ..Default::default()
        };
        let main = Branch {
            id: Bytes::from_static(b"main-id"),
            name: "main".to_string(),
            ..Default::default()
        };
        let mut state = fake_lore.state.lock().unwrap();
        state.repositories = vec![repo];
        state.branches = vec![main];
    }
    let lore_addr = fake_lore.serve(None).await;
    let gateway = FakeGateway::over(&fake_lore);
    {
        let mut state = gateway.state.lock().unwrap();
        state.tracker.caller_id = USER_ID.to_string();
        state.tracker.caller_handle = HANDLE.to_string();
        state.tracker.users = vec![
            (USER_ID.to_string(), HANDLE.to_string()),
            ("user-bob".to_string(), "Bob#5678".to_string()),
        ];
    }
    let gateway_addr = gateway.serve().await;
    let mut vars = crate::tests::complete();
    vars.insert(config::ISSUER, issuer.issuer.to_string());
    vars.insert(config::LORE_GRPC_URL, format!("http://{lore_addr}"));
    vars.insert(config::GATEWAY_URL, format!("http://{gateway_addr}"));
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

#[tokio::test]
async fn settings_requires_session_and_admin_action_and_404s_unknown() {
    let f = fixture(false).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", true);
        state.tracker.add_project("PRIV", "Private", false);
    }

    // Anonymous GET and POST redirect to /login.
    let anon_get = f.get_anon("/t/ASH/settings").await;
    assert_eq!(anon_get.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&anon_get), "/login?next=%2Ft%2FASH%2Fsettings");

    let anon_post = f
        .post_anon("/t/ASH/settings/visibility", "visibility=private&shown_public=true")
        .await;
    assert_eq!(anon_post.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&anon_post), "/login?next=%2Ft%2FASH%2Fsettings%2Fvisibility");

    // Unknown project returns 404.
    let missing = f.get("/t/NOPE/settings").await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);

    // Signed-in non-admin receives 403 Forbidden page.
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.projects[0]["actions"] = json!(["read", "write"]);
    }
    let non_admin = f.get("/t/ASH/settings").await;
    assert_eq!(non_admin.status(), StatusCode::FORBIDDEN);
    let non_admin_page = body(non_admin).await;
    assert!(non_admin_page.contains("Forbidden"), "{non_admin_page}");
    assert!(non_admin_page.contains("admin action"), "{non_admin_page}");

    // Signed-in admin renders settings with active Settings tab and no inline script.
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.projects[0]["actions"] = json!(["read", "write", "decide", "admin"]);
    }
    let ok = f.get("/t/ASH/settings").await;
    assert_eq!(ok.status(), StatusCode::OK);
    let page = body(ok).await;
    assert!(page.contains("ASH settings"), "{page}");
    assert!(
        page.contains(&format!(r#"class="tab on" href="{}""#, escaped("/t/ASH/settings"))),
        "{page}"
    );
    assert!(!page.contains("<script>"), "CSP forbids inline script: {page}");
    assert!(!page.contains("onclick="), "CSP forbids event handlers: {page}");
}

#[tokio::test]
async fn csrf_refusal_blocks_every_settings_post_before_gateway() {
    let f = fixture(false).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", false);
    }

    let endpoints = [
        ("/t/ASH/settings/visibility", "visibility=public&shown_public=false"),
        (
            "/t/ASH/settings/repository",
            &format!("repository={REPO_ID}&shown_repository="),
        ),
        ("/t/ASH/settings/members", "handle=Bob%235678&role=contributor"),
        (
            "/t/ASH/settings/members/change",
            "user=user-bob&role=maintainer&shown_role=contributor",
        ),
        ("/t/ASH/settings/members/remove", "user=user-bob&shown_role=contributor"),
        ("/t/ASH/settings/areas", "name=Audio"),
        ("/t/ASH/settings/areas/rename", "area=area-1&name=Sound"),
        ("/t/ASH/settings/areas/archive", "area=area-1"),
        ("/t/ASH/settings/areas/paths", "area=area-1&patterns=audio%2F"),
        ("/t/ASH/settings/scope", "mode=enforce&from_mode=warn"),
        ("/t/ASH/settings/delete", "confirm_key=ASH"),
    ];

    for (path, payload) in endpoints {
        let missing_csrf = f.post(path, payload).await;
        assert_eq!(missing_csrf.status(), StatusCode::FORBIDDEN, "{path}");

        let wrong_csrf = f.post(path, &format!("csrf=wrong-token&{payload}")).await;
        assert_eq!(wrong_csrf.status(), StatusCode::FORBIDDEN, "{path}");
    }

    assert!(
        f.tracker_calls().is_empty(),
        "CSRF refusal must precede any tracker gateway call: {:?}",
        f.tracker_calls()
    );
}

#[tokio::test]
async fn visibility_and_repository_link_unlink_handle_cas_conflicts_and_refusals() {
    let f = fixture(true).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", false);
        state.tracker.add_project("OTHER", "Other", false);
        state.tracker.projects[1]["repository"] = json!("ffffffffffffffffffffffffffffffff");
    }

    // Initial GET shows Private and Unlinked, plus datalist choice from FakeLore.
    let page = body(f.get("/t/ASH/settings").await).await;
    assert!(page.contains(r#"name="shown_public" value="false""#), "{page}");
    assert!(page.contains(r#"value="private" checked"#), "{page}");
    assert!(page.contains("Unlinked"), "{page}");
    assert!(
        page.contains(&format!(r#"<option value="{REPO_ID}">ashfall-game</option>"#)),
        "{page}"
    );

    // Stale shown_public -> 409 conflict banner preserving selected radio.
    let stale_vis = f
        .post(
            "/t/ASH/settings/visibility",
            &f.signed("visibility=private&shown_public=true"),
        )
        .await;
    assert_eq!(stale_vis.status(), StatusCode::CONFLICT);
    let stale_vis_page = body(stale_vis).await;
    assert!(
        stale_vis_page.contains("project visibility changed"),
        "{stale_vis_page}"
    );
    assert!(
        stale_vis_page.contains(r#"value="private" checked"#),
        "{stale_vis_page}"
    );

    // Happy-path visibility toggle -> 303 to /t/ASH/settings.
    let vis_ok = f
        .post(
            "/t/ASH/settings/visibility",
            &f.signed("visibility=public&shown_public=false"),
        )
        .await;
    assert_eq!(vis_ok.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&vis_ok), "/t/ASH/settings");

    let after_vis = body(f.get("/t/ASH/settings").await).await;
    assert!(after_vis.contains(r#"name="shown_public" value="true""#), "{after_vis}");
    assert!(after_vis.contains(r#"value="public" checked"#), "{after_vis}");

    // Invalid repository format -> 400 banner preserving typed input.
    let bad_repo = f
        .post(
            "/t/ASH/settings/repository",
            &f.signed("repository=not-hex&shown_repository="),
        )
        .await;
    assert_eq!(bad_repo.status(), StatusCode::BAD_REQUEST);
    let bad_repo_page = body(bad_repo).await;
    assert!(
        bad_repo_page.contains("repository must be 32 lowercase hex characters"),
        "{bad_repo_page}"
    );
    assert!(bad_repo_page.contains(r#"value="not-hex""#), "{bad_repo_page}");

    // Repo already linked to another project -> 409 banner preserving input.
    let taken_repo = f
        .post(
            "/t/ASH/settings/repository",
            &f.signed("repository=ffffffffffffffffffffffffffffffff&shown_repository="),
        )
        .await;
    assert_eq!(taken_repo.status(), StatusCode::CONFLICT);
    let taken_page = body(taken_repo).await;
    assert!(taken_page.contains("already linked to another project"), "{taken_page}");
    assert!(
        taken_page.contains(r#"value="ffffffffffffffffffffffffffffffff""#),
        "{taken_page}"
    );

    // Happy-path repository link -> 303 to /t/ASH/settings.
    let link_ok = f
        .post(
            "/t/ASH/settings/repository",
            &f.signed(&format!("repository={REPO_ID}&shown_repository=")),
        )
        .await;
    assert_eq!(link_ok.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&link_ok), "/t/ASH/settings");

    let linked_page = body(f.get("/t/ASH/settings").await).await;
    assert!(linked_page.contains("Linked"), "{linked_page}");
    assert!(
        linked_page.contains(&format!(
            r#"<a href="{}">ashfall-game</a>"#,
            escaped(&format!("/r/{REPO_ID}"))
        )),
        "{linked_page}"
    );
    assert!(
        linked_page.contains(&format!(r#"name="shown_repository" value="{REPO_ID}""#)),
        "{linked_page}"
    );

    // Stale shown_repository -> 409 conflict banner preserving input.
    let stale_repo = f
        .post(
            "/t/ASH/settings/repository",
            &f.signed("repository=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa&shown_repository="),
        )
        .await;
    assert_eq!(stale_repo.status(), StatusCode::CONFLICT);
    let stale_repo_page = body(stale_repo).await;
    assert!(
        stale_repo_page.contains("project repository changed"),
        "{stale_repo_page}"
    );
    assert!(
        stale_repo_page.contains(r#"value="aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa""#),
        "{stale_repo_page}"
    );

    // 403 refusal from tracker (e.g. caller not admin/owner on target Lore repo) -> 403 inline banner preserving input.
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.write_status = Some((
            StatusCode::FORBIDDEN,
            "must hold admin or owner on repository".to_string(),
        ));
    }
    let repo_forb = f
        .post(
            "/t/ASH/settings/repository",
            &f.signed(&format!(
                "repository=bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb&shown_repository={REPO_ID}"
            )),
        )
        .await;
    assert_eq!(repo_forb.status(), StatusCode::FORBIDDEN);
    let repo_forb_page = body(repo_forb).await;
    assert!(
        repo_forb_page.contains("must hold admin or owner on repository"),
        "{repo_forb_page}"
    );
    assert!(
        repo_forb_page.contains(r#"value="bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb""#),
        "{repo_forb_page}"
    );
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.write_status = None;
    }

    // Happy-path repository unlink -> 303 to /t/ASH/settings.
    let unlink_ok = f
        .post(
            "/t/ASH/settings/repository",
            &f.signed(&format!("repository=&shown_repository={REPO_ID}")),
        )
        .await;
    assert_eq!(unlink_ok.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&unlink_ok), "/t/ASH/settings");
    assert!(body(f.get("/t/ASH/settings").await).await.contains("Unlinked"));
}

#[tokio::test]
async fn members_add_change_remove_last_admin_refusal_and_cas_conflict() {
    let f = fixture(false).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", false);
    }

    // Last-admin removal refusal -> 409 banner.
    let last_remove = f
        .post(
            "/t/ASH/settings/members/remove",
            &f.signed(&format!("user={USER_ID}&shown_role=admin")),
        )
        .await;
    assert_eq!(last_remove.status(), StatusCode::CONFLICT);
    let last_remove_page = body(last_remove).await;
    assert!(last_remove_page.contains("last admin"), "{last_remove_page}");

    // Last-admin demotion refusal -> 409 banner.
    let last_demote = f
        .post(
            "/t/ASH/settings/members/change",
            &f.signed(&format!("user={USER_ID}&role=viewer&shown_role=admin")),
        )
        .await;
    assert_eq!(last_demote.status(), StatusCode::CONFLICT);
    assert!(body(last_demote).await.contains("last admin"));

    // Add unknown handle -> 400 banner preserving handle & role.
    let unknown = f
        .post(
            "/t/ASH/settings/members",
            &f.signed(&format!("handle={}&role=maintainer", encoded("Ghost#9999"))),
        )
        .await;
    assert_eq!(unknown.status(), StatusCode::BAD_REQUEST);
    let unknown_page = body(unknown).await;
    assert!(unknown_page.contains("no user has that handle"), "{unknown_page}");
    assert!(unknown_page.contains(r#"value="Ghost#9999""#), "{unknown_page}");
    assert!(
        unknown_page.contains(r#"value="maintainer" selected"#),
        "{unknown_page}"
    );

    // Add Bob#5678 -> 303 to /t/ASH/settings.
    let add_ok = f
        .post(
            "/t/ASH/settings/members",
            &f.signed(&format!("handle={}&role=contributor", encoded("Bob#5678"))),
        )
        .await;
    assert_eq!(add_ok.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&add_ok), "/t/ASH/settings");

    let with_bob = body(f.get("/t/ASH/settings").await).await;
    assert!(with_bob.contains("Bob#5678"), "{with_bob}");

    // Stale shown_role on changeMember -> 409 banner.
    let stale_role = f
        .post(
            "/t/ASH/settings/members/change",
            &f.signed("user=user-bob&role=maintainer&shown_role=viewer"),
        )
        .await;
    assert_eq!(stale_role.status(), StatusCode::CONFLICT);
    assert!(body(stale_role).await.contains("member role changed"));

    // Change Bob's role contributor -> maintainer -> 303.
    let change_ok = f
        .post(
            "/t/ASH/settings/members/change",
            &f.signed("user=user-bob&role=maintainer&shown_role=contributor"),
        )
        .await;
    assert_eq!(change_ok.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&change_ok), "/t/ASH/settings");

    // Remove Bob -> 303.
    let remove_ok = f
        .post(
            "/t/ASH/settings/members/remove",
            &f.signed("user=user-bob&shown_role=maintainer"),
        )
        .await;
    assert_eq!(remove_ok.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&remove_ok), "/t/ASH/settings");

    let after_remove = body(f.get("/t/ASH/settings").await).await;
    assert!(!after_remove.contains("Bob#5678"), "{after_remove}");
}

#[tokio::test]
async fn areas_add_rename_archive_and_project_delete_flow() {
    let f = fixture(false).await;
    let existing_area_id = {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", false);
        let a = state.tracker.add_area("ASH", "Audio");
        a["id"].as_str().unwrap().to_string()
    };

    // Add area happy path -> 303.
    let add_area_ok = f.post("/t/ASH/settings/areas", &f.signed("name=Lighting")).await;
    assert_eq!(add_area_ok.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&add_area_ok), "/t/ASH/settings");

    // Duplicate area add -> 400 banner preserving input.
    let dup_area = f.post("/t/ASH/settings/areas", &f.signed("name=Audio")).await;
    assert_eq!(dup_area.status(), StatusCode::BAD_REQUEST);
    let dup_page = body(dup_area).await;
    assert!(dup_page.contains("area already exists"), "{dup_page}");
    assert!(dup_page.contains(r#"value="Audio""#), "{dup_page}");

    // Duplicate area rename -> 400 banner preserving draft name on that row.
    let dup_rename = f
        .post(
            "/t/ASH/settings/areas/rename",
            &f.signed(&format!("area={existing_area_id}&name=Lighting")),
        )
        .await;
    assert_eq!(dup_rename.status(), StatusCode::BAD_REQUEST);
    let dup_rename_page = body(dup_rename).await;
    assert!(dup_rename_page.contains("area already exists"), "{dup_rename_page}");
    assert!(dup_rename_page.contains(r#"value="Lighting""#), "{dup_rename_page}");

    // Happy-path area rename -> 303.
    let rename_ok = f
        .post(
            "/t/ASH/settings/areas/rename",
            &f.signed(&format!("area={existing_area_id}&name=Sound")),
        )
        .await;
    assert_eq!(rename_ok.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&rename_ok), "/t/ASH/settings");
    assert!(body(f.get("/t/ASH/settings").await).await.contains("Sound"));

    // Happy-path area archive -> 303, archived row shows archived badge without rename/archive form.
    let archive_ok = f
        .post(
            "/t/ASH/settings/areas/archive",
            &f.signed(&format!("area={existing_area_id}")),
        )
        .await;
    assert_eq!(archive_ok.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&archive_ok), "/t/ASH/settings");
    let after_archive = body(f.get("/t/ASH/settings").await).await;
    assert!(
        after_archive.contains(r#"<span class="badge plain">archived</span>"#),
        "{after_archive}"
    );
    assert!(
        !after_archive.contains(&format!(r#"value="{existing_area_id}""#)),
        "{after_archive}"
    );

    // Delete with mismatched confirm_key -> 400 banner preserving confirm_key.
    let bad_delete = f.post("/t/ASH/settings/delete", &f.signed("confirm_key=WRONG")).await;
    assert_eq!(bad_delete.status(), StatusCode::BAD_REQUEST);
    let bad_delete_page = body(bad_delete).await;
    assert!(
        bad_delete_page.contains("confirm_key does not match project key"),
        "{bad_delete_page}"
    );
    assert!(bad_delete_page.contains(r#"value="WRONG""#), "{bad_delete_page}");

    // Happy-path delete -> 303 to /tracker, and settings now 404s.
    let del_ok = f.post("/t/ASH/settings/delete", &f.signed("confirm_key=ASH")).await;
    assert_eq!(del_ok.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&del_ok), "/tracker");

    let gone = f.get("/t/ASH/settings").await;
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn area_paths_and_scope_mode_round_trip_and_a_stale_mode_shows_the_conflict() {
    let f = fixture(false).await;
    let area_id = {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", false);
        let id = state.tracker.add_area("ASH", "Audio")["id"]
            .as_str()
            .unwrap()
            .to_string();
        state.tracker.add_area("ASH", "Old");
        id
    };

    // The admin sees both forms with the CSRF field; the unset mode is the default, warn.
    let page = body(f.get("/t/ASH/settings").await).await;
    assert!(
        page.contains(r#"action="&#x2f;t&#x2f;ASH&#x2f;settings/areas/paths""#),
        "{page}"
    );
    assert!(
        page.contains(r#"action="&#x2f;t&#x2f;ASH&#x2f;settings/scope""#),
        "{page}"
    );
    assert!(page.contains(r#"name="from_mode" value="warn""#), "{page}");
    assert!(page.contains(r#"value="warn" checked"#), "{page}");
    assert!(page.contains("no patterns"), "{page}");
    let csrf_fields = page
        .matches(&format!(r#"name="csrf" value="{}""#, f.session.csrf))
        .count();
    assert!(csrf_fields >= 4, "{csrf_fields}: {page}");

    // A refused save keeps the textarea and names the reason; nothing is stored.
    let refused = f
        .post(
            "/t/ASH/settings/areas/paths",
            &f.signed(&format!("area={area_id}&patterns={}", encoded("audio\\x\n**/*.wav"))),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    let refused = body(refused).await;
    assert!(refused.contains("a backslash; paths are"), "{refused}");
    assert!(refused.contains("audio\\x"), "{refused}");
    let unchanged = body(f.get("/t/ASH/settings").await).await;
    assert!(unchanged.contains("no patterns"), "{unchanged}");

    // A save round-trips: blank lines dropped, order kept, the count shown.
    let saved = f
        .post(
            "/t/ASH/settings/areas/paths",
            &f.signed(&format!(
                "area={area_id}&patterns={}",
                encoded("audio/\r\n\r\n **/*.wav ")
            )),
        )
        .await;
    assert_eq!(saved.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&saved), "/t/ASH/settings");
    let page = body(f.get("/t/ASH/settings").await).await;
    assert!(page.contains(">audio&#x2f;\n**&#x2f;*.wav</textarea>"), "{page}");
    assert!(page.contains("2 patterns"), "{page}");
    let sent = f
        .tracker_calls()
        .into_iter()
        .filter(|c| c.path.ends_with("/areas/paths"))
        .count();
    assert_eq!(sent, 2);

    // Clearing the textarea clears the patterns.
    let cleared = f
        .post(
            "/t/ASH/settings/areas/paths",
            &f.signed(&format!("area={area_id}&patterns=")),
        )
        .await;
    assert_eq!(cleared.status(), StatusCode::SEE_OTHER);
    assert!(body(f.get("/t/ASH/settings").await).await.contains("no patterns"));

    // The mode round-trips; the same mode is refused.
    let saved = f
        .post("/t/ASH/settings/scope", &f.signed("mode=enforce&from_mode=warn"))
        .await;
    assert_eq!(saved.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&saved), "/t/ASH/settings");
    let page = body(f.get("/t/ASH/settings").await).await;
    assert!(page.contains(r#"name="from_mode" value="enforce""#), "{page}");
    assert!(page.contains(r#"value="enforce" checked"#), "{page}");
    let same = f
        .post("/t/ASH/settings/scope", &f.signed("mode=enforce&from_mode=enforce"))
        .await;
    assert_eq!(same.status(), StatusCode::BAD_REQUEST);

    // A form that showed warn is stale now: 409 naming the stored mode, the chosen radio kept, nothing written.
    let stale = f
        .post("/t/ASH/settings/scope", &f.signed("mode=off&from_mode=warn"))
        .await;
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    let stale = body(stale).await;
    assert!(stale.contains("from_mode: the project is enforce"), "{stale}");
    assert!(stale.contains(r#"value="off" checked"#), "{stale}");
    assert!(stale.contains(r#"name="from_mode" value="enforce""#), "{stale}");

    // An area the project lacks, and an archived one, are refused.
    let missing = f
        .post("/t/ASH/settings/areas/paths", &f.signed("area=nope&patterns=a%2F"))
        .await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    assert!(body(missing).await.contains("That area was not found."));
    let old_id = {
        let state = f.gateway.state.lock().unwrap();
        let id = state
            .tracker
            .areas
            .values()
            .flatten()
            .find(|a| a["name"] == "Old")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        id
    };
    assert_eq!(
        f.post("/t/ASH/settings/areas/archive", &f.signed(&format!("area={old_id}")))
            .await
            .status(),
        StatusCode::SEE_OTHER
    );
    let archived = f
        .post(
            "/t/ASH/settings/areas/paths",
            &f.signed(&format!("area={old_id}&patterns=a%2F")),
        )
        .await;
    assert_eq!(archived.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_failed_step_scope_read_shows_unavailable_and_no_paths_or_mode_form() {
    let f = fixture(false).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", false);
        let id = state.tracker.add_area("ASH", "Audio")["id"]
            .as_str()
            .unwrap()
            .to_string();
        state
            .tracker
            .area_paths
            .insert(id, vec!["audio/".to_string(), "**/*.wav".to_string()]);
        state.tracker.status = Some((StatusCode::INTERNAL_SERVER_ERROR, "boom".to_string()));
        state.tracker.status_when = Some(|path, _| path.ends_with("/scope"));
    }
    let page = f.get("/t/ASH/settings").await;
    assert_eq!(page.status(), StatusCode::OK);
    let page = body(page).await;
    assert!(page.contains("Audio"), "the areas still render: {page}");
    assert!(page.contains("unavailable"), "{page}");
    for needle in [
        "Save paths",
        "Save scope mode",
        "areas/paths",
        "settings/scope",
        "from_mode",
        "no patterns",
    ] {
        assert!(!page.contains(needle), "{needle}: {page}");
    }

    // Once the read answers, the stored patterns are shown again.
    f.gateway.state.lock().unwrap().tracker.status = None;
    let page = body(f.get("/t/ASH/settings").await).await;
    assert!(
        page.contains("2 patterns") && page.contains("Save paths") && page.contains("Save scope mode"),
        "{page}"
    );
}

#[tokio::test]
async fn the_fake_refuses_a_drive_letter_and_a_control_character_with_the_index() {
    let f = fixture(false).await;
    let area_id = {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", false);
        state.tracker.add_area("ASH", "Audio")["id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let drive = f
        .post(
            "/t/ASH/settings/areas/paths",
            &f.signed(&format!("area={area_id}&patterns={}", encoded("ok/\nC:foo"))),
        )
        .await;
    assert_eq!(drive.status(), StatusCode::BAD_REQUEST);
    assert!(body(drive).await.contains("patterns[1]: a repository-relative path"));
    let control = f
        .post(
            "/t/ASH/settings/areas/paths",
            &f.signed(&format!("area={area_id}&patterns=a%07b")),
        )
        .await;
    assert_eq!(control.status(), StatusCode::BAD_REQUEST);
    assert!(body(control).await.contains("patterns[0]: a control character"));
}

#[tokio::test]
async fn a_non_admin_sees_no_paths_or_scope_forms_and_cannot_post_them() {
    let f = fixture(false).await;
    let area_id = {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", false);
        state.tracker.projects[0]["actions"] = json!(["read", "write", "decide"]);
        state.tracker.add_area("ASH", "Audio")["id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let page = f.get("/t/ASH/settings").await;
    assert_eq!(page.status(), StatusCode::FORBIDDEN);
    let page = body(page).await;
    for needle in ["Save paths", "Save scope mode", "areas/paths", "settings/scope"] {
        assert!(!page.contains(needle), "{needle}: {page}");
    }
    let paths = f
        .post(
            "/t/ASH/settings/areas/paths",
            &f.signed(&format!("area={area_id}&patterns=a%2F")),
        )
        .await;
    assert_eq!(paths.status(), StatusCode::FORBIDDEN);
    let mode = f
        .post("/t/ASH/settings/scope", &f.signed("mode=off&from_mode=warn"))
        .await;
    assert_eq!(mode.status(), StatusCode::FORBIDDEN);
    let state = f.gateway.state.lock().unwrap();
    assert!(state.tracker.area_paths.is_empty() && state.tracker.scope_modes.is_empty());
}

#[tokio::test]
async fn tracker_settings_under_the_repository_need_tracker_admin_and_stay_under_the_repository() {
    let f = fixture(true).await;
    let settings_url = format!("/r/{REPO_ID}/settings/tracker");

    // Anonymous visitors sign in; a repository with no project has no tracker settings.
    let anon = f.get_anon(&settings_url).await;
    assert_eq!(anon.status(), StatusCode::SEE_OTHER);
    assert!(location(&anon).starts_with("/login?next="), "{}", location(&anon));
    assert_eq!(f.get(&settings_url).await.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        f.post(&format!("{settings_url}/areas"), &f.signed("name=Audio"))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );

    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", false);
        state.tracker.projects[0]["repository"] = json!(REPO_ID);
        state.tracker.projects[0]["actions"] = json!(["read", "write", "decide"]);
    }

    // Without tracker admin: the Forbidden page, for the page and its writes.
    let non_admin = f.get(&settings_url).await;
    assert_eq!(non_admin.status(), StatusCode::FORBIDDEN);
    assert!(body(non_admin).await.contains("admin action"));
    let refused = f.post(&format!("{settings_url}/areas"), &f.signed("name=Audio")).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);

    f.gateway.state.lock().unwrap().tracker.projects[0]["actions"] = json!(["read", "write", "decide", "admin"]);

    // With tracker admin: the repository chrome and every form posting under the repository.
    let page = f.get(&settings_url).await;
    assert_eq!(page.status(), StatusCode::OK);
    let page = body(page).await;
    let base = escaped(&settings_url);
    assert!(page.contains("ashfall-game"), "{page}");
    for action in ["members", "areas", "scope", "visibility", "repository", "delete"] {
        assert!(
            page.contains(&format!(r#"action="{base}/{action}""#)),
            "{action}: {page}"
        );
    }
    assert!(
        !page.contains(&escaped("/t/ASH")),
        "no /t/ASH links under the repository: {page}"
    );

    // A write redirects back under the repository; a refused one re-renders there.
    let added = f.post(&format!("{settings_url}/areas"), &f.signed("name=Audio")).await;
    assert_eq!(added.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&added), settings_url);
    let duplicate = f.post(&format!("{settings_url}/areas"), &f.signed("name=Audio")).await;
    assert_eq!(duplicate.status(), StatusCode::BAD_REQUEST);
    let duplicate = body(duplicate).await;
    assert!(
        duplicate.contains("area already exists") && duplicate.contains("ashfall-game"),
        "{duplicate}"
    );
    assert!(duplicate.contains(&format!(r#"action="{base}/areas""#)), "{duplicate}");
    let no_csrf = f.post(&format!("{settings_url}/areas"), "name=Lighting").await;
    assert_eq!(no_csrf.status(), StatusCode::FORBIDDEN);

    // The delete still goes to the project list.
    let deleted = f
        .post(&format!("{settings_url}/delete"), &f.signed("confirm_key=ASH"))
        .await;
    assert_eq!(deleted.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&deleted), "/tracker");
}

#[tokio::test]
async fn repository_tabs_draw_the_tracker_settings_links_for_a_project_admin_only() {
    let f = fixture(true).await;
    let repo_url = format!("/r/{REPO_ID}");
    let settings_url = format!("{repo_url}/settings/tracker");
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", false);
        state.tracker.projects[0]["repository"] = json!(REPO_ID);
        state.tracker.projects[0]["actions"] = json!(["read", "write", "decide"]);
    }
    let files = body(f.get(&repo_url).await).await;
    assert!(
        !files.contains(&escaped(&settings_url)),
        "no Settings tab without project admin: {files}"
    );

    f.gateway.state.lock().unwrap().tracker.projects[0]["actions"] = json!(["read", "write", "decide", "admin"]);
    let files = body(f.get(&repo_url).await).await;
    assert!(files.contains(&escaped(&settings_url)), "{files}");

    // General and the crumb's Settings link lead to /r/{id}/settings, which only a repository manager opens.
    let general = format!(r#"href="{}/settings">General</a>"#, escaped(&repo_url));
    let crumb = format!(r#"<a href="{}/settings">Settings</a>"#, escaped(&repo_url));
    let duplicates = format!(
        r#"href="{}">Duplicates</a>"#,
        escaped(&format!("{settings_url}/duplicates"))
    );

    // A project admin who only reads the repository: no General, a plain Settings crumb, and /settings is Not found.
    let page = body(f.get(&settings_url).await).await;
    assert!(page.contains(&duplicates), "{page}");
    assert!(!page.contains(&general), "{page}");
    assert!(!page.contains(&crumb), "{page}");
    assert!(page.contains(r#"<span class="dim">Settings</span>"#), "{page}");
    assert_eq!(
        f.get(&format!("{repo_url}/settings")).await.status(),
        StatusCode::NOT_FOUND
    );

    // A repository manager: both link to the page, and it opens.
    f.gateway
        .state
        .lock()
        .unwrap()
        .actions_on
        .insert(REPO_ID.to_string(), vec!["read".to_string(), "admin".to_string()]);
    let page = body(f.get(&settings_url).await).await;
    assert!(page.contains(&duplicates), "{page}");
    assert!(page.contains(&general), "{page}");
    assert!(page.contains(&crumb), "{page}");
    assert!(!page.contains(r#"<span class="dim">Settings</span>"#), "{page}");
    assert_eq!(f.get(&format!("{repo_url}/settings")).await.status(), StatusCode::OK);
}
