//! The file asset page's lockbox end to end over the fake issuer, gateway and loreserver: the lock state read from
//! loreserver's `Query` (a lock taken or released from the page shows right after the redirect, though `lorehub.locks`
//! still lags), `lorehub.locks` as the fallback when `Query` fails or runs late, the Lock form for a writer on an unlocked
//! file and none for a reader, Release for the holder and for an admin on another user's lock, the refused banners,
//! and the CSRF check and the page a form goes back to.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use lore_wire::lore::model::v1::{Branch, Fragment};
use lore_wire::urc::lock::Lock as HeldLock;
use serde_json::json;
use tower::ServiceExt as _;

use super::tests::{lore, node, page, retry_button, signed_in_over, REPO, STALE};
use crate::fake_gateway::FakeGateway;
use crate::fake_issuer::{FakeIssuer, USER_ID};
use crate::lore::fake_lore::FakeLore;
use crate::lore::SCAN_BOUND;
use crate::session::{Session, SESSION_COOKIE};

const BOB: &str = "user-bob";

/// A `Query` answer far past `COUNT_BUDGET`.
const LATE_QUERY: Duration = Duration::from_secs(10);

struct Fixture {
    _issuer: FakeIssuer,
    app: Router,
    cookie: String,
    session: Arc<Session>,
    fake: FakeLore,
    gateway: FakeGateway,
}

/// The signed-in file page on the binary `hero.psd` of branch `main`, the caller holding `actions` on `REPO`;
/// loreserver records a `Lock` as the caller's.
async fn fixture(actions: &[&str]) -> Fixture {
    let issuer = FakeIssuer::start().await;
    let fake = lore(vec![node("hero.psd", 0)]);
    {
        let mut state = fake.state.lock().unwrap();
        let blob = Fragment {
            flags: 0,
            size_payload: 3,
            size_content: 3,
        };
        state.blobs.insert(vec![7; 32], (blob, vec![0xff, 0xfe, 0x00]));
        state.lock_owner = USER_ID.to_string();
    }
    let gateway = FakeGateway::over(&fake);
    gateway.state.lock().unwrap().actions = Some(actions.iter().map(|a| a.to_string()).collect());
    let (app, cookie, session) = signed_in_over(&issuer, &fake, &gateway, SCAN_BOUND).await;
    Fixture {
        _issuer: issuer,
        app,
        cookie,
        session,
        fake,
        gateway,
    }
}

/// `href` as minijinja escapes it in an attribute.
fn escaped(href: &str) -> String {
    href.replace('&', "&amp;").replace('/', "&#x2f;")
}

fn file() -> String {
    format!("/r/{REPO}/blob/hero.psd")
}

/// The lock loreserver holds on `hero.psd` of `main` for `owner`.
fn held(owner: &str) -> HeldLock {
    let resource = crate::lore::locks::resource(tonic::codegen::Bytes::from_static(b"main-id"), "hero.psd");
    HeldLock {
        resource: Some(resource),
        owner: owner.to_string(),
        locked_at: None,
    }
}

impl Fixture {
    async fn page(&self, path: &str) -> String {
        let (status, body) = page(&self.app, path, &self.cookie).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }

    /// The status and `Location` of posting the urlencoded `form`.
    async fn post(&self, path: &str, form: &str) -> (StatusCode, String) {
        let request = Request::post(path)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::COOKIE, format!("{SESSION_COOKIE}={}", self.cookie));
        let response = self
            .app
            .clone()
            .oneshot(request.body(Body::from(form.to_string())).unwrap())
            .await
            .unwrap();
        let location = response
            .headers()
            .get(header::LOCATION)
            .map(|value| value.to_str().unwrap().to_string())
            .unwrap_or_default();
        (response.status(), location)
    }

    /// The lockbox form of `hero.psd` on `main` from `back`, with the session's CSRF token.
    fn form(&self, back: &str) -> String {
        let mut form = url::form_urlencoded::Serializer::new(String::new());
        form.append_pair("csrf", &self.session.csrf)
            .append_pair("branch", "main")
            .append_pair("path", "hero.psd")
            .append_pair("back", back);
        form.finish()
    }

    /// The calls of `method` loreserver took.
    fn seen(&self, method: &str) -> usize {
        self.fake
            .seen()
            .into_iter()
            .filter(|seen| seen.method == method)
            .count()
    }

    fn holders(&self) -> Vec<String> {
        self.fake
            .state
            .lock()
            .unwrap()
            .locks
            .iter()
            .map(|held| held.owner.clone())
            .collect()
    }

    fn refuse(&self, method: &'static str, code: tonic::Code) {
        self.fake.state.lock().unwrap().refuse_method = Some((method, code));
    }

    /// `lorehub.locks` lists the caller's lock on `hero.psd`.
    fn bridged_mine(&self) {
        self.gateway.state.lock().unwrap().locks = vec![json!({
            "repository": REPO,
            "repository_name": "game",
            "branch": "main",
            "path": "hero.psd",
            "owner_id": USER_ID,
            "owner_handle": "aiko",
            "locked_at": null,
            "stale": false,
        })];
    }
}

