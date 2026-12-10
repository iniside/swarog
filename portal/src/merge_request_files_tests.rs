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
use crate::fake_issuer::{HANDLE, PLAYER_ID};
use crate::lore::history::DIFF_CAP;
use crate::merge_request_pages::tests::{change, escaped, fixture, sig_hex, tabs, Fixture, OTHER, REPO};

const OLD: u8 = 0xa1;
const NEW: u8 = 0xb2;

/// `l1`..`l20`, line 10 replaced by `L10 new` on the new side.
fn text(new: bool) -> Vec<u8> {
    (1..=20).map(|i| if new && i == 10 { "L10 new\n".to_string() } else { format!("l{i}\n") }).collect::<String>().into_bytes()
}

/// A modified text file at `path` whose sides read [`text`].
fn modified(path: &str) -> RevisionDiffResponse {
    let address = |n: u8| Some(Address { hash: Bytes::from(vec![n; 2]), context: Bytes::new() });
    let change = DiffChange {
        path: path.to_string(),
        action: Action::Keep as i32,
        node_type: NodeType::File as i32,
        content_from: address(OLD),
        content_to: address(NEW),
        ..Default::default()
    };
    RevisionDiffResponse { payload: Some(Payload::Change(change)) }
}

/// `mine` with its source at revision 5, forked from main at 2, its base head 1, and `src/a.txt` modified.
async fn setup() -> Fixture {
    let f = fixture().await;
    f.source(5, Some((b"main-id", 2)));
    f.set(&f.mine, "base_head", json!(sig_hex(1)));
    let mut state = f.lore.state.lock().unwrap();
    state.diff = vec![modified("src/a.txt")];
    for (hash, new) in [(OLD, false), (NEW, true)] {
        let bytes = text(new);
        let size = bytes.len();
        state.blobs.insert(vec![hash; 2], (Fragment { flags: 0, size_payload: size as _, size_content: size as _ }, bytes));
    }
    drop(state);
    f
}

impl Fixture {
    /// A top-level comment by the player on `mine`'s `file` at `line` of `side` at `revision`.
    fn line_comment(&self, body: &str, file: &str, line: i64, side: &str, revision: &str) {
        let mut state = self.gateway.state.lock().unwrap();
        let comments = state.reviews.comments.entry(self.mine.clone()).or_default();
        let id = format!("00000000-0000-4000-9000-{:012x}", comments.len() + 1);
        comments.push(json!({
            "id": id, "author_id": PLAYER_ID, "author_handle": HANDLE, "body": body, "file": file, "line": line,
            "side": side, "revision": revision, "thread_root": "", "resolved": 0, "created_at": NOW,
        }));
    }

    async fn files(&self) -> (StatusCode, String) {
        self.page(&format!("{}/files", self.path(&self.mine))).await
    }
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
    let Some(start) = body.find(&format!(r#"<div class="above {class}">"#)) else { return "" };
    let rest = &body[start + 1..];
    let end = [rest.find(r#"<div class="above "#), rest.find(r#"<table class="dv">"#)].into_iter().flatten().min();
    &body[start..start + 1 + end.unwrap_or(rest.len())]
}

#[tokio::test]
async fn a_thread_sits_under_the_row_of_its_side_and_line() {
    let f = setup().await;
    f.line_comment("On the added line", "src/a.txt", 10, "new", &sig_hex(5));
    f.line_comment("On the deleted line", "src/a.txt", 10, "old", &sig_hex(5));
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(r#"<span class="path grow">src&#x2f;a.txt</span>"#), "{body}");
    let added = after_row(&body, "L10 new");
    assert!(added.starts_with(r#"<tr class="threads">"#) && added.contains("On the added line"), "{added}");
    assert!(!added.contains("On the deleted line"), "{added}");
    let deleted = after_row(&body, "l10");
    assert!(deleted.starts_with(r#"<tr class="threads">"#) && deleted.contains("On the deleted line"), "{deleted}");
    assert!(!deleted.contains("On the added line"), "{deleted}");
    assert!(!after_row(&body, "l9").contains("threads"), "a context row with no thread has none");
}

#[tokio::test]
async fn a_thread_on_another_revision_is_listed_above_its_file_as_outdated() {
    let f = setup().await;
    f.line_comment("On an older head", "src/a.txt", 10, "new", &sig_hex(4));
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(above(&body, "outdated").contains("On an older head"), "{body}");
    assert!(!after_row(&body, "L10 new").contains("On an older head"), "an outdated thread on today's line: {body}");
}

#[tokio::test]
async fn a_thread_on_line_zero_is_listed_above_its_file_as_file_level() {
    let f = setup().await;
    f.line_comment("On the whole file", "src/a.txt", 0, "", &sig_hex(5));
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(above(&body, "file-level").contains("On the whole file"), "{body}");
    assert!(above(&body, "outdated").is_empty() && above(&body, "unplaced").is_empty(), "{body}");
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
    assert!(unplaced.contains("Outside the hunks") && unplaced.contains("Past the end"), "{body}");
    let elsewhere = body.find("Threads on files with no diff shown").map_or("", |at| &body[at..]);
    assert!(elsewhere.contains("On a file not diffed"), "{body}");
}

#[tokio::test]
async fn without_a_fork_point_the_diff_starts_at_the_base_head_and_says_so() {
    let f = setup().await;
    f.lore.state.lock().unwrap().branches.retain(|b| b.name != "feature/mine");
    f.source(5, None);
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("is unknown: the changes are compared with the revision the merge request was opened on"), "{body}");
    assert!(body.contains("L10 new"), "{body}");
}

#[tokio::test]
async fn a_cut_diff_says_so() {
    let f = setup().await;
    f.lore.state.lock().unwrap().diff = (0..=DIFF_CAP).map(|i| change(&format!("file{i}"))).collect();
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("Only the first 1,000 changes are shown: the diff was cut at 1,000."), "{body}");
}

#[tokio::test]
async fn a_diff_that_cannot_be_read_is_a_notice_never_no_files() {
    let f = setup().await;
    f.lore.state.lock().unwrap().refuse = Some(Code::Internal);
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("The changes could not be read right now"), "{body}");
    assert!(!body.contains("No files changed"), "a failure shown as an empty diff: {body}");
}

#[tokio::test]
async fn the_files_of_an_unreadable_or_unnamed_repository_are_not_found() {
    let f = setup().await;
    f.gateway.state.lock().unwrap().reviews.unreadable = vec![REPO.to_string()];
    let (status, _) = f.files().await;
    assert_eq!(status, StatusCode::NOT_FOUND, "an unreadable repository");
    let (status, _) = f.page(&format!("/r/{OTHER}/mr/{}/files", f.mine)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "a merge request of REPO under OTHER's URL");
}

#[tokio::test]
async fn the_page_shows_the_tabs_with_files_changed_on() {
    let f = setup().await;
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let href = escaped(&f.path(&f.mine));
    let tabs = tabs(&body);
    assert!(tabs.contains(&format!(r#"<a class="tab on" href="{href}/files">Files changed</a>"#)), "{tabs}");
    assert_eq!(tabs.matches(" on\"").count(), 1, "one tab on: {tabs}");
}
