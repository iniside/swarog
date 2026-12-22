//! The merge request Files changed page: the diff from the fork point, its threads placed by (file, side, line) on the
//! rendered source head, and what it says when it cannot show everything.

use axum::http::StatusCode;
use lore_wire::lore::model::v1::{Address, Fragment};
use lore_wire::lore::thin_client::v1::revision_diff_response::Payload;
use lore_wire::lore::thin_client::v1::{Action, DiffChange, NodeType, RevisionDiffResponse};
use serde_json::json;
use tonic::codegen::Bytes;
use tonic::Code;

use crate::fake_gateway::review::NOW;
use crate::fake_issuer::{HANDLE, USER_ID};
use crate::gateway::LOCK_PAGE;
use crate::lore::history::DIFF_CAP;
use crate::merge_request_files::VIEWED_PAGE;
use crate::merge_request_pages::tests::{
    change, encoded, escaped, fixture, sig_hex, tabs, Fixture, BOB, BOB_HANDLE, OTHER, REPO,
};

pub(crate) const OLD: u8 = 0xa1;
pub(crate) const NEW: u8 = 0xb2;

/// `l1`..`l20`, line 10 replaced by `L10 new` on the new side.
pub(crate) fn text(new: bool) -> Vec<u8> {
    (1..=20)
        .map(|i| {
            if new && i == 10 {
                "L10 new\n".to_string()
            } else {
                format!("l{i}\n")
            }
        })
        .collect::<String>()
        .into_bytes()
}

/// A modified text file at `path` whose sides read [`text`].
pub(crate) fn modified(path: &str) -> RevisionDiffResponse {
    let address = |n: u8| {
        Some(Address {
            hash: Bytes::from(vec![n; 2]),
            context: Bytes::new(),
        })
    };
    let change = DiffChange {
        path: path.to_string(),
        action: Action::Keep as i32,
        node_type: NodeType::File as i32,
        content_from: address(OLD),
        content_to: address(NEW),
        ..Default::default()
    };
    RevisionDiffResponse {
        payload: Some(Payload::Change(change)),
    }
}

/// `mine` with its source at revision 5, forked from main at 2, its base head 1, and `src/a.txt` modified.
pub(crate) async fn setup() -> Fixture {
    let f = fixture().await;
    f.source(5, Some(("main", 2)));
    f.set(&f.mine, "base_head", json!(sig_hex(1)));
    let mut state = f.lore.state.lock().unwrap();
    state.diff = vec![modified("src/a.txt")];
    for (hash, new) in [(OLD, false), (NEW, true)] {
        let bytes = text(new);
        let size = bytes.len();
        state.blobs.insert(
            vec![hash; 2],
            (
                Fragment {
                    flags: 0,
                    size_payload: size as _,
                    size_content: size as _,
                },
                bytes,
            ),
        );
    }
    drop(state);
    f
}

impl Fixture {
    /// A top-level comment by the user on `mine`'s `file` at `line` of `side` at `revision`.
    pub(crate) fn line_comment(&self, body: &str, file: &str, line: i64, side: &str, revision: &str) {
        let mut state = self.gateway.state.lock().unwrap();
        let comments = state.reviews.comments.entry(self.mine.clone()).or_default();
        let id = format!("00000000-0000-4000-9000-{:012x}", comments.len() + 1);
        comments.push(json!({
            "id": id, "author_id": USER_ID, "author_handle": HANDLE, "body": body, "file": file, "line": line,
            "side": side, "revision": revision, "thread_root": "", "resolved": 0, "created_at": NOW,
        }));
    }

    pub(crate) async fn files(&self) -> (StatusCode, String) {
        self.page(&format!("{}/files", self.path(&self.mine))).await
    }

    /// The page with the comment form on `src/a.txt` that `query` (`line=..&side=..`) asks for.
    pub(crate) async fn files_at(&self, query: &str) -> (StatusCode, String) {
        self.page(&format!(
            "{}/files?file={}&{query}",
            self.path(&self.mine),
            encoded("src/a.txt")
        ))
        .await
    }

    /// The bodies of the review calls to `op` ("comments", "viewed") of `mine`.
    pub(crate) fn sent(&self, op: &str) -> Vec<serde_json::Value> {
        let path = format!("/review/merge-requests/{}/{op}", self.mine);
        self.gateway
            .calls()
            .into_iter()
            .filter(|c| c.path == path)
            .map(|c| c.body)
            .collect()
    }

    /// The caller's viewed mark on `mine`'s `file`.
    fn mark(&self, file: &str) -> Option<String> {
        self.gateway
            .state
            .lock()
            .unwrap()
            .reviews
            .viewed
            .get(&(self.mine.clone(), file.to_string()))
            .cloned()
    }

    fn set_mark(&self, file: &str, revision: &str) {
        let key = (self.mine.clone(), file.to_string());
        self.gateway
            .state
            .lock()
            .unwrap()
            .reviews
            .viewed
            .insert(key, revision.to_string());
    }
}

/// The viewed form of the file's head: from its `<form` to its `</form>`; empty when none.
fn viewed_form(body: &str) -> &str {
    let Some(action) = body.find(r#"/files/viewed""#) else {
        return "";
    };
    let rest = &body[body[..action].rfind("<form").unwrap_or(action)..];
    &rest[..rest.find("</form>").map_or(rest.len(), |end| end + "</form>".len())]
}

