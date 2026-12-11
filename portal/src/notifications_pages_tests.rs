//! The notifications page end to end over the fake gateway: the Unread and All tabs (one `notifications.list` call each,
//! the unread count on the Unread tab only), the review links (plus the file's anchor), the cursor, the inbox-unknown
//! state of a failed read, and the Mark as read and Mark all as read forms: CSRF first, one op call, 303 back to the
//! tab, a refusal's banner. Merge requests show as `!number` (one sequence for every repository) on a list, a page header and a row,
//! never as their id. The shell's bell: its unread count from one list read on an ordinary signed-in page (none
//! for a count of 0 or a failed read, which never fails the page), the notifications page's own read reused, and no
//! call for a signed-out page.

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};

use crate::fake_gateway::Call;
use crate::fake_issuer::PLAYER_ID;
use crate::merge_request_pages::tests::{fixture, Fixture, REPO};

/// `text` as minijinja escapes it in an attribute.
fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('/', "&#x2f;")
}

impl Fixture {
    /// Adds a notification of `kind` in `REPO` for the user; answers its id.
    fn inbox_notify(&self, kind: &str, title: &str, read: bool) -> String {
        let added = self.gateway.state.lock().unwrap().inbox.add(PLAYER_ID, kind, REPO, title, read);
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
    for (asked, on, shown) in [("", "unread", false), ("?tab=unread", "unread", false), ("?tab=nonsense", "unread", false), ("?tab=all", "all", true)] {
        let before = f.inbox_calls("/notifications/list").len();
        let (status, page) = f.page(&format!("/notifications{asked}")).await;
        assert_eq!(status, StatusCode::OK, "{asked}: {page}");
        let calls = f.inbox_calls("/notifications/list");
        assert_eq!(calls.len(), before + 1, "{asked}: one list call per page");
        let body = &calls.last().unwrap().body;
        assert_eq!(body["unread_only"], json!(i64::from(on == "unread")), "{asked}: {body}");
        assert_eq!(body["cursor"], json!(""), "{asked}");
        assert!(page.contains("First unread") && page.contains("Second unread"), "{asked}: {page}");
        assert_eq!(page.contains("Old read"), shown, "{asked}: the read row only on All: {page}");
        let tab = format!(r#"class="tab on" href="{}""#, escaped(&format!("/notifications?tab={on}")));
        assert!(page.contains(&tab), "{asked}: {tab} missing: {page}");
        let unread_tab = format!(r#"href="{}">Unread <span class="count">2</span></a>"#, escaped("/notifications?tab=unread"));
        assert!(page.contains(&unread_tab), "{asked}: the Unread tab carries the inbox's unread count: {page}");
        let all_tab = format!(r#"href="{}">All</a>"#, escaped("/notifications?tab=all"));
        assert!(page.contains(&all_tab), "{asked}: the All tab carries no count: {page}");
        let footer = page.replace(r#"aria-label="Notifications, 2 unread""#, "");
        assert_eq!(footer.contains("2 unread"), on == "unread", "{asked}: the footer count only on Unread: {page}");
        assert!(page.contains(r#"href="/notifications">"#) || page.contains(r#"href="&#x2f;notifications">"#), "{asked}: the nav entry: {page}");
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
    f.inbox_amend(&unnumbered, json!({ "subject": "00000000-0000-4000-8000-00000000dead", "actor_handle": "Bob#5678" }));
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
    assert!(!page.contains(r#">Maintenance tonight</a>"#), "a kind that is no review links nothing: {page}");
    let mine = f.gateway.state.lock().unwrap().reviews.merge_requests.iter().find(|m| m["id"] == f.mine.as_str()).unwrap()["number"].as_i64().unwrap();
    let numbered = format!(r#"commented on <span class="mr-id">!{mine}</span> <a href="{}">Commented MR</a>"#, escaped(&format!("{mr}/files")));
    assert!(page.contains(&numbered), "{numbered} missing: {page}");
    let bare = format!(r#"<a href="{}">Unnumbered MR</a>"#, escaped(&format!("/r/{REPO}/mr/00000000-0000-4000-8000-00000000dead")));
    assert!(page.contains(&bare), "{bare} missing: {page}");
    assert!(!page.contains("!0<"), "no row shows !0: {page}");
}

#[tokio::test]
async fn merge_requests_show_their_number_in_the_repository_and_never_the_id() {
    let f = fixture().await;
    // The fixture adds `mine` then `theirs` to REPO and `elsewhere` to OTHER: one counter numbers them !1, !2, !3.
    let numbers: Vec<(String, String, i64)> = f.gateway.state.lock().unwrap().reviews.merge_requests.iter()
        .map(|m| (m["title"].as_str().unwrap().to_string(), m["id"].as_str().unwrap().to_string(), m["number"].as_i64().unwrap()))
        .collect();
    let by_title = |title: &str| numbers.iter().find(|(t, _, _)| t == title).map(|(_, id, n)| (id.clone(), *n)).unwrap();
    let ((mine, one), (theirs, two), (_, other)) = (by_title("Mine open"), by_title("Theirs open"), by_title("Elsewhere open"));
    assert_eq!((mine.as_str(), one, two, other), (f.mine.as_str(), 1, 2, 3), "one sequence for every repository");
    let shown_as_id = |page: &str, id: &str| page.contains(&format!(">{id}<")) || page.contains(&format!("!{id}"));

    let (status, list) = f.page(&format!("/r/{REPO}/merge-requests")).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    for (id, n) in [(&mine, 1), (&theirs, 2)] {
        assert!(list.contains(&format!(r#"<span class="mono">!{n}</span>"#)), "!{n} missing: {list}");
        assert!(!shown_as_id(&list, id), "the list shows {id}: {list}");
    }

    let (status, page) = f.page(&f.path(&theirs)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains(r#"<span class="cur mono">!2</span>"#), "the crumb: {page}");
    assert!(page.contains(r#"Theirs open <span class="mr-id" style="font-size: 16px">!2</span></h1>"#), "the header: {page}");
    assert!(page.contains(r#"<dt>Id</dt><dd class="mono">!2</dd>"#), "the sidebar: {page}");
    assert!(!shown_as_id(&page, &theirs), "the page shows the id: {page}");

    let commented = f.inbox_notify("review.commented", "Theirs open", false);
    f.inbox_amend(&commented, json!({ "subject": theirs, "actor_handle": "Bob#5678" }));
    let (status, page) = f.page("/notifications?tab=all").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains(r#"commented on <span class="mr-id">!2</span>"#), "the row: {page}");
    assert!(!shown_as_id(&page, &theirs), "the row shows the id: {page}");
}

#[tokio::test]
async fn mark_as_read_checks_csrf_first_sends_once_and_answers_303_to_the_tab() {
    let f = fixture().await;
    let id = f.inbox_notify("operator.mail", "Read me", false);
    f.inbox_notify("operator.mail", "Leave me", false);
    let path = format!("/notifications/{id}/read");
    let (_, page) = f.page("/notifications?tab=all").await;
    assert!(page.contains(&format!(r#"action="{}""#, escaped(&path))), "the form: {page}");
    assert!(page.contains(&format!(r#"value="{}""#, f.csrf_token())), "the form carries the CSRF token: {page}");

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
    assert!(page.contains(r#"name="up_to" value="n2""#), "up_to is the page's newest: {page}");
    // A notification that arrives after the page was read stays unread.
    f.inbox_notify("operator.mail", "Gamma note", false);

    let (status, _, _) = f.inbox_post("/notifications/read", "tab=unread&up_to=n2").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "no CSRF token");
    assert!(f.inbox_calls("/notifications/read").is_empty(), "no call without the token");

    let (status, location, _) = f.inbox_post("/notifications/read", &format!("csrf={}&tab=unread&up_to=n2", f.csrf_token())).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location.as_deref(), Some("/notifications?tab=unread"));
    let calls = f.inbox_calls("/notifications/read");
    assert_eq!(calls.len(), 1, "sent once");
    assert_eq!(calls[0].body, json!({ "up_to": "n2", "repository": "", "kind": "" }));
    let (_, page) = f.page("/notifications").await;
    assert!(page.contains("Gamma note") && !page.contains("Alpha note") && !page.contains("Beta note"), "{page}");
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
    assert!(!page.contains(r#"<span class="count">"#), "no count from a failed read: {page}");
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
    let next = format!(r#"href="{}">Show older</a>"#, escaped("/notifications?tab=all&cursor=n2"));
    assert!(first.contains(&next), "{next} missing: {first}");
    let (_, second) = f.page("/notifications?tab=all&cursor=n2").await;
    assert!(second.contains("Note 00") && !second.contains("Note 25"), "{second}");
    assert!(second.contains(&format!(r#"href="{}">Newest</a>"#, escaped("/notifications?tab=all"))), "{second}");
    let cursors: Vec<Value> = f.inbox_calls("/notifications/list").iter().map(|c| c.body["cursor"].clone()).collect();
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
        assert!(page.contains(&bell(2)), "{path}: the bell carries the unread count: {page}");
        assert!(page.contains(r#"aria-label="Notifications, 2 unread""#) && page.contains(r#"<span class="pip">"#), "{path}: {page}");
        let calls = f.inbox_calls("/notifications/list");
        assert_eq!(calls.len(), before + 1, "{path}: one list call per page");
        let body = &calls.last().unwrap().body;
        assert_eq!((&body["limit"], &body["unread_only"], &body["cursor"]), (&json!(1), &json!(1), &json!("")), "{path}: {body}");
    }
}

#[tokio::test]
async fn no_unread_notification_draws_no_badge() {
    let f = fixture().await;
    f.inbox_notify("operator.mail", "Old read", true);
    let (status, page) = f.page("/locks").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(!page.contains(r#"class="count alert""#) && !page.contains(r#"class="pip""#), "a count of 0 draws no badge: {page}");
    assert!(page.contains(r#"aria-label="Notifications""#), "the bell itself stays: {page}");
}

#[tokio::test]
async fn a_failed_count_read_hides_the_badge_and_never_fails_the_page() {
    let f = fixture().await;
    f.inbox_notify("operator.mail", "Hidden", false);
    f.gateway.state.lock().unwrap().inbox_list_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    let (status, page) = f.page("/locks").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("My locks"), "{page}");
    assert!(!page.contains(r#"class="count alert""#) && !page.contains(r#"class="pip""#), "no badge from a failed read: {page}");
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
    assert_eq!(f.inbox_calls("/notifications/list").len(), 1, "one list call, the page's own");
    assert!(page.contains(&bell(2)), "the bell carries the inbox's unread count: {page}");
}

#[tokio::test]
async fn a_signed_out_page_makes_no_inbox_call() {
    let f = fixture().await;
    f.inbox_notify("operator.mail", "Unread", false);
    for path in ["/", "/login"] {
        let (status, page) = f.signed_out_page(path).await;
        assert!(!page.contains(r#"aria-label="Notifications"#), "{path} {status}: no bell: {page}");
    }
    assert!(f.inbox_calls("/notifications/list").is_empty(), "no inbox call");
}
