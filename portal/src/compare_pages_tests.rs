//! The compare page end to end over the fake loreserver: two branches with their mergeability, files and revisions,
//! I8 on a conflicted, a hidden-conflict and a cut diff, a head with no fork point, a history that could not be read,
//! a head or base branch that is not there, the same branch twice, the picker, the encoded Swap and Create merge
//! request links, and a repository the user cannot read.

use axum::http::StatusCode;
use serde_json::{json, Value};
use lore_wire::lore::model::v1::{Branch, BranchPoint};
use lore_wire::lore::thin_client::v1::revision_diff_response::Payload;
use lore_wire::lore::thin_client::v1::{Action, DiffChange, NodeType, RevisionDiffResponse};
use tonic::codegen::Bytes;

use crate::browse_pages::COUNT_BUDGET;
use crate::fake_issuer::{HANDLE, USER_ID};
use crate::lore::history::DIFF_CAP;
use crate::merge_request_pages::tests::{
    branch_id, change, conflict, fixture, linked_conflict, sig, Fixture, BOB, BOB_HANDLE, OTHER, REPO,
};

/// `text` as the templates write it into an attribute: `&` and `/` escaped.
fn attr(text: &str) -> String {
    text.replace('&', "&amp;").replace('/', "&#x2f;")
}

/// `name` (id `id`) at revision 5, forked from `main` at 2, over the revision chain 1..=5, its diff changing `src/a.txt`.
async fn setup(name: &str) -> Fixture {
    let f = fixture().await;
    f.chain(1, 5);
    let mut state = f.lore.state.lock().unwrap();
    state.branches.push(Branch {
        id: Bytes::from_static(b"topic-id"),
        name: name.to_string(),
        latest: sig(5),
        stack: vec![BranchPoint { branch_id: branch_id("main"), revision_signature: sig(2) }],
        ..Default::default()
    });
    state.diff = vec![file("src/a.txt")];
    drop(state);
    f
}

/// A file at `path` changed in place, its content unread.
fn file(path: &str) -> RevisionDiffResponse {
    let change = DiffChange { path: path.to_string(), action: Action::Keep as i32, node_type: NodeType::File as i32, ..Default::default() };
    RevisionDiffResponse { payload: Some(Payload::Change(change)) }
}

impl Fixture {
    async fn compare(&self, query: &str) -> (StatusCode, String) {
        self.page(&format!("/r/{REPO}/compare?{query}")).await
    }
}