/// The opening tag of the lockbox form posting to `/r/REPO/locks/<route>`.
fn form_tag(route: &str) -> String {
    format!(
        r#"<form method="post" action="{}/locks/{route}" style="margin: 0">"#,
        escaped(&format!("/r/{REPO}"))
    )
}

#[tokio::test]
async fn a_writer_locks_an_unlocked_file_sees_it_locked_right_after_the_redirect_and_releases_it() {
    let f = fixture(&["read", "write"]).await;
    let body = f.page(&file()).await;
    assert!(
        body.contains("Not locked") && body.contains("Lock it before you edit so nobody else pushes a change."),
        "{body}"
    );
    assert!(
        body.contains(&form_tag("lock")) && !body.contains(&form_tag("release")),
        "{body}"
    );
    for (name, value) in [
        ("csrf", f.session.csrf.clone()),
        ("branch", "main".into()),
        ("path", "hero.psd".into()),
        ("back", escaped(&file())),
    ] {
        assert!(
            body.contains(&format!(r#"<input type="hidden" name="{name}" value="{value}">"#)),
            "{name}: {body}"
        );
    }
    assert!(
        body.contains(r#"<button class="btn sm primary" type="submit">Lock</button>"#),
        "{body}"
    );

    let (status, location) = f.post(&format!("/r/{REPO}/locks/lock"), &f.form(&file())).await;
    assert_eq!((status, location.as_str()), (StatusCode::SEE_OTHER, file().as_str()));
    assert_eq!(f.holders(), [USER_ID]);
    // `lorehub.locks` lists no lock yet: the page reads loreserver.
    let body = f.page(&location).await;
    assert!(
        body.contains("Locked by you") && body.contains("lockbox mine"),
        "{body}"
    );
    assert!(
        body.contains(&form_tag("release")) && !body.contains(&form_tag("lock")),
        "{body}"
    );
    assert!(!body.contains(r#"class="banner err""#), "{body}");

    let (status, location) = f.post(&format!("/r/{REPO}/locks/release"), &f.form(&file())).await;
    assert_eq!((status, location.as_str()), (StatusCode::SEE_OTHER, file().as_str()));
    assert!(f.holders().is_empty());
    f.bridged_mine();
    let body = f.page(&location).await;
    assert!(
        body.contains("Not locked") && !body.contains("Locked by you"),
        "the bridge's stale row is not shown: {body}"
    );
}

#[tokio::test]
async fn a_reader_sees_no_lock_button_and_why() {
    let f = fixture(&["read"]).await;
    let body = f.page(&file()).await;
    assert!(
        body.contains("Not locked") && body.contains("You have read access to game, so you cannot lock files."),
        "{body}"
    );
    assert!(
        !body.contains(&form_tag("lock")) && !body.contains(">Lock</button>"),
        "{body}"
    );
    f.fake.state.lock().unwrap().locks = vec![held(USER_ID)];
    let body = f.page(&file()).await;
    assert!(
        body.contains("Locked by you") && !body.contains(&form_tag("release")),
        "{body}"
    );
}

#[tokio::test]
async fn another_users_lock_offers_release_to_an_admin_with_write_alone() {
    for (actions, release) in [
        (&["read", "write"][..], false),
        (&["read", "write", "admin"][..], true),
        (&["read", "admin"][..], false),
    ] {
        let f = fixture(actions).await;
        f.fake.state.lock().unwrap().locks = vec![held(BOB)];
        f.gateway.state.lock().unwrap().users = vec![json!({ "id": BOB, "handle": "bob.k", "display_name": "Bob" })];
        let body = f.page(&file()).await;
        assert!(
            body.contains("lockbox other") && body.contains("Locked by bob.k"),
            "{body}"
        );
        let users = f
            .gateway
            .calls()
            .into_iter()
            .filter(|call| call.path.ends_with("/users"))
            .count();
        assert_eq!(
            users, 1,
            "the author and the holder are named by one lorehub.users read"
        );
        assert_eq!(body.contains(&form_tag("release")), release, "{actions:?}: {body}");
        assert!(!body.contains(&form_tag("lock")), "{body}");
    }
}

#[tokio::test]
async fn a_refused_lock_or_release_goes_back_with_its_banner() {
    let f = fixture(&["read", "write"]).await;
    f.refuse("Lock", tonic::Code::PermissionDenied);
    let (status, location) = f.post(&format!("/r/{REPO}/locks/lock"), &f.form(&file())).await;
    assert_eq!(
        (status, location.clone()),
        (StatusCode::SEE_OTHER, format!("{}?lock=refused", file()))
    );
    let body = f.page(&location).await;
    assert!(
        body.contains("Lore refused to lock the file.") && body.contains("Not locked"),
        "{body}"
    );
    assert!(f.holders().is_empty());

    f.fake.state.lock().unwrap().locks = vec![held(USER_ID)];
    f.refuse("Unlock", tonic::Code::PermissionDenied);
    let (_, location) = f.post(&format!("/r/{REPO}/locks/release"), &f.form(&file())).await;
    assert_eq!(location, format!("{}?release=refused", file()));
    let body = f.page(&location).await;
    assert!(
        body.contains("Lore refused to release the lock.") && body.contains("Locked by you"),
        "{body}"
    );
    // A page on another branch keeps its query and adds the reason to it.
    let back = format!("{}?branch=main", file());
    let (_, location) = f.post(&format!("/r/{REPO}/locks/release"), &f.form(&back)).await;
    assert_eq!(location, format!("{back}&release=refused"));
}

#[tokio::test]
async fn a_lock_on_a_feature_branch_is_held_there_and_goes_back_to_its_page() {
    let f = fixture(&["read", "write"]).await;
    {
        let mut state = f.fake.state.lock().unwrap();
        let latest = state.branches[0].latest.clone();
        state.branches.push(Branch {
            id: tonic::codegen::Bytes::from_static(b"feature-id"),
            name: "feature".into(),
            latest,
            ..Default::default()
        });
    }
    let back = format!("{}?branch=feature", file());
    let form = f.form(&back).replace("branch=main", "branch=feature");
    let (status, location) = f.post(&format!("/r/{REPO}/locks/lock"), &form).await;
    assert_eq!((status, location), (StatusCode::SEE_OTHER, back));
    let branches: Vec<_> = f
        .fake
        .state
        .lock()
        .unwrap()
        .locks
        .iter()
        .map(|held| held.resource.clone().unwrap().branch.to_vec())
        .collect();
    assert_eq!(branches, [b"feature-id".to_vec()]);
}

#[tokio::test]
async fn a_path_with_an_empty_dot_or_backslash_segment_is_never_sent_to_lore() {
    let f = fixture(&["read", "write"]).await;
    for path in ["../x", "a//b", "./a", "a/..", "a\\b", "a\u{0}b"] {
        for (route, key) in [("lock", "lock"), ("release", "release")] {
            let form = f.form(&file()).replace(
                "path=hero.psd",
                &format!(
                    "path={}",
                    url::form_urlencoded::byte_serialize(path.as_bytes()).collect::<String>()
                ),
            );
            let (status, location) = f.post(&format!("/r/{REPO}/locks/{route}"), &form).await;
            assert_eq!(
                (status, location),
                (StatusCode::SEE_OTHER, format!("{}?{key}=failed", file())),
                "{path:?}"
            );
        }
    }
    assert_eq!((f.seen("Lock"), f.seen("Unlock")), (0, 0));
}

#[tokio::test]
async fn a_lock_without_the_csrf_token_is_refused_and_a_foreign_back_goes_to_the_locks_page() {
    let f = fixture(&["read", "write"]).await;
    let (status, _) = f
        .post(&format!("/r/{REPO}/locks/lock"), "branch=main&path=hero.psd")
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let wrong = f
        .form(&file())
        .replace(&format!("csrf={}", f.session.csrf), "csrf=wrong");
    let (status, _) = f.post(&format!("/r/{REPO}/locks/lock"), &wrong).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(f.seen("Lock"), 0);
    let other = "/r/fedcba9876543210fedcba9876543210/blob/hero.psd";
    for back in ["https://elsewhere.example/r", other, "/r/../blob/x", "/repositories"] {
        let (status, location) = f.post(&format!("/r/{REPO}/locks/lock"), &f.form(back)).await;
        assert_eq!(
            (status, location),
            (StatusCode::SEE_OTHER, format!("/r/{REPO}/locks")),
            "{back}"
        );
    }
}

#[tokio::test]
async fn a_failed_or_late_query_falls_back_to_lore_locks() {
    let f = fixture(&["read", "write"]).await;
    f.bridged_mine();
    // Query is the authority: loreserver holds no lock, whatever the bridge still lists.
    let body = f.page(&file()).await;
    assert!(body.contains("Not locked"), "{body}");
    assert!(!body.contains(STALE), "Query answered: {body}");
    f.refuse("Query", tonic::Code::Unavailable);
    let body = f.page(&file()).await;
    assert!(
        body.contains("Locked by you") && body.contains(&form_tag("release")),
        "{body}"
    );
    // The lorehub.locks copy may lag loreserver: the page says so and offers a Retry of the same page.
    assert!(body.contains(STALE) && body.contains(&retry_button(&file())), "{body}");
    f.fake.state.lock().unwrap().refuse_method = None;
    f.fake.state.lock().unwrap().late_query = Some(LATE_QUERY);
    let started = Instant::now();
    let body = f.page(&file()).await;
    assert!(
        started.elapsed() < LATE_QUERY / 2,
        "the page waited for Query: {:?}",
        started.elapsed()
    );
    assert!(
        body.contains("Locked by you") && body.contains(STALE) && body.contains(&retry_button(&file())),
        "{body}"
    );
}
