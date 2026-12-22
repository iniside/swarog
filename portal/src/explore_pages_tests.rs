//! Explore, the header's search box and the visitor redirects, over the fake issuer, loreserver and gateway.

use axum::http::{header, StatusCode};
use axum::Router;
use lore_wire::lore::model::v1::Branch;
use tonic::codegen::Bytes;

use crate::browse_pages::tests::{anonymous_get, anonymous_page, anonymous_portal, repository, REPO, SHARED, STALE};
use crate::fake_gateway::FakeGateway;
use crate::fake_issuer::FakeIssuer;
use crate::lore::fake_lore::FakeLore;

const PRIVATE: &str = "11111111111111111111111111111111";
const PUBLIC_ONLY: &str = "22222222222222222222222222222222";

/// The portal, a session, the gateway and the issuer, which serves while it is held: the user lists `game-shared` (also public) and `game-private`,
/// `lorehub.publicSearch` searches `game-shared` and `demo`; `game-shared` carries the topic `unreal`.
async fn explore(anonymous: bool) -> (Router, String, FakeGateway, FakeIssuer) {
    let fake = FakeLore::default();
    {
        let mut state = fake.state.lock().unwrap();
        state.repositories = vec![repository(SHARED, "game-shared"), repository(PRIVATE, "game-private")];
        state.public = vec![repository(SHARED, "game-shared"), repository(PUBLIC_ONLY, "demo")];
        // A branch with no revision: a repository page answers the empty page and reads no tree.
        state.branches = vec![Branch {
            id: Bytes::from_static(b"main-id"),
            name: "main".to_string(),
            ..Default::default()
        }];
    }
    let issuer = FakeIssuer::start().await;
    let (app, _, session, gateway) = anonymous_portal(&issuer, &fake, anonymous).await;
    store(
        &gateway,
        SHARED,
        serde_json::json!({ "topics": ["unreal"], "description": "The shared one" }),
    );
    (app, session, gateway, issuer)
}

fn store(gateway: &FakeGateway, id: &str, fields: serde_json::Value) {
    let fields = fields.as_object().unwrap().clone();
    gateway.state.lock().unwrap().details.insert(id.to_string(), fields);
}

/// The answer to `path`, the slashes the templates escape in attribute values read back.
async fn get(app: &Router, path: &str, session: Option<&str>) -> (StatusCode, String) {
    let (status, body) = anonymous_page(app, path, session).await;
    (status, body.replace("&#x2f;", "/"))
}

/// The page's content: the shell's own links and search box left out.
fn main_of(body: &str) -> &str {
    &body[body.find("<main").expect("a main element")..]
}

/// The "Your repositories" panel; none when the page draws none.
fn own(body: &str) -> Option<&str> {
    let start = body.find("Your repositories</div>")?;
    let end = body[start..].find("<h2").map_or(body.len(), |end| start + end);
    Some(&body[start..end])
}

/// The public results: what follows the toolbar.
fn results(body: &str) -> &str {
    &main_of(body)[main_of(body).find("tbl-toolbar").expect("the toolbar")..]
}

fn paths(gateway: &FakeGateway) -> Vec<String> {
    gateway.calls().into_iter().map(|c| c.path).collect()
}