#[tokio::test]
async fn two_branches_show_a_clean_merge_their_files_and_the_revisions_since_the_fork() {
    let f = setup("topic").await;
    let (status, body) = f.compare("base=main&head=topic").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("Can merge without conflicts"), "{body}");
    assert!(body.contains(r#"<span class="path grow">src&#x2f;a.txt</span>"#), "{body}");
    assert!(body.contains(r#"<div class="fl-row"><span class="st "#) && body.contains(r#"<span class="p">src&#x2f;a.txt</span>"#), "{body}");
    assert!(!body.contains(r#"id="file-"#) && !body.contains(r##"href="#file-"##), "only the revision page anchors its file rows: {body}");
    assert!(body.contains("Change 5") && body.contains("Change 3"), "{body}");
    assert!(!body.contains("Change 2"), "the fork point is not the head's own revision: {body}");
    assert!(!body.contains("fork point unknown"), "{body}");
    let histories = f.lore.state.lock().unwrap().histories.clone();
    assert_eq!(histories.len(), 1, "one history read");
    assert!(body.contains(r#"<nav class="crumbs" aria-label="Breadcrumbs"><a href="/repositories">Repositories</a><span class="sep">/</span>"#), "{body}");
    assert!(body.contains("<h1>Compare changes</h1>"), "{body}");
    assert!(body.contains(r#"What merging <span class="ref">topic</span> into <span class="ref">main</span> would bring in."#), "{body}");
    assert!(body.contains(r#"<span class="badge ok">Can merge without conflicts</span>"#), "{body}");
    let bar = body.split(r#"<div class="cmp-bar">"#).nth(1).unwrap_or_else(|| panic!("no compare bar: {body}"));
    let bar = bar.split(r#"<div class="sumstrip">"#).next().unwrap();
    assert!(bar.contains(">Swap</a>") && bar.contains(">Create merge request</a>"), "Swap and Create sit in the bar: {bar}");
    assert!(body.contains("<div><b>1</b><span>file changed</span></div>"), "{body}");
    assert!(body.contains(r#"<b class="chg"><span class="a">+0</span> <span class="d">−0</span></b><span>lines</span>"#), "the strip counts the diffed lines: {body}");
    assert!(!body.contains("mbox"), "the merge box is replaced by the badge: {body}");
    assert!(body.contains("<th>Revision</th><th>Message</th><th>Author</th><th>When</th>"), "{body}");
    assert!(body.contains(r#">rev:5</a></td><td class="wrap">Change 5</td>"#), "{body}");
    assert!(body.find("<th>Revision</th>") < body.find(r#"<span class="path grow">"#), "the revisions come before the diffs: {body}");
}

#[tokio::test]
async fn each_revisions_author_is_named_by_one_lore_users_call_else_shown_by_id_prefix() {
    for (named, failing) in [(true, false), (false, false), (false, true)] {
        let f = setup("topic").await;
        f.authored_by_bob(named);
        if failing {
            f.gateway.state.lock().unwrap().users_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
        }
        let (status, body) = f.compare("base=main&head=topic").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let shown = if named { BOB_HANDLE } else { &BOB[..8] };
        assert!(body.contains(shown) && !body.contains(BOB), "{named} {failing}: {body}");
        assert_eq!(f.users_calls(), 1, "one lore.users call for the page");
    }
}

#[tokio::test]
async fn a_conflict_is_conflicts() {
    let f = setup("topic").await;
    f.lore.state.lock().unwrap().diff = vec![file("src/a.txt"), conflict("src/b.txt")];
    let (status, body) = f.compare("base=main&head=topic").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(r#"<span class="badge err">1 file has conflicts"#), "{body}");
    assert!(body.contains("Conflicting files: "), "{body}");
    assert!(body.contains(r#"<span class="mono">src&#x2f;b.txt</span>"#), "{body}");
    assert!(!body.contains("Can merge without conflicts"), "{body}");
}

#[tokio::test]
async fn a_cut_diff_is_unknown_never_clean() {
    let f = setup("topic").await;
    f.lore.state.lock().unwrap().diff = (0..=DIFF_CAP).map(|i| change(&format!("f{i}"))).collect();
    let (status, body) = f.compare("base=main&head=topic").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("Conflicts unknown: the comparison has more than 1,000 changes"), "{body}");
    assert!(!body.contains("Can merge without conflicts"), "{body}");
    assert!(body.contains("the diff was cut at"), "{body}");
}

#[tokio::test]
async fn an_unknown_head_branch_is_a_notice_with_no_comparison() {
    let f = setup("topic").await;
    let (status, body) = f.compare("base=main&head=nope").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(r#"There is no branch named <span class="mono">nope</span>"#), "{body}");
    assert!(!body.contains("Can merge without conflicts") && !body.contains("Create merge request"), "{body}");
    assert!(f.lore.state.lock().unwrap().histories.is_empty(), "no reads past the branches");
}

#[tokio::test]
async fn the_same_branch_twice_is_nothing_to_compare() {
    let f = setup("topic").await;
    let (status, body) = f.compare("base=topic&head=topic").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("there is nothing to compare"), "{body}");
    assert!(!body.contains("Can merge without conflicts") && !body.contains("Create merge request"), "{body}");
}

#[tokio::test]
async fn swap_and_create_links_carry_both_names_encoded_with_the_default_branch_as_base() {
    let name = "feature/x y&z";
    let f = setup(name).await;
    let (status, body) = f.compare("head=feature%2Fx+y%26z").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let swap = attr(&format!("/r/{REPO}/compare?base=feature%2Fx+y%26z&head=main"));
    assert!(body.contains(&format!(r#"<a class="btn sm ghost" href="{swap}">Swap</a>"#)), "{body}");
    let create = attr(&format!("/r/{REPO}/mr/new?base=main&head=feature%2Fx+y%26z"));
    assert!(body.contains(&format!(r#"href="{create}">Create merge request</a>"#)), "{body}");
    assert!(body.contains("feature&#x2f;x y&amp;z"), "the name is escaped: {body}");
}

#[tokio::test]
async fn no_head_is_a_branch_picker() {
    let f = setup("topic").await;
    let (status, body) = f.compare("").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let pick = attr(&format!("/r/{REPO}/compare?base=main&head=topic"));
    assert!(body.contains(&format!(r#"href="{pick}">topic</a>"#)), "{body}");
    assert!(!body.contains("Can merge without conflicts") && !body.contains("Swap</a>"), "{body}");
    assert!(body.contains(r#"Pick a head branch to see what merging it into <span class="ref">main</span> would bring in."#), "{body}");
    assert!(!body.contains(r#"<div class="cmp-bar">"#), "no bar without a head: {body}");
}

#[tokio::test]
async fn a_conflict_hidden_in_linked_content_is_conflicts() {
    let f = setup("topic").await;
    f.lore.state.lock().unwrap().diff = vec![file("src/a.txt"), linked_conflict("Linked/Maps/B.umap")];
    let (status, body) = f.compare("base=main&head=topic").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("1 conflict in linked content"), "{body}");
    assert!(!body.contains("Can merge without conflicts") && !body.contains("Linked&#x2f;Maps"), "{body}");
}

#[tokio::test]
async fn no_fork_point_compares_with_the_base_latest_and_says_so() {
    let f = setup("topic").await;
    f.lore.state.lock().unwrap().branches.last_mut().unwrap().stack.clear();
    let (status, body) = f.compare("base=main&head=topic").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("is unknown: the changes are compared with the latest revision of"), "{body}");
    assert!(body.contains(r#"<span class="path grow">src&#x2f;a.txt</span>"#), "{body}");
    assert!(body.contains("fork point unknown, listed from"), "{body}");
    assert!(body.contains("Change 5") && body.contains("Change 2"), "the walk is not cut at a fork point: {body}");
}

#[tokio::test]
async fn a_history_that_cannot_be_read_is_a_notice_beside_the_files() {
    let f = setup("topic").await;
    f.lore.state.lock().unwrap().branches.last_mut().unwrap().latest = sig(9);
    let (status, body) = f.compare("base=main&head=topic").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("The revisions could not be read right now"), "{body}");
    assert!(body.contains(r#"<span class="path grow">src&#x2f;a.txt</span>"#), "{body}");
    assert!(body.contains("Can merge without conflicts"), "{body}");
}

#[tokio::test]
async fn an_unknown_base_with_no_head_is_a_notice_with_no_picker() {
    let f = setup("topic").await;
    let (status, body) = f.compare("base=nope").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(r#"There is no branch named <span class="mono">nope</span>"#), "{body}");
    assert!(!body.contains("Pick a branch to compare"), "{body}");
}

#[tokio::test]
async fn an_unknown_base_twice_is_a_notice_not_nothing_to_compare() {
    let f = setup("topic").await;
    let (status, body) = f.compare("base=nope&head=nope").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(r#"There is no branch named <span class="mono">nope</span>"#), "{body}");
    assert!(!body.contains("there is nothing to compare"), "{body}");
}

#[tokio::test]
async fn an_unreadable_repository_is_not_found() {
    let f = setup("topic").await;
    let (status, body) = f.page(&format!("/r/{OTHER}/compare?base=main&head=topic")).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

/// A lock on `path` of `topic` held by `owner` (id, handle).
fn lock(path: &str, owner: (&str, &str)) -> Value {
    json!({ "branch": "topic", "path": path, "owner_id": owner.0, "owner_handle": owner.1, "locked_at": null, "stale": false })
}

/// The bodies of the `lore.locks` calls `f`'s gateway took.
fn lock_reads(f: &Fixture) -> Vec<Value> {
    f.gateway.calls().into_iter().filter(|c| c.path.ends_with("/locks/list")).map(|c| c.body).collect()
}

/// The compare bar of `body`, up to the summary strip.
fn bar(body: &str) -> &str {
    let bar = body.split(r#"<div class="cmp-bar">"#).nth(1).unwrap_or_else(|| panic!("no compare bar: {body}"));
    bar.split(r#"<div class="sumstrip">"#).next().unwrap()
}

#[tokio::test]
async fn a_changed_file_another_user_locks_is_a_warn_badge_after_the_mergeable_one() {
    let f = setup("topic").await;
    f.gateway.state.lock().unwrap().locks =
        vec![lock("/src/a.txt", (BOB, BOB_HANDLE)), lock("src/other.txt", (BOB, BOB_HANDLE)), lock("src/a.txt", (USER_ID, HANDLE))];
    let (status, body) = f.compare("base=main&head=topic").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let bar = bar(&body);
    let ok = bar.find(r#"<span class="badge ok">Can merge without conflicts</span>"#).unwrap_or_else(|| panic!("no mergeable badge: {bar}"));
    let locked = bar.find(r#"<span class="badge warn">1 file locked by Bob#5678</span>"#).unwrap_or_else(|| panic!("no lock badge: {bar}"));
    assert!(ok < locked, "the lock badge follows the mergeable one: {bar}");
    let calls = lock_reads(&f);
    assert_eq!(calls.len(), 1, "one locks page read: {calls:?}");
    assert_eq!(calls[0]["branch"], "topic", "{calls:?}");
    assert!(!body.contains(BOB), "the holder is named, never by id: {body}");
}

#[tokio::test]
async fn no_other_users_lock_on_a_changed_file_is_no_lock_badge() {
    let f = setup("topic").await;
    f.gateway.state.lock().unwrap().locks = vec![lock("src/other.txt", (BOB, BOB_HANDLE)), lock("src/a.txt", (USER_ID, HANDLE))];
    let (status, body) = f.compare("base=main&head=topic").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains("locked by"), "{body}");
    assert!(!bar(&body).contains(r#"badge warn"#), "{body}");
}

#[tokio::test]
async fn locks_that_could_not_be_read_leave_the_badge_out_and_keep_the_comparison() {
    let f = setup("topic").await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.locks = vec![lock("src/a.txt", (BOB, BOB_HANDLE))];
        state.locks_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    }
    let (status, body) = f.compare("base=main&head=topic").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains("locked by"), "unread locks are left out, never shown as none: {body}");
    assert!(!bar(&body).contains(r#"badge warn"#), "{body}");
    assert!(body.contains("Can merge without conflicts"), "{body}");
}

#[tokio::test]
async fn locks_read_past_the_budget_leave_the_badge_out_and_keep_the_comparison() {
    let f = setup("topic").await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.locks = vec![lock("src/a.txt", (BOB, BOB_HANDLE))];
        state.locks_delay = Some(COUNT_BUDGET * 5);
    }
    let (status, body) = f.compare("base=main&head=topic").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains("locked by"), "late locks are left out, never shown as none: {body}");
    assert!(!bar(&body).contains(r#"badge warn"#), "{body}");
    assert!(body.contains("Can merge without conflicts"), "{body}");
    assert_eq!(lock_reads(&f).len(), 1, "the locks were asked for");
}
