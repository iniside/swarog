//! The notifications page end to end over the fake gateway: the Unread and All tabs (one `notifications.list` call each,
//! the unread count on the Unread tab only), the review links (plus the file's anchor), the cursor, the inbox-unknown
//! state of a failed read, and the Mark as read and Mark all as read forms: CSRF first, one op call, 303 back to the
//! tab, a refusal's banner. Merge requests show as `!number` (one sequence for every repository) on a list, a page header and a row,
//! never as their id. The shell's bell: its unread count from one list read on an ordinary signed-in page (none
//! for a count of 0 or a failed read, which never fails the page), the notifications page's own read reused, and no
//! call for a signed-out page. The Repository and Reason chips (links that keep the tab and the other filter, forms
//! that carry both), the day groups, each kind's icon and Start review; the bell's popover of up to four unread rows,
//! empty, or a plain link after a failed read.

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};

use crate::browse_pages::tests::{anonymous_page, anonymous_portal, repository, PUBLIC_ONLY, STALE};
use crate::fake_gateway::{Call, FakeGateway};
use crate::fake_issuer::{FakeIssuer, USER_ID};
use crate::lore::fake_lore::FakeLore;
use crate::merge_request_pages::tests::{fixture, Fixture, REPO};
use crate::repository_names::UNKNOWN_REPOSITORY;

/// `text` as minijinja escapes it in an attribute.
fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('/', "&#x2f;")
}

impl Fixture {
    /// Adds a notification of `kind` in `REPO` for the user; answers its id.
    fn inbox_notify(&self, kind: &str, title: &str, read: bool) -> String {
        let added = self
            .gateway
            .state
            .lock()
            .unwrap()
            .inbox
            .add(USER_ID, kind, REPO, title, read);
        added["id"].as_str().unwrap().to_string()
    }

    fn inbox_amend(&self, id: &str, fields: Value) {
        let mut state = self.gateway.state.lock().unwrap();
        let state = &mut *state;
        state.inbox.amend(id, fields, &state.reviews.merge_requests);
    }

    /// The calls the gateway took to `path`.
    fn inbox_calls(&self, path: &str) -> Vec<Call> {
        self.gateway.calls().into_iter().filter(|c| c.path == path).collect()
    }

    /// Posts `form` to `path`: the status, the Location header and the body.
    async fn inbox_post(&self, path: &str, form: &str) -> (StatusCode, Option<String>, String) {
        let request = Request::post(path).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        self.respond(request, Body::from(form.to_string())).await
    }

    fn csrf_token(&self) -> String {
        self.session.csrf.clone()
    }
}

fn read_class(page: &str, title: &str) -> bool {
    let at = page.find(title).unwrap_or_else(|| panic!("{title} not shown: {page}"));
    let start = page[..at].rfind("<div class=\"n-row").unwrap();
    page[start..at].starts_with("<div class=\"n-row read\"")
}