#[tokio::test]
async fn both_tables_show_each_repositorys_stars() {
    let (app, session, gateway, _issuer) = explore(true).await;
    store(&gateway, SHARED, serde_json::json!({ "stars": 7 }));
    store(&gateway, PRIVATE, serde_json::json!({ "stars": 3 }));
    let (status, body) = get(&app, "/explore?q=game", Some(&session)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let cell = |stars: u32| format!(r#"<td class="num" style="text-align: right">{stars}</td>"#);
    let mine = own(&body).unwrap_or_else(|| panic!("no own panel: {body}"));
    assert!(mine.contains(">Stars</th>") && mine.contains(&cell(3)), "{mine}");
    let public = results(&body);
    assert!(public.contains(">Stars</th>") && public.contains(&cell(7)), "{public}");
}

#[tokio::test]
async fn a_visitor_and_a_user_find_public_repositories_by_query_and_by_topic() {
    let (app, session, _gateway, _issuer) = explore(true).await;
    for session in [None, Some(session.as_str())] {
        for (path, found, absent) in [
            ("/explore", ["game-shared", "demo"].as_slice(), [].as_slice()),
            ("/explore?q=DEM", &["demo"], &["game-shared"]),
            ("/explore?q=shared+one", &["game-shared"], &["demo"]),
            ("/explore?topic=unreal", &["game-shared"], &["demo"]),
        ] {
            let (status, body) = get(&app, path, session).await;
            assert_eq!(status, StatusCode::OK, "{path}: {body}");
            let results = results(&body);
            for name in found {
                assert!(results.contains(&format!(">{name}</a>")), "{path}: {results}");
            }
            for name in absent {
                assert!(!results.contains(&format!(">{name}</a>")), "{path}: {results}");
            }
        }
    }
    let (_, body) = get(&app, "/explore", None).await;
    assert!(body.contains(r#"href="/explore?topic=unreal""#), "{body}");
    assert!(body.contains("Sign in</a> to find the private ones"), "{body}");
    assert!(body.contains(">Stars</th>"), "{body}");
}

#[tokio::test]
async fn a_visitors_page_makes_one_public_search_and_never_names_a_private_repository() {
    let (app, _, gateway, _issuer) = explore(true).await;
    let (_, body) = get(&app, "/explore", None).await;
    let calls = gateway.calls();
    assert!(calls[0].api_key.is_some() && calls[0].bearer.is_none(), "{calls:?}");
    assert!(!body.contains(r#"aria-label="Account menu""#), "{body}");
    for path in [
        "/explore",
        "/explore?q=game",
        "/explore?q=game-private",
        "/explore?topic=unreal",
    ] {
        let before = gateway.calls().len();
        let (status, body) = get(&app, path, None).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        assert_eq!(
            paths(&gateway)[before..],
            ["/lorehub/public/repositories/search"],
            "{path}"
        );
        assert!(!body.contains(">game-private</a>"), "{path}: {body}");
        assert!(own(&body).is_none(), "{path}: {body}");
    }
}

#[tokio::test]
async fn next_keeps_the_query_and_the_topic_and_answers_the_following_page() {
    let (app, _, gateway, _issuer) = explore(true).await;
    store(&gateway, PUBLIC_ONLY, serde_json::json!({ "topics": ["unreal"] }));
    gateway.state.lock().unwrap().page = 1;
    let (_, first) = get(&app, "/explore?q=e&topic=unreal", None).await;
    let next = r#"href="/explore?q=e&amp;topic=unreal&amp;cursor=1""#;
    assert!(first.contains(next), "{first}");
    let (_, second) = get(&app, "/explore?q=e&topic=unreal&cursor=1", None).await;
    let (first, second) = (results(&first), results(&second));
    let shown = |page: &str| (page.contains(">game-shared</a>"), page.contains(">demo</a>"));
    assert_ne!(shown(first), shown(second), "{first}{second}");
    assert!(shown(second).0 != shown(second).1, "{second}");
    assert!(!second.contains(">Next</a>"), "{second}");
}

#[tokio::test]
async fn nothing_found_says_what_was_asked() {
    let (app, _, gateway, _issuer) = explore(true).await;
    for (path, detail) in [
        (
            "/explore?q=zephyr",
            r#"has <span class="mono">zephyr</span> in its name, description or topics."#,
        ),
        (
            "/explore?topic=cobol",
            r#"has the topic <span class="mono">cobol</span>."#,
        ),
        (
            "/explore?q=game&topic=cobol",
            r#"topics and the topic <span class="mono">cobol</span>."#,
        ),
    ] {
        let (status, body) = get(&app, path, None).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert!(
            body.contains("No public repositories match") && body.contains(detail),
            "{path}: {body}"
        );
    }
    // With nothing asked and nothing public, the page says there is none.
    let fake = FakeLore::default();
    let issuer = FakeIssuer::start().await;
    let (empty, ..) = anonymous_portal(&issuer, &fake, true).await;
    let (_, body) = get(&empty, "/explore", None).await;
    assert!(body.contains("There is no public repository yet."), "{body}");
    drop(gateway);
}

#[tokio::test]
async fn a_failed_search_says_so_and_never_that_nothing_was_found() {
    let (app, session, gateway, _issuer) = explore(true).await;
    for (answer, shown) in [
        (StatusCode::SERVICE_UNAVAILABLE, StatusCode::SERVICE_UNAVAILABLE),
        (StatusCode::INTERNAL_SERVER_ERROR, StatusCode::INTERNAL_SERVER_ERROR),
    ] {
        gateway.state.lock().unwrap().public_status = Some((answer, String::new()));
        for session in [None, Some(session.as_str())] {
            let (status, body) = get(&app, "/explore?q=game", session).await;
            assert_eq!(status, shown, "{body}");
            assert!(body.contains("Explore is unavailable"), "{body}");
            assert!(
                body.contains(&format!(r#"<span class="mono">{}</span>"#, shown.as_u16())),
                "{body}"
            );
            assert!(
                body.contains(r#"<a class="btn sm" href="/explore?q=game">Retry</a>"#),
                "{body}"
            );
            assert!(!body.contains("No public repositories match"), "{body}");
            // The caller's own half still shows, and claims no visibility it cannot know.
            if session.is_some() {
                let own = own(&body).expect("own matches");
                assert!(own.contains(">game-private</a>") && !own.contains(">Private<"), "{own}");
            }
        }
    }
}

#[tokio::test]
async fn a_refused_query_topic_or_cursor_is_said_and_markup_is_escaped() {
    let (app, session, _gateway, _issuer) = explore(true).await;
    let long = format!("/explore?q={}", "a".repeat(257));
    for (path, said) in [
        (long.as_str(), "The search text is over 256 bytes"),
        ("/explore?q=%00", "The search text is over 256 bytes"),
        ("/explore?topic=C%2B%2B", "A topic is 1 to 32 letters"),
        ("/explore?q=game&cursor=zzz", "This page of results does not exist."),
    ] {
        for session in [None, Some(session.as_str())] {
            let (status, body) = get(&app, path, session).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {body}");
            assert!(body.contains(said), "{path}: {body}");
            assert!(!body.contains("No public repositories match"), "{path}: {body}");
            assert!(own(&body).is_none(), "{path}: {body}");
        }
    }
    let (_, body) = get(&app, "/explore?q=game&cursor=zzz", None).await;
    assert!(body.contains(r#"href="/explore?q=game">First page</a>"#), "{body}");
    let (status, body) = get(&app, "/explore?q=%22%3E%3Cscript%3E&topic=", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains("<script>") && body.contains("&lt;script&gt;"), "{body}");
    // A repeated parameter filters nothing.
    let (status, body) = get(&app, "/explore?q=a&q=b", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(">demo</a>"), "{body}");
}

#[tokio::test]
async fn own_matches_need_a_query_and_a_first_page_and_list_an_own_public_repository_once() {
    let (app, session, gateway, _issuer) = explore(true).await;
    let session = Some(session.as_str());
    let (status, body) = get(&app, "/explore?q=game", session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mine = own(&body).expect("own matches");
    assert!(
        mine.contains(">game-private</a>") && mine.contains(">Private<"),
        "{mine}"
    );
    assert!(mine.contains(r#"href="/repositories?q=game""#), "{mine}");
    assert_eq!(body.matches(">game-shared</a>").count(), 1, "{body}");
    for path in ["/explore", "/explore?topic=unreal", "/explore?q=game&cursor=0"] {
        let (_, body) = get(&app, path, session).await;
        assert!(own(&body).is_none(), "{path}: {body}");
    }
    // The topic filter holds for the caller's own too.
    let (_, body) = get(&app, "/explore?q=game&topic=unreal", session).await;
    assert!(own(&body).is_none(), "{body}");
    store(&gateway, PRIVATE, serde_json::json!({ "topics": ["unreal"] }));
    let (_, body) = get(&app, "/explore?q=game&topic=unreal", session).await;
    assert!(own(&body).expect("own matches").contains(">game-private</a>"), "{body}");
}

/// The portal for a user who lists `count` private repositories, `tool-0` on, and no public one.
async fn tools(count: usize) -> (Router, String, FakeGateway, FakeIssuer) {
    let fake = FakeLore::default();
    fake.state.lock().unwrap().repositories = (0..count)
        .map(|i| repository(&format!("{i:032x}"), &format!("tool-{i}")))
        .collect();
    let issuer = FakeIssuer::start().await;
    let (app, _, session, gateway) = anonymous_portal(&issuer, &fake, true).await;
    (app, session, gateway, issuer)
}

#[tokio::test]
async fn own_matches_are_at_most_five_and_are_found_past_the_lists_first_page() {
    let (app, session, _gateway, _issuer) = tools(150).await;
    let (_, body) = get(&app, "/explore?q=tool", Some(&session)).await;
    let mine = own(&body).expect("own matches");
    assert_eq!(mine.matches(r#"class="repo-name""#).count(), 5, "{mine}");
    assert!(!mine.contains("was cut"), "{mine}");
    let (_, body) = get(&app, "/explore?q=tool-120", Some(&session)).await;
    assert!(own(&body).expect("own matches").contains(">tool-120</a>"), "{body}");
}

#[tokio::test]
async fn a_cut_list_says_a_match_may_be_missing() {
    let (app, session, gateway, _issuer) = tools(12).await;
    // One row a page: the list's read stops after its eleventh.
    gateway.state.lock().unwrap().page = 1;
    let (_, body) = get(&app, "/explore?q=tool-11", Some(&session)).await;
    let mine = own(&body).expect("the note");
    assert!(mine.contains("Your list was cut at 1,000"), "{mine}");
}

#[tokio::test]
async fn an_own_public_repository_on_a_later_page_of_results_is_never_listed_as_private() {
    let (app, session, gateway, _issuer) = explore(true).await;
    // `demo` was pushed last, so the user's `game-shared` is on the second page of one row each.
    store(
        &gateway,
        PUBLIC_ONLY,
        serde_json::json!({ "last_push_at": "2026-12-20T10:00:00Z" }),
    );
    gateway.state.lock().unwrap().page = 1;
    let (_, body) = get(&app, "/explore?q=e", Some(&session)).await;
    assert!(
        !results(&body).contains(">game-shared</a>") && body.contains(">Next</a>"),
        "{body}"
    );
    let mine = own(&body).expect("own matches");
    assert!(
        mine.contains(">game-private</a>") && mine.contains(">Private<"),
        "{mine}"
    );
    assert!(!mine.contains(">game-shared</a>"), "{mine}");
}

#[tokio::test]
async fn without_the_public_list_an_own_row_claims_no_visibility_and_is_not_listed_twice() {
    let (app, session, gateway, _issuer) = explore(true).await;
    gateway.state.lock().unwrap().public_list_status = Some((StatusCode::INTERNAL_SERVER_ERROR, String::new()));
    let (status, body) = get(&app, "/explore?q=game", Some(&session)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mine = own(&body).expect("own matches");
    assert!(
        mine.contains(">game-private</a>") && !mine.contains(">Private<"),
        "{mine}"
    );
    assert_eq!(body.matches(">game-shared</a>").count(), 1, "{body}");
    assert!(body.contains(STALE), "{body}");
}

#[tokio::test]
async fn all_matches_leads_to_a_repositories_page_that_finds_a_match_by_topic() {
    let (app, session, gateway, _issuer) = explore(true).await;
    store(&gateway, PRIVATE, serde_json::json!({ "topics": ["shaders"] }));
    let (_, body) = get(&app, "/explore?q=Shad", Some(&session)).await;
    let mine = own(&body).expect("own matches");
    assert!(
        mine.contains(">game-private</a>") && mine.contains(r#"href="/repositories?q=Shad""#),
        "{mine}"
    );
    let (status, body) = get(&app, "/repositories?q=Shad", Some(&session)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(">game-private</a>") && !body.contains(">game-shared</a>"),
        "{body}"
    );
}

#[tokio::test]
async fn a_failed_own_read_keeps_the_public_results_and_is_not_shown_as_no_match() {
    let (app, session, gateway, _issuer) = explore(true).await;
    gateway.state.lock().unwrap().list_status = Some((StatusCode::INTERNAL_SERVER_ERROR, String::new()));
    let (status, body) = get(&app, "/explore?q=game", Some(&session)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        own(&body)
            .expect("the panel")
            .contains("Your repositories could not be read"),
        "{body}"
    );
    assert!(
        results(&body).contains(">game-shared</a>") && body.contains(STALE),
        "{body}"
    );
}

#[tokio::test]
async fn home_and_repositories_send_a_visitor_to_explore_with_the_query_and_keep_a_user() {
    let (app, session, gateway, _issuer) = explore(true).await;
    for (path, location) in [
        ("/", "/explore"),
        ("/?q=x", "/explore?q=x"),
        ("/repositories", "/explore"),
        ("/repositories?q=x", "/explore?q=x"),
        ("/repositories?q=a+%26b%3D%2F", "/explore?q=a+%26b%3D%2F"),
        ("/repositories?q=a&q=b", "/explore"),
    ] {
        let response = anonymous_get(&app, path, None).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "{path}");
        assert_eq!(response.headers()[header::LOCATION], location, "{path}");
    }
    assert!(gateway.calls().is_empty(), "{:?}", gateway.calls());
    for path in ["/", "/repositories?q=x"] {
        let (status, _) = get(&app, path, Some(&session)).await;
        assert_eq!(status, StatusCode::OK, "{path}");
    }
}

#[tokio::test]
async fn a_visitors_pages_link_to_explore_and_never_to_repositories() {
    let (app, session, _gateway, _issuer) = explore(true).await;
    // Explore itself and a repository page (breadcrumbs, the empty page's button, the rail).
    for path in [
        "/explore".to_string(),
        format!("/r/{SHARED}"),
        format!("/r/{SHARED}/branches"),
    ] {
        let (status, body) = get(&app, &path, None).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        assert!(!body.contains(r#"href="/repositories"#), "{path}: {body}");
        assert!(
            body.contains(r#"<a class="nav-item active" href="/explore">"#) || path != "/explore",
            "{body}"
        );
        assert!(body.contains(r#"href="/explore""#), "{path}: {body}");
        let (_, signed_in) = get(&app, &path, Some(&session)).await;
        assert!(signed_in.contains(r#"href="/repositories""#), "{path}: {signed_in}");
    }
}

#[tokio::test]
async fn every_page_of_the_shell_has_the_search_box_and_explore_keeps_the_query_in_it() {
    let (app, session, _gateway, _issuer) = explore(true).await;
    let boxed = |value: &str| {
        format!(r#"<input class="input" type="search" name="q"{value} placeholder="Search repositories""#)
    };
    for path in ["/", "/repositories", "/profile", "/tracker"] {
        let (_, body) = get(&app, path, Some(&session)).await;
        assert!(
            body.contains(r#"role="search" method="get" action="/explore""#),
            "{path}: {body}"
        );
        assert!(body.contains(&boxed("")), "{path}: {body}");
    }
    // A state page too.
    let (status, body) = get(&app, &format!("/r/{REPO}ff"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(body.contains(&boxed("")), "{body}");
    let (_, body) = get(&app, "/explore?q=%22game", None).await;
    assert!(body.contains(&boxed(r#" value="&quot;game""#)), "{body}");
}