/// The table row that follows the diff row showing `text`: its threads row when it has threads.
fn after_row<'a>(body: &'a str, text: &str) -> &'a str {
    let marker = format!(r#"<td class="c">{text}</td></tr>"#);
    let at = body.find(&marker).unwrap_or_else(|| panic!("no row {text}: {body}")) + marker.len();
    let rest = &body[at..];
    let next = rest.find("<tr").map_or("", |start| &rest[start..]);
    &next[..next.find("</tr>").map_or(next.len(), |end| end + "</tr>".len())]
}

/// The block of threads listed above the file under `class` ("outdated", "file-level", "unplaced"); empty when none.
fn above<'a>(body: &'a str, class: &str) -> &'a str {
    let Some(start) = body.find(&format!(r#"<div class="above {class}">"#)) else {
        return "";
    };
    let rest = &body[start + 1..];
    let end = [rest.find(r#"<div class="above "#), rest.find(r#"<table class="dv">"#)]
        .into_iter()
        .flatten()
        .min();
    &body[start..start + 1 + end.unwrap_or(rest.len())]
}

#[tokio::test]
async fn a_thread_sits_under_the_row_of_its_side_and_line() {
    let f = setup().await;
    f.line_comment("On the added line", "src/a.txt", 10, "new", &sig_hex(5));
    f.line_comment("On the deleted line", "src/a.txt", 10, "old", &sig_hex(5));
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(r#"<span class="path grow">src&#x2f;a.txt</span>"#),
        "{body}"
    );
    let added = after_row(&body, "L10 new");
    assert!(
        added.starts_with(r#"<tr class="threads">"#) && added.contains("On the added line"),
        "{added}"
    );
    assert!(!added.contains("On the deleted line"), "{added}");
    let deleted = after_row(&body, "l10");
    assert!(
        deleted.starts_with(r#"<tr class="threads">"#) && deleted.contains("On the deleted line"),
        "{deleted}"
    );
    assert!(!deleted.contains("On the added line"), "{deleted}");
    assert!(
        !after_row(&body, "l9").contains("threads"),
        "a context row with no thread has none"
    );
}

#[tokio::test]
async fn a_thread_on_another_revision_is_listed_above_its_file_as_outdated() {
    let f = setup().await;
    f.line_comment("On an older head", "src/a.txt", 10, "new", &sig_hex(4));
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(above(&body, "outdated").contains("On an older head"), "{body}");
    assert!(
        !after_row(&body, "L10 new").contains("On an older head"),
        "an outdated thread on today's line: {body}"
    );
}

#[tokio::test]
async fn a_thread_on_line_zero_is_listed_above_its_file_as_file_level() {
    let f = setup().await;
    f.line_comment("On the whole file", "src/a.txt", 0, "", &sig_hex(5));
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(above(&body, "file-level").contains("On the whole file"), "{body}");
    assert!(
        above(&body, "outdated").is_empty() && above(&body, "unplaced").is_empty(),
        "{body}"
    );
}

#[tokio::test]
async fn a_thread_no_rendered_row_or_diff_shows_is_listed_never_dropped() {
    let f = setup().await;
    f.line_comment("Outside the hunks", "src/a.txt", 2, "new", &sig_hex(5));
    f.line_comment("Past the end", "src/a.txt", 99, "old", &sig_hex(5));
    f.line_comment("On a file not diffed", "gone.txt", 3, "new", &sig_hex(5));
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let unplaced = above(&body, "unplaced");
    assert!(
        unplaced.contains("Outside the hunks") && unplaced.contains("Past the end"),
        "{body}"
    );
    let elsewhere = body
        .find("Threads on files with no diff shown")
        .map_or("", |at| &body[at..]);
    assert!(elsewhere.contains("On a file not diffed"), "{body}");
}

#[tokio::test]
async fn without_a_fork_point_the_diff_starts_at_the_base_head_and_says_so() {
    let f = setup().await;
    f.lore
        .state
        .lock()
        .unwrap()
        .branches
        .retain(|b| b.name != "feature/mine");
    f.source(5, None);
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("is unknown: the changes are compared with the revision the merge request was opened on"),
        "{body}"
    );
    assert!(body.contains("L10 new"), "{body}");
}

#[tokio::test]
async fn a_cut_diff_says_so() {
    let f = setup().await;
    f.lore.state.lock().unwrap().diff = (0..=DIFF_CAP).map(|i| change(&format!("file{i}"))).collect();
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("Only the first 1,000 changes are shown: the diff was cut at 1,000."),
        "{body}"
    );
    assert!(
        tabs(&body).contains(r#"Files changed <span class="count">1,000+</span></a>"#),
        "{body}"
    );
    assert!(
        !body.contains(" viewed</span>"),
        "no viewed count of a cut diff: {body}"
    );
}

#[tokio::test]
async fn a_diff_that_cannot_be_read_is_a_notice_never_no_files() {
    let f = setup().await;
    f.chain(2, 5);
    f.lore.state.lock().unwrap().refuse_method = Some(("RevisionDiff", Code::Internal));
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("The changes could not be read right now"), "{body}");
    assert!(
        !body.contains("No files changed"),
        "a failure shown as an empty diff: {body}"
    );
    assert!(
        body.contains(crate::browse_pages::tests::STALE),
        "an unread diff is partial: {body}"
    );
}

#[tokio::test]
async fn the_files_of_an_unreadable_or_unnamed_repository_are_not_found() {
    let f = setup().await;
    f.gateway.state.lock().unwrap().reviews.unreadable = vec![REPO.to_string()];
    let (status, _) = f.files().await;
    assert_eq!(status, StatusCode::NOT_FOUND, "an unreadable repository");
    let (status, _) = f.page(&format!("/r/{OTHER}/mr/{}/files", f.mine)).await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "a merge request of REPO under OTHER's URL"
    );
}

#[tokio::test]
async fn the_page_shows_the_tabs_with_files_changed_on() {
    let f = setup().await;
    f.chain(2, 5);
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let href = escaped(&f.path(&f.mine));
    let tabs = tabs(&body);
    let on = format!(r#"<a class="tab on" href="{href}/files">Files changed <span class="count">1</span></a>"#);
    assert!(tabs.contains(&on), "{tabs}");
    assert!(tabs.contains(r#"Revisions <span class="count">3</span></a>"#), "{tabs}");
    assert!(
        body.contains(r#"wants to merge 3 revisions from <span class="ref">feature&#x2f;mine</span>"#),
        "{body}"
    );
    assert_eq!(tabs.matches(" on\"").count(), 1, "one tab on: {tabs}");
    assert!(
        !body.contains(crate::browse_pages::tests::STALE),
        "a full read is not partial: {body}"
    );
    let number = f.number_of(&f.mine);
    let crumb = format!(r#"<span class="sep">/</span><span class="cur mono">!{number}</span>"#);
    assert!(body.contains(&crumb), "the crumbs end on the merge request: {body}");
    assert!(
        !body.contains(r#"<span class="cur">Files changed</span>"#),
        "no Files changed crumb tail: {body}"
    );
    let header = format!(r#"Mine open <span class="mr-id" style="font-size: 16px">!{number}</span></h1>"#);
    assert!(body.contains(&header), "the header {header} missing: {body}");
}

/// The form under a row, the row after the threads row when it has threads.
fn form_after<'a>(body: &'a str, text: &str) -> &'a str {
    let next = after_row(body, text);
    if next.starts_with(r#"<tr class="threads">"#) {
        let at = body.find(next).unwrap() + next.len();
        return after_row_at(&body[at..]);
    }
    next
}

/// The first table row of `rest`.
fn after_row_at(rest: &str) -> &str {
    let next = rest.find("<tr").map_or("", |start| &rest[start..]);
    &next[..next.find("</tr>").map_or(next.len(), |end| end + "</tr>".len())]
}

#[tokio::test]
async fn a_comment_link_renders_the_form_under_the_row_of_its_side_and_line() {
    let f = setup().await;
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let files = escaped(&format!("{}/files", f.path(&f.mine)));
    let link = format!("{files}?file={}&line=10&side=new#c", encoded("src/a.txt"));
    assert!(!body.contains(r#"id="c""#), "no form without a query: {body}");
    assert!(body.contains(&format!(r#"<a href="{link}">comment</a>"#)), "{body}");
    assert!(
        body.contains(&format!(
            r#"<a href="{files}?file={}&line=10&side=old#c">comment</a>"#,
            encoded("src/a.txt")
        )),
        "{body}"
    );

    let (status, body) = f.files_at("line=10&side=new").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let form = form_after(&body, "L10 new");
    assert!(form.starts_with(r#"<tr class="line-form">"#), "{form}");
    let revision = format!(r#"name="revision" value="{}""#, sig_hex(5));
    for field in [
        r#"name="line" value="10""#,
        r#"name="side" value="new""#,
        r#"name="file" value="src&#x2f;a.txt""#,
        &revision,
    ] {
        assert!(form.contains(field), "{field}: {form}");
    }
    assert!(
        !form_after(&body, "l10").starts_with(r#"<tr class="line-form">"#),
        "one form, under the new row: {body}"
    );

    let (status, body) = f.files_at("line=10&side=old").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let form = form_after(&body, "l10");
    assert!(
        form.starts_with(r#"<tr class="line-form">"#) && form.contains(r#"name="side" value="old""#),
        "{body}"
    );
    assert!(
        !form_after(&body, "L10 new").starts_with(r#"<tr class="line-form">"#),
        "one form, under the old row: {body}"
    );

    for query in ["line=99&side=new", "line=2&side=new", "line=10&side=both"] {
        let (status, body) = f.files_at(query).await;
        assert_eq!(status, StatusCode::OK, "{query}: {body}");
        assert!(
            !body.contains(r#"id="c""#),
            "{query}: a line no row shows has no form: {body}"
        );
    }
}

#[tokio::test]
async fn a_line_comment_posts_its_file_line_side_and_revision_and_redirects() {
    let f = setup().await;
    let form = format!(
        "file={}&line=10&side=new&revision={}&body=Looks+off",
        encoded("src/a.txt"),
        sig_hex(5)
    );
    let location = f.redirect(&f.mine, "files/comment", &form).await;
    assert_eq!(location, format!("{}/files#c", f.path(&f.mine)));
    let sent = f.sent("comments");
    assert_eq!(sent.len(), 1, "sent once: {sent:?}");
    let sent = &sent[0];
    assert_eq!(
        (
            &sent["file"],
            &sent["line"],
            &sent["side"],
            &sent["revision"],
            &sent["body"],
            &sent["thread_root"]
        ),
        (
            &json!("src/a.txt"),
            &json!(10),
            &json!("new"),
            &json!(sig_hex(5)),
            &json!("Looks off"),
            &json!("")
        ),
    );
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        after_row(&body, "L10 new").contains("Looks off"),
        "the new thread under its row: {body}"
    );
}

#[tokio::test]
async fn a_comment_on_the_file_posts_line_zero() {
    let f = setup().await;
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let files = escaped(&format!("{}/files", f.path(&f.mine)));
    let link = format!(
        r#"<a class="btn sm ghost" href="{files}?file={}&line=0#c">Comment on file</a>"#,
        encoded("src/a.txt")
    );
    assert!(body.contains(&link), "{body}");
    let (status, body) = f.files_at("line=0").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let form = above(&body, "line-form");
    assert!(
        form.contains(r#"id="c""#)
            && form.contains(r#"name="line" value="0""#)
            && form.contains(r#"name="side" value="""#),
        "{body}"
    );

    let form = format!(
        "file={}&line=0&side=&revision={}&body=Whole+file",
        encoded("src/a.txt"),
        sig_hex(5)
    );
    f.redirect(&f.mine, "files/comment", &form).await;
    let sent = f.sent("comments");
    assert_eq!(
        (&sent[0]["line"], &sent[0]["side"], &sent[0]["file"]),
        (&json!(0), &json!(""), &json!("src/a.txt"))
    );
    let (_, body) = f.files().await;
    assert!(above(&body, "file-level").contains("Whole file"), "{body}");
}

#[tokio::test]
async fn a_form_without_the_sessions_csrf_token_is_refused_with_no_call() {
    let f = setup().await;
    let base = format!("/r/{REPO}/mr/{}/files", f.mine);
    let comment = format!("file=a&line=1&side=new&revision={}&body=x", sig_hex(5));
    let viewed = format!("file=a&revision={}&viewed=true", sig_hex(5));
    let calls = f.review_calls().len();
    for (op, form) in [("comment", &comment), ("viewed", &viewed)] {
        let (status, _) = f.post_raw(&format!("{base}/{op}"), form).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{op} without a token");
        let (status, _) = f.post_raw(&format!("{base}/{op}"), &format!("csrf=wrong&{form}")).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{op} with another token");
    }
    assert_eq!(
        f.review_calls().len(),
        calls,
        "a refused form calls nothing: {:?}",
        f.review_calls()
    );
}

#[tokio::test]
async fn a_refused_comment_shows_the_page_with_its_banner_and_the_text() {
    let f = setup().await;
    f.gateway.state.lock().unwrap().reviews.write_refusal = Some((StatusCode::CONFLICT, "merge request is not open"));
    let form = format!(
        "csrf={}&file={}&line=10&side=new&revision={}&body=Kept+%3Ctext%3E",
        f.session.csrf,
        encoded("src/a.txt"),
        sig_hex(5)
    );
    let (status, body) = f
        .post_raw(&format!("/r/{REPO}/mr/{}/files/comment", f.mine), &form)
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.contains("Merge request is not open."), "{body}");
    let row = form_after(&body, "L10 new");
    assert!(
        row.starts_with(r#"<tr class="line-form">"#) && row.contains("Kept &lt;text&gt;</textarea>"),
        "{body}"
    );
    let files = escaped(&format!("{}/files?", f.path(&f.mine)));
    assert!(
        body.contains(&format!(r#"<a href="{files}file="#)),
        "the comment links name the page, not the POST URL: {body}"
    );
    assert!(
        !body.contains(r#"href="?"#),
        "no link relative to /files/comment: {body}"
    );
}

#[tokio::test]
async fn a_file_shows_viewed_changed_since_viewed_or_not() {
    let f = setup().await;
    let (_, body) = f.files().await;
    let form = viewed_form(&body);
    assert!(
        form.contains(r#"name="viewed" value="true""#) && form.contains("Mark viewed"),
        "{form}"
    );
    assert!(
        !form.contains("Viewed</button>") && !form.contains("Changed since viewed"),
        "{form}"
    );

    f.set_mark("src/a.txt", &sig_hex(5));
    let (_, body) = f.files().await;
    let form = viewed_form(&body);
    assert!(
        form.contains(r#"<path d="M5 12l5 5 9-10"></path></svg>Viewed</button>"#)
            && form.contains(r#"name="viewed" value="false""#),
        "{form}"
    );
    assert!(
        !form.contains("Unmark viewed") && !form.contains("badge viewed"),
        "the button replaces the badge: {form}"
    );

    f.set_mark("src/a.txt", &sig_hex(4));
    let (_, body) = f.files().await;
    let form = viewed_form(&body);
    assert!(
        form.contains("Changed since viewed") && form.contains(r#"name="viewed" value="true""#),
        "{form}"
    );
    let reads = f
        .gateway
        .calls()
        .into_iter()
        .filter(|c| c.path.ends_with("/viewed/list"))
        .count();
    assert_eq!(reads, 3, "one viewedFiles read per page view");
}

#[tokio::test]
async fn the_viewed_form_marks_at_the_rendered_head_and_unmarks() {
    let f = setup().await;
    let (_, body) = f.files().await;
    assert!(
        viewed_form(&body).contains(&format!(r#"name="revision" value="{}""#, sig_hex(5))),
        "{body}"
    );
    let location = f
        .redirect(
            &f.mine,
            "files/viewed",
            &format!("file={}&revision={}&viewed=true", encoded("src/a.txt"), sig_hex(5)),
        )
        .await;
    assert_eq!(location, format!("{}/files", f.path(&f.mine)));
    assert_eq!(f.mark("src/a.txt"), Some(sig_hex(5)));
    f.redirect(
        &f.mine,
        "files/viewed",
        &format!("file={}&revision={}&viewed=false", encoded("src/a.txt"), sig_hex(5)),
    )
    .await;
    assert_eq!(f.mark("src/a.txt"), None);
    assert_eq!(f.sent("viewed").len(), 2, "each form sent once");
}

#[tokio::test]
async fn viewed_marks_that_cannot_be_read_are_a_notice() {
    let f = setup().await;
    // Revisions back to a fork point: the page's other reads are whole.
    f.chain(2, 5);
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.review_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
        // The viewed marks' read alone: the shell's counts and review.get ask for other pages.
        state.review_status_when = Some(|body| body["limit"] == 100 && body.get("state").is_none());
    }
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("Which files you viewed could not be read right now."),
        "{body}"
    );
    assert!(
        body.contains(crate::browse_pages::tests::STALE),
        "unread viewed marks are partial: {body}"
    );
    assert!(viewed_form(&body).is_empty(), "no viewed state shown: {body}");
    assert!(!body.contains(" viewed</span>"), "no viewed count: {body}");
    assert!(body.contains("L10 new"), "the diff still shows: {body}");
}

/// A rename of `a.txt` to `b.txt` in place of `src/a.txt`'s change.
fn rename(f: &Fixture) {
    let RevisionDiffResponse {
        payload: Some(Payload::Change(mut change)),
    } = modified("b.txt")
    else {
        unreachable!()
    };
    change.path_from = "a.txt".to_string();
    change.action = Action::Move as i32;
    f.lore.state.lock().unwrap().diff = vec![RevisionDiffResponse {
        payload: Some(Payload::Change(change)),
    }];
}

#[tokio::test]
async fn a_renamed_file_comments_and_marks_viewed_on_its_new_path() {
    let f = setup().await;
    rename(&f);
    let (status, body) = f
        .page(&format!("{}/files?file=b.txt&line=10&side=new", f.path(&f.mine)))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("a.txt → b.txt"), "the head shows the rename: {body}");
    let form = form_after(&body, "L10 new");
    assert!(form.contains(r#"name="file" value="b.txt""#), "{form}");
    assert!(viewed_form(&body).contains(r#"name="file" value="b.txt""#), "{body}");

    let form = format!("file=b.txt&line=10&side=new&revision={}&body=On+b", sig_hex(5));
    f.redirect(&f.mine, "files/comment", &form).await;
    assert_eq!(f.sent("comments")[0]["file"], json!("b.txt"));
    let (_, body) = f.files().await;
    assert!(after_row(&body, "L10 new").contains("On b"), "{body}");

    f.set_mark("b.txt", &sig_hex(5));
    let (_, body) = f.files().await;
    let form = viewed_form(&body);
    assert!(
        form.contains(r#"<path d="M5 12l5 5 9-10"></path></svg>Viewed</button>"#)
            && form.contains(r#"name="file" value="b.txt""#),
        "{form}"
    );
    assert!(
        !form.contains("Unmark viewed") && !form.contains("badge viewed"),
        "the button replaces the badge: {form}"
    );
}

#[tokio::test]
async fn a_viewed_form_without_its_flag_is_refused_with_no_call() {
    let f = setup().await;
    let form = format!(
        "csrf={}&file={}&revision={}",
        f.session.csrf,
        encoded("src/a.txt"),
        sig_hex(5)
    );
    let (status, body) = f
        .post_raw(&format!("/r/{REPO}/mr/{}/files/viewed", f.mine), &form)
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("Viewed must be true or false."), "{body}");
    assert!(f.sent("viewed").is_empty(), "no call: {:?}", f.sent("viewed"));
    assert_eq!(f.mark("src/a.txt"), None);
}

#[tokio::test]
async fn the_fake_refuses_a_file_path_over_reviews_cap_as_review_does() {
    let f = setup().await;
    let long = "f".repeat(1_025);
    let comment = format!(
        "csrf={}&file={long}&line=0&side=&revision={}&body=x",
        f.session.csrf,
        sig_hex(5)
    );
    let viewed = format!(
        "csrf={}&file={long}&revision={}&viewed=true",
        f.session.csrf,
        sig_hex(5)
    );
    for (op, form) in [("comment", &comment), ("viewed", &viewed)] {
        let (status, body) = f.post_raw(&format!("/r/{REPO}/mr/{}/files/{op}", f.mine), form).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{op}: {body}");
        assert!(body.contains("File exceeds 1024 bytes."), "{op}: {body}");
    }
    assert!(f
        .gateway
        .state
        .lock()
        .unwrap()
        .reviews
        .comments
        .get(&f.mine)
        .is_none_or(Vec::is_empty));
    assert_eq!(f.mark(&long), None);
}

#[tokio::test]
async fn the_changed_files_rows_are_link_targets_marked_when_selected() {
    let f = setup().await;
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(".fl-row:target { background: var(--selected); }"),
        "{body}"
    );
    assert!(body.contains(r#"<div class="fl-row" id="file-1">"#), "{body}");
    assert!(
        body.contains(r##"<span class="p" title="src&#x2f;a.txt"><a href="#file-1" style="color: inherit">a.txt</a>"##),
        "{body}"
    );
    assert!(!body.contains(r#"id="file-2""#), "one target per changed file: {body}");
}

/// Binary (non-UTF-8) blobs of `before` and `after` bytes under the hashes [`OLD`] and [`NEW`].
fn binary_blobs(f: &Fixture, before: usize, after: usize) {
    let mut state = f.lore.state.lock().unwrap();
    for (hash, len) in [(OLD, before), (NEW, after)] {
        let bytes = vec![0xff; len];
        state.blobs.insert(
            vec![hash; 2],
            (
                Fragment {
                    flags: 0,
                    size_payload: len as _,
                    size_content: len as _,
                },
                bytes,
            ),
        );
    }
}

#[tokio::test]
async fn a_modified_asset_shows_its_size_change_in_the_file_head() {
    let f = setup().await;
    binary_blobs(&f, 2_048, 5_000);
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let size = format!(
        r#"<span class="sizechg">{} → {}</span>"#,
        crate::pages::size(2_048),
        crate::pages::size(5_000)
    );
    assert!(body.contains(&size), "{size} missing: {body}");
    assert!(!body.contains("sizechg chg"), "a modified asset is not new: {body}");
}

#[tokio::test]
async fn a_new_asset_shows_new_and_its_size_in_the_file_head() {
    let f = setup().await;
    binary_blobs(&f, 1, 3_000);
    let RevisionDiffResponse {
        payload: Some(Payload::Change(mut change)),
    } = modified("art/hero.psd")
    else {
        unreachable!()
    };
    change.action = Action::Add as i32;
    change.content_from = None;
    f.lore.state.lock().unwrap().diff = vec![RevisionDiffResponse {
        payload: Some(Payload::Change(change)),
    }];
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let size = format!(
        r#"<span class="sizechg chg"><span class="a">new · {}</span></span>"#,
        crate::pages::size(3_000)
    );
    assert!(body.contains(&size), "{size} missing: {body}");
}

#[tokio::test]
async fn the_files_past_the_diffed_ones_are_counted_below_them() {
    let f = setup().await;
    f.lore.state.lock().unwrap().diff = (0..21).map(|i| modified(&format!("file{i}.txt"))).collect();
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("1 more file below the first 20, listed in Changed files without a diff."),
        "{body}"
    );
    assert!(
        !body.contains("Diffs are shown for the first"),
        "the old banner is gone: {body}"
    );
}

/// A lock on `path` of `feature/mine` held by `owner` (id, handle) since `NOW`.
fn lock(path: &str, owner: (&str, &str), stale: bool) -> serde_json::Value {
    json!({ "branch": "feature/mine", "path": path, "owner_id": owner.0, "owner_handle": owner.1, "locked_at": NOW, "stale": stale })
}

/// The part of `body` that shows `src/a.txt`'s diff.
fn file_part(body: &str) -> &str {
    let head = format!(r#"<span class="path grow">{}</span>"#, escaped("src/a.txt"));
    &body[body.find(&head).unwrap_or_else(|| panic!("no src/a.txt diff: {body}"))..]
}

#[tokio::test]
async fn another_users_stale_lock_on_a_file_is_a_warn_banner_over_the_viewers_own() {
    let f = setup().await;
    f.gateway.state.lock().unwrap().locks = vec![
        lock("/src/a.txt", (BOB, BOB_HANDLE), true),
        lock("src/a.txt", (USER_ID, HANDLE), false),
    ];
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let part = file_part(&body);
    assert!(
        part.contains(r#"<div class="banner warn lock" style="border-bottom: 0">"#),
        "{part}"
    );
    assert!(part.contains("Locked by Bob#5678 · "), "{part}");
    assert!(part.contains(r#"stale</span>. Ask before merging."#), "{part}");
    assert!(
        !body.contains("Locked by you"),
        "another user's lock comes before the viewer's: {body}"
    );
    assert!(
        !body.contains("locks read: files past them"),
        "one page holds every lock: {body}"
    );
    assert!(!body.contains(BOB), "the holder is named, never by id: {body}");
}

#[tokio::test]
async fn the_viewers_own_lock_on_a_file_is_a_dim_line() {
    let f = setup().await;
    f.gateway.state.lock().unwrap().locks = vec![lock("src/a.txt", (USER_ID, HANDLE), false)];
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let part = file_part(&body);
    assert!(part.contains(r#"<div class="above lock dim small">"#), "{part}");
    assert!(part.contains("Locked by you."), "{part}");
    assert!(!body.contains("banner warn lock"), "{body}");
}

#[tokio::test]
async fn locks_that_could_not_be_read_are_a_banner_and_no_file_lock() {
    let f = setup().await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.locks = vec![lock("src/a.txt", (BOB, BOB_HANDLE), false)];
        state.locks_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    }
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("The locks on the source branch could not be read right now: the files show no lock."),
        "{body}"
    );
    assert!(!body.contains("Locked by"), "{body}");
}

#[tokio::test]
async fn locks_past_the_page_read_are_a_notice_beside_the_file_locks() {
    let f = setup().await;
    let mut locks = vec![lock("src/a.txt", (BOB, BOB_HANDLE), false)];
    locks.extend((0..LOCK_PAGE).map(|i| lock(&format!("other/{i}.txt"), (BOB, BOB_HANDLE), false)));
    f.gateway.state.lock().unwrap().locks = locks;
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("The source branch holds more than the 100 locks read: files past them may be locked by others."),
        "{body}"
    );
    assert!(
        file_part(&body).contains("Locked by Bob#5678 · "),
        "the locks read still show: {body}"
    );
}

#[tokio::test]
async fn without_a_fork_point_the_files_page_leaves_the_revision_count_out() {
    let f = setup().await;
    f.chain(1, 5);
    f.source(5, None);
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(r#"wants to merge <span class="ref">feature&#x2f;mine</span>"#),
        "{body}"
    );
    let tabs = tabs(&body);
    assert!(tabs.contains("/revisions\">Revisions</a>"), "{tabs}");
    assert!(
        tabs.contains(r#"Files changed <span class="count">1</span></a>"#),
        "{tabs}"
    );
    assert!(
        f.lore.state.lock().unwrap().histories.is_empty(),
        "no fork point, no walk"
    );
}

/// The summary row over the changed files: from its first `<span class="small muted">` to the grid of files.
fn summary(body: &str) -> &str {
    let start = body
        .find(r#"<div class="row" style="margin-bottom: 10px; gap: 10px">"#)
        .unwrap_or_else(|| panic!("no summary: {body}"));
    &body[start..start + body[start..].find(r#"<div class="grid""#).unwrap()]
}

#[tokio::test]
async fn the_summary_row_counts_the_files_and_lines_and_totals_the_asset_files() {
    let f = setup().await;
    let (_, body) = f.files().await;
    let row = summary(&body);
    assert!(
        row.contains(
            r#"1 file · <span class="chg"><span class="a">+1</span> <span class="d">−1</span></span> lines</span>"#
        ),
        "{row}"
    );
    assert!(!row.contains("binary"), "no asset file, no binary total: {row}");

    binary_blobs(&f, 2_048, 5_000);
    let (_, body) = f.files().await;
    let row = summary(&body);
    let binary = format!(
        r#" · binary <span class="chg"><span class="a">+{}</span> <span class="d">−{}</span></span></span>"#,
        crate::pages::size(2_952),
        crate::pages::size(0)
    );
    assert!(row.contains(&binary), "{binary} missing: {row}");
}

#[tokio::test]
async fn the_summary_row_counts_the_files_viewed_at_the_rendered_head() {
    let f = setup().await;
    f.lore.state.lock().unwrap().diff = vec![modified("src/a.txt"), modified("src/b.txt"), modified("src/c.txt")];
    let (_, body) = f.files().await;
    assert!(
        summary(&body).contains(r#"<span class="small muted">0 of 3 viewed</span>"#),
        "{body}"
    );

    f.set_mark("src/a.txt", &sig_hex(5));
    f.set_mark("src/b.txt", &sig_hex(4));
    f.set_mark("elsewhere.txt", &sig_hex(5));
    let (_, body) = f.files().await;
    let row = summary(&body);
    assert!(
        row.contains(r#"<span class="small muted">1 of 3 viewed</span>"#),
        "a mark at another head or on another file is not counted: {row}"
    );
}

#[tokio::test]
async fn viewed_marks_past_one_read_leave_the_viewed_count_out() {
    let f = setup().await;
    for i in 0..=VIEWED_PAGE {
        f.set_mark(&format!("x{i:03}.txt"), &sig_hex(5));
    }
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("You marked more files viewed than one read shows"),
        "{body}"
    );
    assert!(!body.contains(" viewed</span>"), "no viewed count: {body}");
}

#[tokio::test]
async fn the_changed_files_are_grouped_by_folder_in_the_diffs_order() {
    let f = setup().await;
    f.lore.state.lock().unwrap().diff = vec![
        modified("Config/DefaultEngine.ini"),
        modified("Content/Maps/A.umap"),
        modified("Content/Maps/B.umap"),
        modified("README.md"),
    ];
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let start = body
        .find(r#"<div class="ftree">"#)
        .unwrap_or_else(|| panic!("no tree: {body}"));
    let tree = &body[start..start + body[start..].find(r#"<div class="stack""#).unwrap()];
    let order = [
        r##"<a href="#file-4" style="color: inherit">README.md</a>"##,
        r#"<div class="dir">Config&#x2f;</div>"#,
        r##"<a href="#file-1" style="color: inherit">DefaultEngine.ini</a>"##,
        r#"<div class="dir">Content&#x2f;Maps&#x2f;</div>"#,
        r##"<a href="#file-2" style="color: inherit">A.umap</a>"##,
        r##"<a href="#file-3" style="color: inherit">B.umap</a>"##,
    ];
    in_order(tree, &order);
    let root = &tree[..tree.find(r#"<div class="dir">"#).unwrap()];
    assert!(
        root.contains("README.md"),
        "a root file comes before every folder head: {tree}"
    );
    assert_eq!(
        tree.matches(r#"<div class="dir">"#).count(),
        2,
        "one head per folder, none for the root: {tree}"
    );
}

#[tokio::test]
async fn a_folder_the_diff_names_twice_is_one_group_with_all_its_files() {
    let f = setup().await;
    f.lore.state.lock().unwrap().diff = vec![
        modified("a/b.txt"),
        modified("a/b/c.txt"),
        modified("a/c.txt"),
        modified("z.txt"),
    ];
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let start = body
        .find(r#"<div class="ftree">"#)
        .unwrap_or_else(|| panic!("no tree: {body}"));
    let tree = &body[start..start + body[start..].find(r#"<div class="stack""#).unwrap()];
    let order = [
        r##"<div class="fl-row" id="file-4">"##,
        r#"<div class="dir">a&#x2f;</div>"#,
        r##"<a href="#file-1" style="color: inherit">b.txt</a>"##,
        r##"<a href="#file-3" style="color: inherit">c.txt</a>"##,
        r#"<div class="dir">a&#x2f;b&#x2f;</div>"#,
        r##"<a href="#file-2" style="color: inherit">c.txt</a>"##,
    ];
    in_order(tree, &order);
    assert_eq!(
        tree.matches(r#"<div class="dir">a&#x2f;</div>"#).count(),
        1,
        "a/ is one group: {tree}"
    );
    assert_eq!(tree.matches(r#"<div class="dir">"#).count(), 2, "{tree}");
}

/// Asserts `text` holds each of `parts`, in their order.
fn in_order(text: &str, parts: &[&str]) {
    let mut at = 0;
    for part in parts {
        let found = text[at..]
            .find(part)
            .unwrap_or_else(|| panic!("{part} missing after {at}: {text}"));
        at += found + part.len();
    }
}

#[tokio::test]
async fn the_author_edits_and_anyone_else_reviews_from_the_files_page() {
    let f = setup().await;
    let href = escaped(&f.path(&f.mine));
    let (_, body) = f.files().await;
    assert!(
        body.contains(&format!(r#"action="{href}/edit" aria-label="Edit merge request""#)),
        "{body}"
    );
    assert!(
        body.contains(r#"<input class="input" name="title" aria-label="Title" value="Mine open">"#),
        "{body}"
    );
    assert!(
        !body.contains(r#"value="approve""#) && !body.contains(r#"value="request_changes""#),
        "the author has no verdict: {body}"
    );

    f.set(&f.mine, "author_id", json!(BOB));
    let (_, body) = f.files().await;
    assert!(!body.contains("/edit\""), "only the author edits: {body}");
    let review = format!(r#"<form class="popover review-pop" method="post" action="{href}/review""#);
    assert_eq!(
        body.matches(&review).count(),
        2,
        "the head's and the summary row's: {body}"
    );
    let head = &body[..body.find(r#"<div class="tabs""#).unwrap()];
    assert!(head.contains(r#"<summary class="btn primary">Review"#), "{head}");
    assert!(summary(&body).contains(r#"<summary class="btn sm">Review"#), "{body}");
    let cancel = format!(
        r#"<a class="btn" href="{}">Cancel</a>"#,
        escaped(&format!("{}/files", f.path(&f.mine)))
    );
    assert!(body.contains(&cancel), "Cancel stays on the files page: {body}");
}

#[tokio::test]
async fn a_diff_side_that_cannot_be_read_marks_the_page_partial() {
    let f = setup().await;
    // Revisions back to a fork point: the page's other reads are whole.
    f.chain(2, 5);
    f.lore.state.lock().unwrap().refuse_method = Some(("Get", Code::Unavailable));
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        !body.contains("The changes could not be read right now"),
        "the diff itself was read: {body}"
    );
    assert!(
        body.contains(crate::browse_pages::tests::STALE),
        "an unread side is partial: {body}"
    );
}

#[tokio::test]
async fn resolved_threads_on_files_show_resolver_handle_or_fall_back_to_resolved() {
    let f = setup().await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        let comments = state.reviews.comments.entry(f.mine.clone()).or_default();
        comments.push(json!({
            "id": "00000000-0000-4000-9000-000000000001",
            "author_id": USER_ID,
            "author_handle": HANDLE,
            "body": "Named resolver",
            "file": "src/a.txt",
            "line": 10,
            "side": "new",
            "revision": sig_hex(5),
            "thread_root": "",
            "resolved": 1,
            "resolved_by_handle": BOB_HANDLE,
            "created_at": NOW,
        }));
        comments.push(json!({
            "id": "00000000-0000-4000-9000-000000000002",
            "author_id": USER_ID,
            "author_handle": HANDLE,
            "body": "Purged resolver",
            "file": "src/a.txt",
            "line": 0,
            "side": "",
            "revision": sig_hex(5),
            "thread_root": "",
            "resolved": 1,
            "resolved_by_handle": "",
            "created_at": NOW,
        }));
    }
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        after_row(&body, "L10 new").contains("Resolved by Bob#5678</div>"),
        "{body}"
    );
    let file_level = above(&body, "file-level");
    assert!(
        file_level.contains("Resolved</div>") && !file_level.contains("Resolved by"),
        "{file_level}"
    );
}

#[tokio::test]
async fn a_thread_comment_shows_its_provenance_chip_only_when_it_has_one() {
    let f = setup().await;
    f.line_comment("Plain", "src/a.txt", 10, "new", &sig_hex(5));
    {
        let mut state = f.gateway.state.lock().unwrap();
        let comments = state.reviews.comments.entry(f.mine.clone()).or_default();
        comments.push(json!({
            "id": "00000000-0000-4000-9000-0000000000aa", "author_id": USER_ID, "author_handle": HANDLE, "body": "Agent",
            "file": "src/a.txt", "line": 10, "side": "new", "revision": sig_hex(5), "thread_root": "", "resolved": 0,
            "created_at": NOW, "model": "claude-opus-5-5", "agent_type": "core-reviewer",
        }));
    }
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let chip = r#"<span class="prov">core-reviewer · claude-opus-5-5</span>"#;
    assert_eq!(body.matches(chip).count(), 1, "{body}");
    assert!(body.contains(&format!("<b>{HANDLE}</b> {chip} ·")), "{body}");
    assert!(
        body.contains(&format!("<b>{HANDLE}</b> ·")),
        "the plain comment has none: {body}"
    );
}