#[tokio::test]
async fn the_unread_tab_lists_unread_rows_with_the_count_and_the_all_tab_every_row_without_one() {
    let f = fixture().await;
    f.inbox_notify("operator.mail", "First unread", false);
    f.inbox_notify("operator.mail", "Old read", true);
    f.inbox_notify("operator.mail", "Second unread", false);
    for (asked, on, shown) in [
        ("", "unread", false),
        ("?tab=unread", "unread", false),
        ("?tab=nonsense", "unread", false),
        ("?tab=all", "all", true),
    ] {
        let before = f.inbox_calls("/notifications/list").len();
        let (status, page) = f.page(&format!("/notifications{asked}")).await;
        assert_eq!(status, StatusCode::OK, "{asked}: {page}");
        let calls = f.inbox_calls("/notifications/list");
        assert_eq!(calls.len(), before + 1, "{asked}: one list call per page");
        let body = &calls.last().unwrap().body;
        assert_eq!(body["unread_only"], json!(i64::from(on == "unread")), "{asked}: {body}");
        assert_eq!(body["cursor"], json!(""), "{asked}");
        assert!(
            page.contains("First unread") && page.contains("Second unread"),
            "{asked}: {page}"
        );
        assert_eq!(
            page.contains("Old read"),
            shown,
            "{asked}: the read row only on All: {page}"
        );
        let tab = format!(
            r#"class="tab on" href="{}""#,
            escaped(&format!("/notifications?tab={on}"))
        );
        assert!(page.contains(&tab), "{asked}: {tab} missing: {page}");
        let unread_tab = format!(
            r#"href="{}">Unread <span class="count">2</span></a>"#,
            escaped("/notifications?tab=unread")
        );
        assert!(
            page.contains(&unread_tab),
            "{asked}: the Unread tab carries the inbox's unread count: {page}"
        );
        let all_tab = format!(r#"href="{}">All</a>"#, escaped("/notifications?tab=all"));
        assert!(page.contains(&all_tab), "{asked}: the All tab carries no count: {page}");
        let footer = page.replace(r#"aria-label="Notifications, 2 unread""#, "");
        assert_eq!(
            footer.contains("2 unread"),
            on == "unread",
            "{asked}: the footer count only on Unread: {page}"
        );
        assert!(
            page.contains(r#"href="/notifications">"#) || page.contains(r#"href="&#x2f;notifications">"#),
            "{asked}: the nav entry: {page}"
        );
    }
}

#[tokio::test]
async fn review_rows_link_their_merge_request_plus_the_file_and_other_kinds_link_nothing() {
    let f = fixture().await;
    let commented = f.inbox_notify("review.commented", "Commented MR", false);
    f.inbox_amend(&commented, json!({ "subject": f.mine, "file": "Source/Ui/Grid.cpp", "line": 88, "actor_handle": "Bob#5678", "body": "Why here?" }));
    let requested = f.inbox_notify("review.requested", "Requested MR", false);
    f.inbox_amend(&requested, json!({ "subject": f.mine, "actor_handle": "Bob#5678" }));
    let mail = f.inbox_notify("operator.mail", "Maintenance tonight", false);
    f.inbox_amend(&mail, json!({ "repository": "" }));
    // A row written before rows carried a number reads 0: no `!0`.
    let unnumbered = f.inbox_notify("review.closed", "Unnumbered MR", false);
    f.inbox_amend(
        &unnumbered,
        json!({ "subject": "00000000-0000-4000-8000-00000000dead", "actor_handle": "Bob#5678" }),
    );
    let (status, page) = f.page("/notifications?tab=all").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let mr = format!("/r/{REPO}/mr/{}", f.mine);
    let with_file = format!(r#"<a href="{}">Commented MR</a>"#, escaped(&format!("{mr}/files")));
    assert!(page.contains(&with_file), "{with_file} missing: {page}");
    let plain = format!(r#"<a href="{}">Requested MR</a>"#, escaped(&mr));
    assert!(page.contains(&plain), "{plain} missing: {page}");
    assert!(page.contains("<b>Bob#5678</b> commented on"), "{page}");
    assert!(page.contains("line 88"), "{page}");
    assert!(page.contains(r#"<div class="n-quote">Why here?</div>"#), "{page}");
    assert!(page.contains("Maintenance tonight"), "{page}");
    assert!(
        !page.contains(r#">Maintenance tonight</a>"#),
        "a kind that is no review links nothing: {page}"
    );
    let mine = f
        .gateway
        .state
        .lock()
        .unwrap()
        .reviews
        .merge_requests
        .iter()
        .find(|m| m["id"] == f.mine.as_str())
        .unwrap()["number"]
        .as_i64()
        .unwrap();
    let numbered = format!(
        r#"commented on <span class="mr-id">!{mine}</span> <a href="{}">Commented MR</a>"#,
        escaped(&format!("{mr}/files"))
    );
    assert!(page.contains(&numbered), "{numbered} missing: {page}");
    let bare = format!(
        r#"<a href="{}">Unnumbered MR</a>"#,
        escaped(&format!("/r/{REPO}/mr/00000000-0000-4000-8000-00000000dead"))
    );
    assert!(page.contains(&bare), "{bare} missing: {page}");
    assert!(!page.contains("!0<"), "no row shows !0: {page}");
}

#[tokio::test]
async fn merge_requests_show_their_number_in_the_repository_and_never_the_id() {
    let f = fixture().await;
    // The fixture adds `mine` then `theirs` to REPO and `elsewhere` to OTHER: one counter numbers them !1, !2, !3.
    let numbers: Vec<(String, String, i64)> = f
        .gateway
        .state
        .lock()
        .unwrap()
        .reviews
        .merge_requests
        .iter()
        .map(|m| {
            (
                m["title"].as_str().unwrap().to_string(),
                m["id"].as_str().unwrap().to_string(),
                m["number"].as_i64().unwrap(),
            )
        })
        .collect();
    let by_title = |title: &str| {
        numbers
            .iter()
            .find(|(t, _, _)| t == title)
            .map(|(_, id, n)| (id.clone(), *n))
            .unwrap()
    };
    let ((mine, one), (theirs, two), (_, other)) = (
        by_title("Mine open"),
        by_title("Theirs open"),
        by_title("Elsewhere open"),
    );
    assert_eq!(
        (mine.as_str(), one, two, other),
        (f.mine.as_str(), 1, 2, 3),
        "one sequence for every repository"
    );
    let shown_as_id = |page: &str, id: &str| page.contains(&format!(">{id}<")) || page.contains(&format!("!{id}"));

    let (status, list) = f.page(&format!("/r/{REPO}/merge-requests")).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    for (id, n) in [(&mine, 1), (&theirs, 2)] {
        assert!(
            list.contains(&format!(r#"<span class="mono">!{n}</span>"#)),
            "!{n} missing: {list}"
        );
        assert!(!shown_as_id(&list, id), "the list shows {id}: {list}");
    }

    let (status, page) = f.page(&f.path(&theirs)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.contains(r#"<span class="cur mono">!2</span>"#),
        "the crumb: {page}"
    );
    assert!(
        page.contains(r#"Theirs open <span class="mr-id" style="font-size: 16px">!2</span></h1>"#),
        "the header: {page}"
    );
    assert!(
        page.contains(r#"<dt>Id</dt><dd class="mono">mr:2</dd>"#),
        "the sidebar: {page}"
    );
    assert!(!shown_as_id(&page, &theirs), "the page shows the id: {page}");

    let commented = f.inbox_notify("review.commented", "Theirs open", false);
    f.inbox_amend(&commented, json!({ "subject": theirs, "actor_handle": "Bob#5678" }));
    let (status, page) = f.page("/notifications?tab=all").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.contains(r#"commented on <span class="mr-id">!2</span>"#),
        "the row: {page}"
    );
    assert!(!shown_as_id(&page, &theirs), "the row shows the id: {page}");
}

#[tokio::test]
async fn mark_as_read_checks_csrf_first_sends_once_and_answers_303_to_the_tab() {
    let f = fixture().await;
    let id = f.inbox_notify("operator.mail", "Read me", false);
    f.inbox_notify("operator.mail", "Leave me", false);
    let path = format!("/notifications/{id}/read");
    let (_, page) = f.page("/notifications?tab=all").await;
    assert!(
        page.contains(&format!(r#"action="{}""#, escaped(&path))),
        "the form: {page}"
    );
    assert!(
        page.contains(&format!(r#"value="{}""#, f.csrf_token())),
        "the form carries the CSRF token: {page}"
    );

    let (status, location, _) = f.inbox_post(&path, "tab=all").await;
    assert_eq!((status, location), (StatusCode::FORBIDDEN, None), "no CSRF token");
    assert!(f.inbox_calls(&path).is_empty(), "no call without the token");

    let (status, location, _) = f.inbox_post(&path, &format!("csrf={}&tab=all", f.csrf_token())).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location.as_deref(), Some("/notifications?tab=all"), "back to the tab");
    assert_eq!(f.inbox_calls(&path).len(), 1, "sent once");
    let (_, page) = f.page("/notifications?tab=all").await;
    assert!(read_class(&page, "Read me"), "{page}");
    assert!(!read_class(&page, "Leave me"), "{page}");
}

#[tokio::test]
async fn mark_as_read_of_a_row_not_in_the_inbox_is_the_page_with_a_banner() {
    let f = fixture().await;
    let path = "/notifications/00000000-0000-4000-9000-0000000000ff/read";
    let (status, location, page) = f.inbox_post(path, &format!("csrf={}&tab=unread", f.csrf_token())).await;
    assert_eq!((status, location), (StatusCode::NOT_FOUND, None), "{page}");
    assert!(page.contains("That notification is not in your inbox."), "{page}");
    assert_eq!(f.inbox_calls(path).len(), 1, "never retried");
}

#[tokio::test]
async fn mark_all_as_read_sends_the_pages_newest_once_and_answers_303_to_the_tab() {
    let f = fixture().await;
    f.inbox_notify("operator.mail", "Alpha note", false);
    f.inbox_notify("operator.mail", "Beta note", false);
    let (_, page) = f.page("/notifications").await;
    assert!(
        page.contains(r#"name="up_to" value="n2""#),
        "up_to is the page's newest: {page}"
    );
    // A notification that arrives after the page was read stays unread.
    f.inbox_notify("operator.mail", "Gamma note", false);

    let (status, _, _) = f.inbox_post("/notifications/read", "tab=unread&up_to=n2").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "no CSRF token");
    assert!(
        f.inbox_calls("/notifications/read").is_empty(),
        "no call without the token"
    );

    let (status, location, _) = f
        .inbox_post(
            "/notifications/read",
            &format!("csrf={}&tab=unread&up_to=n2", f.csrf_token()),
        )
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location.as_deref(), Some("/notifications?tab=unread"));
    let calls = f.inbox_calls("/notifications/read");
    assert_eq!(calls.len(), 1, "sent once");
    assert_eq!(calls[0].body, json!({ "up_to": "n2", "repository": "", "kind": "" }));
    let (_, page) = f.page("/notifications").await;
    assert!(
        page.contains("Gamma note") && !page.contains("Alpha note") && !page.contains("Beta note"),
        "{page}"
    );
    assert!(page.contains(r#"Unread <span class="count">1</span>"#), "{page}");
}

#[tokio::test]
async fn an_empty_inbox_draws_no_mark_all_form() {
    let f = fixture().await;
    let (status, page) = f.page("/notifications").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("No unread notifications"), "{page}");
    assert!(!page.contains("Mark all as read"), "{page}");
}

#[tokio::test]
async fn a_failed_list_read_is_the_inbox_unknown_state_never_an_empty_inbox() {
    let f = fixture().await;
    f.inbox_notify("operator.mail", "Hidden", false);
    f.gateway.state.lock().unwrap().status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    let (status, page) = f.page("/notifications").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("Inbox could not be read"), "{page}");
    assert!(!page.contains("No unread notifications"), "{page}");
    assert!(!page.contains("Mark all as read"), "{page}");
    assert!(
        !page.contains(r#"<span class="count">"#),
        "no count from a failed read: {page}"
    );
    assert_eq!(f.inbox_calls("/notifications/list").len(), 1, "never retried");
}

#[tokio::test]
async fn the_cursor_pages_on_within_the_tab() {
    let f = fixture().await;
    for i in 0..26 {
        f.inbox_notify("operator.mail", &format!("Note {i:02}"), false);
    }
    let (_, first) = f.page("/notifications?tab=all").await;
    assert!(first.contains("Note 25") && !first.contains("Note 00"), "{first}");
    let next = format!(
        r#"href="{}">Show older</a>"#,
        escaped("/notifications?tab=all&cursor=n2")
    );
    assert!(first.contains(&next), "{next} missing: {first}");
    let (_, second) = f.page("/notifications?tab=all&cursor=n2").await;
    assert!(second.contains("Note 00") && !second.contains("Note 25"), "{second}");
    assert!(
        second.contains(&format!(r#"href="{}">Newest</a>"#, escaped("/notifications?tab=all"))),
        "{second}"
    );
    let cursors: Vec<Value> = f
        .inbox_calls("/notifications/list")
        .iter()
        .map(|c| c.body["cursor"].clone())
        .collect();
    assert_eq!(cursors, vec![json!(""), json!("n2")]);
}

/// The shell's bell for `n` unread notifications: the nav entry's count.
fn bell(n: i64) -> String {
    format!(r#"Notifications<span class="count alert">{n}</span></a>"#)
}

#[tokio::test]
async fn the_bell_shows_the_unread_count_from_one_list_read_on_an_ordinary_signed_in_page() {
    let f = fixture().await;
    f.inbox_notify("operator.mail", "First unread", false);
    f.inbox_notify("operator.mail", "Old read", true);
    f.inbox_notify("operator.mail", "Second unread", false);
    for path in ["/locks".to_string(), format!("/r/{REPO}")] {
        let before = f.inbox_calls("/notifications/list").len();
        let (status, page) = f.page(&path).await;
        assert_eq!(status, StatusCode::OK, "{path}: {page}");
        assert!(
            page.contains(&bell(2)),
            "{path}: the bell carries the unread count: {page}"
        );
        assert!(
            page.contains(r#"aria-label="Notifications, 2 unread""#) && page.contains(r#"<span class="pip">"#),
            "{path}: {page}"
        );
        let calls = f.inbox_calls("/notifications/list");
        assert_eq!(calls.len(), before + 1, "{path}: one list call per page");
        let body = &calls.last().unwrap().body;
        assert_eq!(
            (&body["limit"], &body["unread_only"], &body["cursor"]),
            (&json!(4), &json!(1), &json!("")),
            "{path}: {body}"
        );
    }
}

#[tokio::test]
async fn no_unread_notification_draws_no_badge() {
    let f = fixture().await;
    f.inbox_notify("operator.mail", "Old read", true);
    let (status, page) = f.page("/locks").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        !page.contains(r#"class="count alert""#) && !page.contains(r#"class="pip""#),
        "a count of 0 draws no badge: {page}"
    );
    assert!(
        page.contains(r#"aria-label="Notifications""#),
        "the bell itself stays: {page}"
    );
}

#[tokio::test]
async fn a_failed_count_read_hides_the_badge_and_never_fails_the_page() {
    let f = fixture().await;
    f.inbox_notify("operator.mail", "Hidden", false);
    f.gateway.state.lock().unwrap().inbox_list_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    let (status, page) = f.page("/locks").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("My locks"), "{page}");
    assert!(
        !page.contains(r#"class="count alert""#) && !page.contains(r#"class="pip""#),
        "no badge from a failed read: {page}"
    );
    assert_eq!(f.inbox_calls("/notifications/list").len(), 1, "never retried");
}

#[tokio::test]
async fn the_notifications_page_takes_the_bell_from_its_own_list_read() {
    let f = fixture().await;
    f.inbox_notify("operator.mail", "First unread", false);
    f.inbox_notify("operator.mail", "Second unread", false);
    f.inbox_notify("operator.mail", "Old read", true);
    let (status, page) = f.page("/notifications?tab=all").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(
        f.inbox_calls("/notifications/list").len(),
        1,
        "one list call, the page's own"
    );
    assert!(
        page.contains(&bell(2)),
        "the bell carries the inbox's unread count: {page}"
    );
    assert!(
        page.contains(r#"<a class="top-btn" href="/notifications" aria-label="Notifications, 2 unread">"#),
        "the bell is a plain link here: {page}"
    );
    assert!(
        !page.contains("See all"),
        "no popover on the page that lists the inbox: {page}"
    );
}

#[tokio::test]
async fn a_signed_out_page_makes_no_inbox_call() {
    let f = fixture().await;
    f.inbox_notify("operator.mail", "Unread", false);
    for path in ["/", "/login"] {
        let (status, page) = f.signed_out_page(path).await;
        assert!(
            !page.contains(r#"aria-label="Notifications"#),
            "{path} {status}: no bell: {page}"
        );
    }
    assert!(f.inbox_calls("/notifications/list").is_empty(), "no inbox call");
}

/// The row of `title` on `page`, from its start up to the title.
fn row_to(page: &str, title: &str) -> String {
    let at = page.find(title).unwrap_or_else(|| panic!("{title} not shown: {page}"));
    let start = page[..at].rfind("<div class=\"n-row").unwrap();
    page[start..at].to_string()
}

/// The row of `title` on `page`, from the title to the next row.
fn row_from(page: &str, title: &str) -> String {
    let at = page.find(title).unwrap_or_else(|| panic!("{title} not shown: {page}"));
    let end = page[at..].find("<div class=\"n-row").map_or(page.len(), |end| at + end);
    page[at..end].to_string()
}

const AT_SIGN: &str = "M16 8v5a3 3 0 0 0 6 0v-1a10 10 0 1 0-4 8";
const BUBBLE: &str = "M5 6h14v9H9l-4 4z";
const BRANCH: &str = "M18 16V9a3 3 0 0 0-3-3h-4";
const CHECK: &str = "M5 12l5 5 9-10";
const MERGE: &str = "M6 8c0 4 4 4 10 4";
const BELL: &str = "M6 8a6 6 0 0 1 12 0c0 7 3 8 3 8H3s3-1 3-8";

#[tokio::test]
async fn the_chips_filter_the_list_and_each_link_keeps_the_tab_and_the_other_filter() {
    let f = fixture().await;
    let asked = f.inbox_notify("review.requested", "Asked MR", false);
    f.inbox_amend(&asked, json!({ "subject": f.mine, "actor_handle": "Bob#5678" }));
    f.inbox_notify("operator.mail", "Plain mail", false);

    let (status, page) = f.page("/notifications?tab=all").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    for label in ["Repository", "Reason"] {
        let chip = format!(
            r#"<button class="filter-chip add" type="button" data-pop-toggle aria-haspopup="menu" aria-expanded="false">{label}</button>"#
        );
        assert!(page.contains(&chip), "{chip} missing: {page}");
    }
    let game = format!(
        r#"href="{}">game</a>"#,
        escaped(&format!("/notifications?tab=all&repository={REPO}"))
    );
    assert!(
        page.contains(&game),
        "the repository option by name: {game} missing: {page}"
    );
    for (kind, label) in [
        ("review.requested", "Review requested"),
        ("review.mentioned", "Mentioned"),
        ("review.changes_requested", "Changes requested"),
    ] {
        let option = format!(
            r#"href="{}">{label}</a>"#,
            escaped(&format!("/notifications?tab=all&kind={kind}"))
        );
        assert!(page.contains(&option), "{option} missing: {page}");
    }
    let body = f.inbox_calls("/notifications/list").last().unwrap().body.clone();
    assert_eq!(
        (&body["repository"], &body["kind"]),
        (&json!(""), &json!("")),
        "no chip filters nothing: {body}"
    );

    let filtered = format!("/notifications?tab=all&repository={REPO}&kind=review.requested");
    let (status, page) = f.page(&filtered).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let body = f.inbox_calls("/notifications/list").last().unwrap().body.clone();
    assert_eq!(
        (&body["repository"], &body["kind"], &body["unread_only"]),
        (&json!(REPO), &json!("review.requested"), &json!(0)),
        "{body}"
    );
    assert!(page.contains("Asked MR") && !page.contains("Plain mail"), "{page}");
    let clear_repository = format!(
        r#"href="{}" aria-label="Clear the Repository filter">Repository: <b>game</b>"#,
        escaped("/notifications?tab=all&kind=review.requested")
    );
    assert!(page.contains(&clear_repository), "{clear_repository} missing: {page}");
    let clear_reason = format!(
        r#"href="{}" aria-label="Clear the Reason filter">Reason: <b>Review requested</b>"#,
        escaped(&format!("/notifications?tab=all&repository={REPO}"))
    );
    assert!(page.contains(&clear_reason), "{clear_reason} missing: {page}");
    let unread_tab = format!(
        r#"class="tab" href="{}">Unread"#,
        escaped(&format!(
            "/notifications?tab=unread&repository={REPO}&kind=review.requested"
        ))
    );
    assert!(page.contains(&unread_tab), "the tabs keep the filters: {page}");
    assert!(
        !page.contains(&format!("<b>{REPO}</b>")),
        "the chip shows the name, never the id: {page}"
    );
    assert_eq!(
        page.matches(&format!(r#"name="repository" value="{REPO}""#)).count(),
        2,
        "both forms carry the repository: {page}"
    );
    assert_eq!(
        page.matches(r#"name="kind" value="review.requested""#).count(),
        2,
        "both forms carry the kind: {page}"
    );

    let (_, page) = f.page("/notifications?kind=nonsense").await;
    let body = f.inbox_calls("/notifications/list").last().unwrap().body.clone();
    assert_eq!(body["kind"], json!(""), "an unknown kind filters nothing: {body}");
    assert!(page.contains("Plain mail"), "{page}");
}

#[tokio::test]
async fn the_forms_keep_the_filters_and_mark_all_as_read_stamps_only_the_filtered_rows() {
    let f = fixture().await;
    let asked = f.inbox_notify("review.requested", "Asked MR", false);
    f.inbox_amend(&asked, json!({ "subject": f.mine }));
    f.inbox_notify("operator.mail", "Plain mail", false);
    let back = format!("/notifications?tab=unread&repository={REPO}&kind=review.requested");

    let form = format!(
        "csrf={}&tab=unread&repository={REPO}&kind=review.requested&up_to=n1",
        f.csrf_token()
    );
    let (status, location, _) = f.inbox_post("/notifications/read", &form).await;
    assert_eq!(
        (status, location.as_deref()),
        (StatusCode::SEE_OTHER, Some(back.as_str()))
    );
    let calls = f.inbox_calls("/notifications/read");
    assert_eq!(calls.len(), 1, "sent once");
    assert_eq!(
        calls[0].body,
        json!({ "up_to": "n1", "repository": REPO, "kind": "review.requested" })
    );
    let (_, page) = f.page("/notifications").await;
    assert!(
        page.contains("Plain mail") && !page.contains("Asked MR"),
        "only the filtered row is read: {page}"
    );

    let path = format!("/notifications/{asked}/read");
    let (status, location, _) = f
        .inbox_post(
            &path,
            &format!(
                "csrf={}&tab=unread&repository={REPO}&kind=review.requested",
                f.csrf_token()
            ),
        )
        .await;
    assert_eq!(
        (status, location.as_deref()),
        (StatusCode::SEE_OTHER, Some(back.as_str())),
        "back to the filtered tab"
    );
}

#[tokio::test]
async fn rows_are_grouped_by_day_newest_first() {
    let f = fixture().await;
    let older = f.inbox_notify("operator.mail", "Older note", false);
    f.inbox_amend(&older, json!({ "created_at": "2020-01-20T09:00:00Z" }));
    let newer = f.inbox_notify("operator.mail", "Newer note", false);
    f.inbox_amend(&newer, json!({ "created_at": "2020-01-21T09:00:00Z" }));
    let newest = f.inbox_notify("operator.mail", "Newest note", false);
    f.inbox_amend(&newest, json!({ "created_at": "2020-01-21T10:00:00Z" }));
    let (status, page) = f.page("/notifications?tab=all").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let heading = |label: &str| format!(r#"<div class="tl-day" style="padding: 8px 14px 0">{label}</div>"#);
    let at = |text: &str| page.find(text).unwrap_or_else(|| panic!("{text} missing: {page}"));
    assert_eq!(
        page.matches(&heading("21 Jan 2020")).count(),
        1,
        "one heading per day: {page}"
    );
    assert_eq!(page.matches(&heading("20 Jan 2020")).count(), 1, "{page}");
    let order = [
        at(&heading("21 Jan 2020")),
        at("Newest note"),
        at("Newer note"),
        at(&heading("20 Jan 2020")),
        at("Older note"),
    ];
    assert!(
        order.windows(2).all(|w| w[0] < w[1]),
        "days and rows newest first: {order:?}: {page}"
    );
}

#[tokio::test]
async fn each_kind_draws_its_icon_and_a_review_request_offers_start_review() {
    let f = fixture().await;
    let add = |kind: &str, title: &str| {
        let id = f.inbox_notify(kind, title, false);
        f.inbox_amend(&id, json!({ "subject": f.mine, "actor_handle": "Bob#5678" }));
    };
    add("review.requested", "Asked MR");
    add("review.mentioned", "Mentioned MR");
    add("review.commented", "Talked MR");
    add("review.approved", "Approved MR");
    add("review.merged", "Merged MR");
    f.inbox_notify("operator.mail", "Plain mail", false);
    let (status, page) = f.page("/notifications?tab=all").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    for (title, tone, path) in [
        ("Asked MR", "info", BRANCH),
        ("Mentioned MR", "accent", AT_SIGN),
        ("Talked MR", "", BUBBLE),
        ("Approved MR", "ok", CHECK),
        ("Merged MR", "ok", MERGE),
        ("Plain mail", "", BELL),
    ] {
        let row = row_to(&page, title);
        assert!(
            row.contains(&format!(r#"<span class="n-ico {tone}">"#)) && row.contains(path),
            "{title}: {path} in tone {tone:?}: {row}"
        );
    }
    let start = format!(
        r#"<a class="btn sm primary" href="{}">Start review</a>"#,
        escaped(&format!("/r/{REPO}/mr/{}/files", f.mine))
    );
    assert!(row_from(&page, "Asked MR").contains(&start), "{start} missing: {page}");
    assert_eq!(page.matches("Start review").count(), 1, "a review request only: {page}");
}

#[tokio::test]
async fn the_bell_lists_the_four_newest_unread_rows_with_mark_all_and_see_all() {
    let f = fixture().await;
    f.inbox_notify("operator.mail", "Note 0", false);
    f.inbox_notify("operator.mail", "Old read", true);
    for i in 1..=3 {
        f.inbox_notify("operator.mail", &format!("Note {i}"), false);
    }
    let asked = f.inbox_notify("review.requested", "Asked MR", false);
    f.inbox_amend(&asked, json!({ "subject": f.mine, "actor_handle": "Bob#5678" }));
    let (status, page) = f.page("/locks").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let body = f.inbox_calls("/notifications/list").last().unwrap().body.clone();
    assert_eq!((&body["limit"], &body["unread_only"]), (&json!(4), &json!(1)), "{body}");
    let toggle = r#"<button class="top-btn" type="button" data-pop-toggle aria-label="Notifications, 5 unread" aria-haspopup="true" aria-expanded="false">"#;
    assert!(page.contains(toggle), "{toggle} missing: {page}");
    let start = page
        .find(r#"<div class="popover""#)
        .unwrap_or_else(|| panic!("no popover: {page}"));
    let popover = &page[start..start + page[start..].find("See all</a>").expect("See all") + 11];
    assert!(
        popover.contains(r#"<span class="dim small">5 unread</span>"#),
        "{popover}"
    );
    let at = |text: &str| {
        popover
            .find(text)
            .unwrap_or_else(|| panic!("{text} missing: {popover}"))
    };
    let order = [
        at(r#"<b>Bob#5678</b> requested your review on <span class="mono">!1</span>"#),
        at("Note 3"),
        at("Note 2"),
        at("Note 1"),
    ];
    assert!(order.windows(2).all(|w| w[0] < w[1]), "newest first: {popover}");
    assert!(
        !popover.contains("Note 0") && !popover.contains("Old read"),
        "four unread rows at most: {popover}"
    );
    assert_eq!(popover.matches(r#"<div class="pop-row">"#).count(), 4, "{popover}");
    assert!(
        popover.contains(BRANCH) && popover.contains(r#"<span class="n-ico info">"#),
        "the kind's icon: {popover}"
    );
    assert!(
        popover.contains(r#"action="/notifications/read""#) && popover.contains(r#"name="up_to" value="n6""#),
        "Mark all as read up to the newest: {popover}"
    );
    assert!(
        popover.contains(r#"<a class="btn sm" href="/notifications">See all</a>"#),
        "{popover}"
    );
}

#[tokio::test]
async fn an_empty_bell_says_so_and_offers_no_mark_all() {
    let f = fixture().await;
    f.inbox_notify("operator.mail", "Old read", true);
    let (status, page) = f.page("/locks").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let start = page
        .find(r#"<div class="popover""#)
        .unwrap_or_else(|| panic!("no popover: {page}"));
    let popover = &page[start..];
    assert!(
        popover.contains("No unread notifications") && popover.contains("See all"),
        "{popover}"
    );
    assert!(
        !popover[..popover.find("See all").unwrap()].contains("Mark all as read"),
        "{popover}"
    );
}

#[tokio::test]
async fn a_failed_bell_read_draws_the_plain_link() {
    let f = fixture().await;
    f.gateway.state.lock().unwrap().inbox_list_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    let (status, page) = f.page("/locks").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.contains(r#"<a class="top-btn" href="/notifications" aria-label="Notifications">"#),
        "{page}"
    );
    assert!(!page.contains("See all"), "{page}");
}

#[tokio::test]
async fn with_a_chip_set_mark_all_follows_the_shown_rows_and_the_counts_say_they_are_the_inboxs() {
    let f = fixture().await;
    let asked = f.inbox_notify("review.requested", "Read MR", true);
    f.inbox_amend(&asked, json!({ "subject": f.mine }));
    for title in ["Mail 1", "Mail 2", "Mail 3"] {
        f.inbox_notify("operator.mail", title, false);
    }

    let (status, page) = f.page("/notifications?tab=all&kind=review.requested").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("Read MR") && !page.contains("Mail 1"), "{page}");
    assert!(
        !page.contains("Mark all as read"),
        "the shown rows are all read, so nothing to stamp: {page}"
    );
    let badge = r#"<span class="count" title="3 unread in your inbox">3</span>"#;
    assert!(
        page.contains(badge),
        "the tab badge says it counts the whole inbox: {page}"
    );

    let (_, page) = f.page("/notifications?tab=all").await;
    assert!(
        page.contains("Mark all as read"),
        "unfiltered, the unread mails are shown: {page}"
    );
    assert!(
        page.contains(r#"<span class="count">3</span>"#),
        "unfiltered, the badge is the plain count: {page}"
    );

    let mine = f.inbox_notify("review.requested", "Unread MR", false);
    f.inbox_amend(&mine, json!({ "subject": f.mine }));
    let (_, page) = f.page("/notifications?tab=unread&kind=review.requested").await;
    assert!(page.contains("Unread MR") && !page.contains("Mail 1"), "{page}");
    assert!(page.contains("Mark all as read"), "an unread row is shown: {page}");
    assert!(
        page.contains(r#"<div class="tbl-foot">4 unread in your inbox<div"#),
        "the footer names the inbox count as such: {page}"
    );
    assert!(
        !page.contains(r#"<div class="tbl-foot">4 unread<div"#),
        "never as the filtered count: {page}"
    );

    let (_, page) = f.page("/notifications?tab=unread").await;
    assert!(
        page.contains(r#"<div class="tbl-foot">4 unread<div"#),
        "unfiltered, the footer is the plain count: {page}"
    );
}

#[tokio::test]
async fn a_row_in_a_repository_with_no_name_read_shows_unknown_repository_never_its_id() {
    let f = fixture().await;
    let unnamed = "ffffffffffffffffffffffffffffffff";
    let mail = f.inbox_notify("operator.mail", "Unnamed repository mail", false);
    f.inbox_amend(&mail, json!({ "repository": unnamed }));
    let named = f.inbox_notify("operator.mail", "Named repository mail", false);
    f.inbox_amend(&named, json!({ "repository": REPO }));
    let (status, page) = f.page("/notifications?tab=all").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let link = |id: &str, name: &str| format!(r#"<a class="mono" href="{}">{name}</a>"#, escaped(&format!("/r/{id}")));
    assert!(page.contains(&link(unnamed, "unknown repository")), "{page}");
    assert!(
        page.contains(&link(REPO, "game")),
        "a named repository keeps its name: {page}"
    );
    assert!(!page.contains(&format!(">{unnamed}<")), "the id is never shown: {page}");
    let (status, page) = f.page(&format!("/notifications?tab=all&repository={unnamed}")).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.contains("Repository: <b>unknown repository</b>"),
        "the chip says it in lower case too: {page}"
    );
    assert!(!page.contains("Unknown repository"), "{page}");
}

#[tokio::test]
async fn repository_names_that_cannot_be_read_mark_the_notifications_page_partial() {
    let f = fixture().await;
    let mail = f.inbox_notify("operator.mail", "Named repository mail", false);
    f.inbox_amend(&mail, json!({ "repository": REPO }));
    let (status, page) = f.page("/notifications").await;
    assert!(
        status == StatusCode::OK && !page.contains(crate::browse_pages::tests::STALE),
        "whole when read: {page}"
    );
    f.gateway.state.lock().unwrap().list_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    let (status, page) = f.page("/notifications").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("Repositories could not be read."), "{page}");
    assert!(
        page.contains(crate::browse_pages::tests::STALE),
        "unread names are partial: {page}"
    );
}

#[tokio::test]
async fn notifications_that_cannot_be_read_mark_the_notifications_page_partial() {
    let f = fixture().await;
    f.gateway.state.lock().unwrap().inbox_list_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    let (status, page) = f.page("/notifications").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.contains(crate::browse_pages::tests::STALE),
        "an unread inbox is partial: {page}"
    );
}

#[tokio::test]
async fn a_row_in_a_repository_past_the_first_page_of_names_shows_its_name_read_by_id() {
    let f = crate::merge_request_pages::tests::past_the_first_page_of_names().await;
    let mail = f.inbox_notify("operator.mail", "Past the first page", false);
    f.inbox_amend(&mail, json!({ "repository": REPO }));
    let (status, page) = f.page("/notifications").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.contains(">game<") && !page.contains(crate::repository_names::UNKNOWN_REPOSITORY),
        "{page}"
    );
    assert!(!page.contains(crate::browse_pages::tests::STALE), "{page}");
}

#[tokio::test]
async fn a_watched_push_and_merge_request_are_worded_and_linked_with_and_without_an_actor() {
    let f = fixture().await;
    let head = "7c2a91f0000000000000000000000000000000000000000000000000000000000";
    let add = |kind: &str, title: &str, fields: Value| {
        let id = f.inbox_notify(kind, title, false);
        f.inbox_amend(&id, fields);
    };
    add("repository.pushed", "release", json!({ "subject": head }));
    add(
        "repository.pushed",
        "main",
        json!({ "subject": head, "actor_handle": "Bob#5678" }),
    );
    add(
        "repository.merge_request_opened",
        "Unsigned MR",
        json!({ "subject": f.mine }),
    );
    add(
        "repository.merge_request_opened",
        "Signed MR",
        json!({ "subject": f.mine, "actor_handle": "Bob#5678" }),
    );
    let (status, page) = f.page("/notifications?tab=all").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let page = page.replace("&#x2f;", "/");

    let revision =
        format!(r#"<a class="mono" href="/r/{REPO}/rev/{head}">rev:7c2a91f</a> · you watch this repository · "#);
    for (branch, words) in [
        (
            "release",
            r#"<div class="t">New push to <span class="ref">release</span></div>"#,
        ),
        (
            "main",
            r#"<div class="t"><b>Bob#5678</b> pushed to <span class="ref">main</span></div>"#,
        ),
    ] {
        let row = row_to_end(&page, words);
        assert!(row.contains(&revision), "{branch}: {row}");
        assert!(row.contains("M12 19V6"), "{branch}: the push icon: {row}");
    }
    let mr = format!(r#"<span class="mr-id">!1</span> <a href="/r/{REPO}/mr/{}">"#, f.mine);
    for words in [
        format!(r#"<div class="t">New merge request {mr}Unsigned MR</a></div>"#),
        format!(r#"<div class="t"><b>Bob#5678</b> opened {mr}Signed MR</a></div>"#),
    ] {
        let row = row_to_end(&page, &words);
        assert!(row.contains("you watch this repository"), "{row}");
        assert!(
            row.contains(BRANCH) && row.contains(r#"<span class="n-ico info">"#),
            "{row}"
        );
    }

    let (status, page) = f.page("/locks").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    for words in [
        "New push to release",
        "<b>Bob#5678</b> pushed to main",
        r#"New merge request <span class="mono">!1</span>"#,
        r#"<b>Bob#5678</b> opened <span class="mono">!1</span>"#,
    ] {
        assert!(page.contains(words), "the bell: {words}: {page}");
    }
}

/// The row of `page` whose line starts with `words`, whole.
fn row_to_end<'a>(page: &'a str, words: &str) -> &'a str {
    let at = page.find(words).unwrap_or_else(|| panic!("{words} not shown: {page}"));
    let start = page[..at].rfind("<div class=\"n-row").unwrap();
    let end = page[at..].find("<div class=\"acts\">").unwrap() + at;
    &page[start..end]
}

/// The portal for a signed-in user with no grant on the public `demo`, which holds one unread watched push of theirs.
async fn watched_without_a_grant() -> (axum::Router, String, FakeIssuer, FakeGateway) {
    let fake = FakeLore::default();
    fake.state.lock().unwrap().public = vec![repository(PUBLIC_ONLY, "demo")];
    let issuer = FakeIssuer::start().await;
    let (app, _, cookie, gateway) = anonymous_portal(&issuer, &fake, true).await;
    {
        let mut state = gateway.state.lock().unwrap();
        state.reviews.caller_id = USER_ID.to_string();
        for title in ["main", "release"] {
            state.inbox.add(USER_ID, "repository.pushed", PUBLIC_ONLY, title, false);
        }
    }
    (app, cookie, issuer, gateway)
}

/// The bell's popover of `page`.
fn popover(page: &str) -> &str {
    let start = page
        .find(r#"<div class="popover""#)
        .unwrap_or_else(|| panic!("no popover: {page}"));
    &page[start..start + page[start..].find("See all</a>").expect("See all")]
}

#[tokio::test]
async fn a_non_members_watch_row_names_the_public_repository_on_the_page_and_in_the_bell() {
    let (app, cookie, _issuer, _gateway) = watched_without_a_grant().await;
    let (status, page) = anonymous_page(&app, "/notifications", Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let link = format!(
        r#"<a class="mono" href="{}">demo</a>"#,
        escaped(&format!("/r/{PUBLIC_ONLY}"))
    );
    assert_eq!(page.matches(&link).count(), 2, "both rows: {page}");
    assert!(!page.contains(UNKNOWN_REPOSITORY) && !page.contains(STALE), "{page}");

    let (status, page) = anonymous_page(&app, "/locks", Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let popover = popover(&page);
    for branch in ["main", "release"] {
        let line = format!(r#"New push to {branch} in <span class="mono">demo</span>"#);
        assert!(popover.contains(&line), "{line}: {popover}");
    }
}

#[tokio::test]
async fn a_repository_the_watcher_lost_access_to_stays_unknown_and_its_name_is_nowhere() {
    let (app, cookie, issuer, _gateway) = watched_without_a_grant().await;
    // The repository turned private: neither the user's exchange nor the anonymous client's is granted, while
    // loreserver still holds the record.
    issuer.set_public(&[]);
    for path in ["/notifications", "/locks"] {
        let (status, page) = anonymous_page(&app, path, Some(&cookie)).await;
        assert_eq!(status, StatusCode::OK, "{path}: {page}");
        assert!(page.contains(UNKNOWN_REPOSITORY), "{path}: {page}");
        assert!(!page.contains("demo"), "{path}: {page}");
        assert!(!page.contains(STALE), "a refusal is an answer: {path}: {page}");
    }
}
