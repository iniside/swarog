//! The compare page end to end over the fake loreserver: two branches with their mergeability, files and revisions,
//! I8 on a conflicted, a hidden-conflict and a cut diff, a head with no fork point, a history that could not be read,
//! a head or base branch that is not there, the same branch twice, the picker, the encoded Swap and Create merge
//! request links, and a repository the user cannot read; the summary strip's ahead, behind, binary totals and
//! contributors, and the Base and Head pickers.

use axum::http::StatusCode;
use lore_wire::lore::model::v1::{Address, Branch, BranchPoint, Fragment};
use lore_wire::lore::thin_client::v1::revision_diff_response::Payload;
use lore_wire::lore::thin_client::v1::{Action, DiffChange, NodeType, RevisionDiffResponse};
use serde_json::{json, Value};
use tonic::codegen::Bytes;

use crate::browse_pages::tests::STALE;
use crate::browse_pages::COUNT_BUDGET;
use crate::fake_issuer::{HANDLE, USER_ID};
use crate::lore::fake_lore::diff_header;
use crate::lore::history::DIFF_CAP;
use crate::lore::LISTING_CAP;
use crate::merge_request_pages::tests::{
    branch_id, change, conflict, fixture, linked_conflict, sig, Fixture, BOB, BOB_HANDLE, OTHER, REPO,
};
use crate::pages::size;
use crate::pages_diff::MAX_DIFFS;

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
        stack: vec![BranchPoint {
            branch_id: branch_id("main"),
            revision_signature: sig(2),
        }],
        ..Default::default()
    });
    state.diff = vec![file("src/a.txt")];
    drop(state);
    f
}

impl Fixture {
    /// Has loreserver name `base` as the merge base of a target at `target` and a source at `source` that both moved.
    fn moved(&self, target: u8, source: u8, base: u8) {
        let mut state = self.lore.state.lock().unwrap();
        let header = diff_header(
            (sig(target), target.into()),
            (sig(source), source.into()),
            Some(sig(base)),
        );
        let mut answer = vec![header];
        answer.extend(state.diff.clone());
        let pair = (sig(target).to_vec(), sig(source).to_vec());
        state.diffs.insert(pair, answer);
    }
}

/// A file at `path` changed in place, its content unread.
fn file(path: &str) -> RevisionDiffResponse {
    let change = DiffChange {
        path: path.to_string(),
        action: Action::Keep as i32,
        node_type: NodeType::File as i32,
        ..Default::default()
    };
    RevisionDiffResponse {
        payload: Some(Payload::Change(change)),
    }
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
    assert!(
        body.contains(r#"<span class="path grow">src&#x2f;a.txt</span>"#),
        "{body}"
    );
    assert!(
        body.contains(r#"<div class="fl-row"><span class="st "#)
            && body.contains(r#"<span class="p">src&#x2f;a.txt</span>"#),
        "{body}"
    );
    assert!(
        !body.contains(r#"id="file-"#) && !body.contains(r##"href="#file-"##),
        "only the revision page anchors its file rows: {body}"
    );
    assert!(body.contains("Change 5") && body.contains("Change 3"), "{body}");
    assert!(
        !body.contains("Change 2"),
        "the fork point is not the head's own revision: {body}"
    );
    assert!(!body.contains("fork point unknown"), "{body}");
    let histories = f.lore.state.lock().unwrap().histories.clone();
    assert_eq!(
        histories.len(),
        2,
        "one history read for the revisions and ahead, one for behind"
    );
    assert!(
        !body.contains("binary added") && !body.contains("binary removed"),
        "no asset file, no binary totals: {body}"
    );
    assert!(body.contains(r#"<nav class="crumbs" aria-label="Breadcrumbs"><a href="/repositories">Repositories</a><span class="sep">/</span>"#), "{body}");
    assert!(body.contains("<h1>Compare changes</h1>"), "{body}");
    assert!(
        body.contains(
            r#"What merging <span class="ref">topic</span> into <span class="ref">main</span> would bring in."#
        ),
        "{body}"
    );
    assert!(
        body.contains(r#"<span class="badge ok">Can merge without conflicts</span>"#),
        "{body}"
    );
    let bar = body
        .split(r#"<div class="cmp-bar">"#)
        .nth(1)
        .unwrap_or_else(|| panic!("no compare bar: {body}"));
    let bar = bar.split(r#"<div class="sumstrip">"#).next().unwrap();
    assert!(
        bar.contains(">Swap</a>") && bar.contains(">Create merge request</a>"),
        "Swap and Create sit in the bar: {bar}"
    );
    assert!(body.contains("<div><b>1</b><span>file changed</span></div>"), "{body}");
    assert!(
        body.contains(r#"<b class="chg"><span class="a">+0</span> <span class="d">−0</span></b><span>lines</span>"#),
        "the strip counts the diffed lines: {body}"
    );
    assert!(!body.contains("mbox"), "the merge box is replaced by the badge: {body}");
    assert!(
        body.contains("<th>Revision</th><th>Message</th><th>Author</th><th>When</th>"),
        "{body}"
    );
    assert!(
        body.contains(r#">rev:5</a></td><td class="wrap">Change 5</td>"#),
        "{body}"
    );
    assert!(
        body.find("<th>Revision</th>") < body.find(r#"<span class="path grow">"#),
        "the revisions come before the diffs: {body}"
    );
}

#[tokio::test]
async fn each_revisions_author_is_named_by_one_lore_users_call_else_shown_as_unknown_user() {
    for (named, failing) in [(true, false), (false, false), (false, true)] {
        let f = setup("topic").await;
        f.authored_by_bob(named);
        if failing {
            f.gateway.state.lock().unwrap().users_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
        }
        let (status, body) = f.compare("base=main&head=topic").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let shown = if named { BOB_HANDLE } else { crate::views::UNKNOWN_USER };
        assert!(
            body.contains(shown) && !body.contains(&BOB[..8]),
            "{named} {failing}: {body}"
        );
        assert_eq!(
            body.contains(STALE),
            failing,
            "only a failed lorehub.users call marks the page: {named}: {body}"
        );
        assert_eq!(f.users_calls(), 1, "one lorehub.users call for the page");
    }
}

#[tokio::test]
async fn a_conflict_is_conflicts() {
    let f = setup("topic").await;
    f.lore.state.lock().unwrap().diff = vec![file("src/a.txt"), conflict("src/b.txt")];
    let (status, body) = f.compare("base=main&head=topic").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        f.read_from_the_base(),
        "conflicts come with a base, so the source's side is read"
    );
    assert!(
        body.contains(r#"<span class="badge err">1 file has conflicts"#),
        "{body}"
    );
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
    assert!(
        body.contains("Conflicts unknown: the comparison has more than 1,000 changes"),
        "{body}"
    );
    assert!(!body.contains("Can merge without conflicts"), "{body}");
    assert!(body.contains("the diff was cut at"), "{body}");
}

#[tokio::test]
async fn an_unknown_head_branch_is_a_notice_with_no_comparison() {
    let f = setup("topic").await;
    let (status, body) = f.compare("base=main&head=nope").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(r#"There is no branch named <span class="mono">nope</span>"#),
        "{body}"
    );
    assert!(
        !body.contains("Can merge without conflicts") && !body.contains("Create merge request"),
        "{body}"
    );
    assert!(
        f.lore.state.lock().unwrap().histories.is_empty(),
        "no reads past the branches"
    );
}

#[tokio::test]
async fn the_same_branch_twice_is_nothing_to_compare() {
    let f = setup("topic").await;
    let (status, body) = f.compare("base=topic&head=topic").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("there is nothing to compare"), "{body}");
    assert!(
        !body.contains("Can merge without conflicts") && !body.contains("Create merge request"),
        "{body}"
    );
}

#[tokio::test]
async fn swap_and_create_links_carry_both_names_encoded_with_the_default_branch_as_base() {
    let name = "feature/x y&z";
    let f = setup(name).await;
    let (status, body) = f.compare("head=feature%2Fx+y%26z").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let swap = attr(&format!("/r/{REPO}/compare?base=feature%2Fx+y%26z&head=main"));
    assert!(
        body.contains(&format!(r#"<a class="btn sm ghost" href="{swap}">Swap</a>"#)),
        "{body}"
    );
    let create = attr(&format!("/r/{REPO}/mr/new?base=main&head=feature%2Fx+y%26z"));
    assert!(
        body.contains(&format!(r#"href="{create}">Create merge request</a>"#)),
        "{body}"
    );
    assert!(body.contains("feature&#x2f;x y&amp;z"), "the name is escaped: {body}");
}

#[tokio::test]
async fn no_head_is_a_branch_picker() {
    let f = setup("topic").await;
    let (status, body) = f.compare("").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let pick = attr(&format!("/r/{REPO}/compare?base=main&head=topic"));
    assert!(body.contains(&format!(r#"href="{pick}">topic</a>"#)), "{body}");
    assert!(
        !body.contains("Can merge without conflicts") && !body.contains("Swap</a>"),
        "{body}"
    );
    assert!(
        body.contains(
            r#"Pick a head branch to see what merging it into <span class="ref">main</span> would bring in."#
        ),
        "{body}"
    );
    let bar = bar(&body);
    assert!(
        bar.contains(r#"<option value="" selected>Choose a branch</option>"#),
        "the head picker asks for one: {bar}"
    );
    assert!(
        bar.contains(
            r#"<select class="select mono" name="base" aria-label="Base"><option value="main" selected>main</option>"#
        ),
        "{bar}"
    );
}

#[tokio::test]
async fn a_conflict_hidden_in_linked_content_is_conflicts() {
    let f = setup("topic").await;
    f.lore.state.lock().unwrap().diff = vec![file("src/a.txt"), linked_conflict("Linked/Maps/B.umap")];
    let (status, body) = f.compare("base=main&head=topic").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("1 conflict in linked content"), "{body}");
    assert!(
        !body.contains("Can merge without conflicts") && !body.contains("Linked&#x2f;Maps"),
        "{body}"
    );
}

#[tokio::test]
async fn no_fork_point_compares_with_the_base_latest_and_says_so() {
    let f = setup("topic").await;
    f.lore.state.lock().unwrap().branches.last_mut().unwrap().stack.clear();
    let (status, body) = f.compare("base=main&head=topic").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("is unknown: the changes are compared with the latest revision of"),
        "{body}"
    );
    assert!(
        body.contains(r#"<span class="path grow">src&#x2f;a.txt</span>"#),
        "{body}"
    );
    assert!(body.contains("fork point unknown, listed from"), "{body}");
    assert!(
        body.contains("Change 5") && body.contains("Change 2"),
        "the walk is not cut at a fork point: {body}"
    );
    assert!(
        !body.contains("ahead") && !body.contains("behind"),
        "no fork point, no ahead and behind: {body}"
    );
}

#[tokio::test]
async fn a_history_that_cannot_be_read_is_a_notice_beside_the_files() {
    let f = setup("topic").await;
    f.lore.state.lock().unwrap().branches.last_mut().unwrap().latest = sig(9);
    let (status, body) = f.compare("base=main&head=topic").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("The revisions could not be read right now"), "{body}");
    assert!(
        body.contains(r#"<span class="path grow">src&#x2f;a.txt</span>"#),
        "{body}"
    );
    assert!(body.contains("Can merge without conflicts"), "{body}");
    assert!(body.contains(STALE), "revisions left out are partial: {body}");
}

#[tokio::test]
async fn an_unknown_base_with_no_head_is_a_notice_with_no_picker() {
    let f = setup("topic").await;
    let (status, body) = f.compare("base=nope").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(r#"There is no branch named <span class="mono">nope</span>"#),
        "{body}"
    );
    assert!(!body.contains("Pick a branch to compare"), "{body}");
}

#[tokio::test]
async fn an_unknown_base_twice_is_a_notice_not_nothing_to_compare() {
    let f = setup("topic").await;
    let (status, body) = f.compare("base=nope&head=nope").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(r#"There is no branch named <span class="mono">nope</span>"#),
        "{body}"
    );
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

/// The bodies of the `lorehub.locks` calls `f`'s gateway took.
fn lock_reads(f: &Fixture) -> Vec<Value> {
    f.gateway
        .calls()
        .into_iter()
        .filter(|c| c.path.ends_with("/locks/list"))
        .map(|c| c.body)
        .collect()
}

/// The compare bar of `body`, up to the summary strip.
fn bar(body: &str) -> &str {
    let bar = body
        .split(r#"<div class="cmp-bar">"#)
        .nth(1)
        .unwrap_or_else(|| panic!("no compare bar: {body}"));
    bar.split(r#"<div class="sumstrip">"#).next().unwrap()
}

#[tokio::test]
async fn a_changed_file_another_user_locks_is_a_warn_badge_after_the_mergeable_one() {
    let f = setup("topic").await;
    f.gateway.state.lock().unwrap().locks = vec![
        lock("/src/a.txt", (BOB, BOB_HANDLE)),
        lock("src/other.txt", (BOB, BOB_HANDLE)),
        lock("src/a.txt", (USER_ID, HANDLE)),
    ];
    let (status, body) = f.compare("base=main&head=topic").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let bar = bar(&body);
    let ok = bar
        .find(r#"<span class="badge ok">Can merge without conflicts</span>"#)
        .unwrap_or_else(|| panic!("no mergeable badge: {bar}"));
    let locked = bar
        .find(r#"<span class="badge warn">1 file locked by Bob#5678</span>"#)
        .unwrap_or_else(|| panic!("no lock badge: {bar}"));
    assert!(ok < locked, "the lock badge follows the mergeable one: {bar}");
    let calls = lock_reads(&f);
    assert_eq!(calls.len(), 1, "one locks page read: {calls:?}");
    assert_eq!(calls[0]["branch"], "topic", "{calls:?}");
    assert!(!body.contains(BOB), "the holder is named, never by id: {body}");
}

#[tokio::test]
async fn no_other_users_lock_on_a_changed_file_is_no_lock_badge() {
    let f = setup("topic").await;
    f.gateway.state.lock().unwrap().locks = vec![
        lock("src/other.txt", (BOB, BOB_HANDLE)),
        lock("src/a.txt", (USER_ID, HANDLE)),
    ];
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
        state.locks_status_spares_shell = true;
    }
    let (status, body) = f.compare("base=main&head=topic").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        !body.contains("locked by"),
        "unread locks are left out, never shown as none: {body}"
    );
    assert!(!bar(&body).contains(r#"badge warn"#), "{body}");
    assert!(body.contains("Can merge without conflicts"), "{body}");
    assert!(body.contains(STALE), "locks that failed are partial: {body}");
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
    assert!(
        !body.contains("locked by"),
        "late locks are left out, never shown as none: {body}"
    );
    assert!(!bar(&body).contains(r#"badge warn"#), "{body}");
    assert!(body.contains("Can merge without conflicts"), "{body}");
    assert_eq!(lock_reads(&f).len(), 1, "the locks were asked for");
    assert!(body.contains(STALE), "locks left out are partial: {body}");
}

/// The summary strip of `body`.
fn strip(body: &str) -> &str {
    let strip = body
        .split(r#"<div class="sumstrip">"#)
        .nth(1)
        .unwrap_or_else(|| panic!("no summary strip: {body}"));
    strip.split(r#"aria-label="Revisions""#).next().unwrap()
}

#[tokio::test]
async fn the_strip_counts_the_revisions_ahead_and_behind_and_the_contributors_in_the_mockups_order() {
    let f = setup("topic").await;
    f.chain(1, 7);
    f.lore.state.lock().unwrap().branches[0].latest = sig(7);
    f.moved(7, 5, 2);
    let (status, body) = f.compare("base=main&head=topic").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let strip = strip(&body);
    assert!(!body.contains(STALE), "every read made it: {body}");
    let order = [
        "<div><b>3</b><span>revisions ahead</span></div>",
        "<div><b>5</b><span>revisions behind</span></div>",
        "<div><b>1</b><span>file changed</span></div>",
        "<span>lines</span></div>",
        "<div><b>1</b><span>contributor</span></div>",
    ];
    let at: Vec<usize> = order
        .iter()
        .map(|part| strip.find(part).unwrap_or_else(|| panic!("{part} missing: {strip}")))
        .collect();
    assert!(
        at.windows(2).all(|pair| pair[0] < pair[1]),
        "the strip keeps the mockup's order: {strip}"
    );
}

#[tokio::test]
async fn a_target_merged_into_the_source_is_neither_counted_behind_nor_diffed_again() {
    let f = setup("topic").await;
    f.chain(1, 7);
    f.lore.state.lock().unwrap().branches[0].latest = sig(7);
    f.moved(7, 5, 6);
    let (status, body) = f.compare("base=main&head=topic").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        strip(&body).contains("<div><b>1</b><span>revision behind</span></div>"),
        "{body}"
    );
    let asked = f.lore.state.lock().unwrap().diff_requests.clone();
    assert!(
        asked.contains(&(sig(6).to_vec(), sig(5).to_vec())),
        "the files from the merge base: {asked:?}"
    );
    assert!(
        !asked.contains(&(sig(2).to_vec(), sig(5).to_vec())),
        "not from the fork point: {asked:?}"
    );
}

#[tokio::test]
async fn a_merge_base_that_reached_the_target_through_a_merge_still_ends_the_behind_count() {
    let f = setup("topic").await;
    f.chain(1, 7);
    {
        let mut state = f.lore.state.lock().unwrap();
        state.branches[0].latest = sig(7);
        // The source merged the target at 6; the base the server names is a revision of the source's own.
        state.graph.get_mut(sig(4).as_ref()).unwrap().parent_other = Some(sig(6));
    }
    f.moved(7, 5, 40);
    let (status, body) = f.compare("base=main&head=topic").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        strip(&body).contains("<div><b>1</b><span>revision behind</span></div>"),
        "{body}"
    );
}

#[tokio::test]
async fn one_revision_ahead_and_behind_is_singular_and_two_authors_are_two_contributors() {
    let f = setup("topic").await;
    {
        let mut state = f.lore.state.lock().unwrap();
        state.branches.last_mut().unwrap().latest = sig(3);
        // One revision of the target's own, on the fork point.
        let mut theirs = state.graph[sig(3).as_ref()].clone();
        theirs.id = sig(30);
        state.graph.insert(sig(30).to_vec(), theirs);
        state.branches[0].latest = sig(30);
        state.branches.last_mut().unwrap().stack[0].revision_signature = sig(2);
        state.graph.get_mut(sig(3).as_ref()).unwrap().created_by = BOB.to_string();
    }
    f.moved(30, 3, 2);
    let (status, body) = f.compare("base=main&head=topic").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let one = strip(&body);
    assert!(one.contains("<div><b>1</b><span>revision ahead</span></div>"), "{one}");
    assert!(one.contains("<div><b>1</b><span>revision behind</span></div>"), "{one}");
    assert!(
        one.contains("<div><b>1</b><span>contributor</span></div>"),
        "one revision, one author: {one}"
    );

    let f = setup("topic").await;
    f.lore
        .state
        .lock()
        .unwrap()
        .graph
        .get_mut(sig(4).as_ref())
        .unwrap()
        .created_by = BOB.to_string();
    let (status, body) = f.compare("base=main&head=topic").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        strip(&body).contains("<div><b>2</b><span>contributors</span></div>"),
        "{body}"
    );
}

#[tokio::test]
async fn ahead_and_behind_past_the_budget_are_left_out_and_the_comparison_stays() {
    let f = setup("topic").await;
    // The behind walk starts at main's latest revision.
    f.lore.state.lock().unwrap().late_history = Some((sig(1).to_vec(), COUNT_BUDGET * 5));
    let (status, body) = f.compare("base=main&head=topic").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        !body.contains("ahead") && !body.contains("behind"),
        "late counts are left out, never a wrong number: {body}"
    );
    assert!(
        strip(&body).contains("<span>file changed</span>") && body.contains("Change 5"),
        "{body}"
    );
    assert!(body.contains(STALE), "counts left out are partial: {body}");
}

#[tokio::test]
async fn a_history_that_fails_leaves_the_contributors_out() {
    let f = setup("topic").await;
    f.lore.state.lock().unwrap().branches.last_mut().unwrap().latest = sig(9);
    let (status, body) = f.compare("base=main&head=topic").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains("contributor"), "{body}");
    assert!(
        !body.contains("ahead") && !body.contains("behind"),
        "no history, no ahead and so no behind: {body}"
    );
}

#[tokio::test]
async fn a_behind_walk_that_fails_leaves_ahead_and_behind_out_and_keeps_the_revisions() {
    let f = setup("topic").await;
    // The behind walk starts at main's latest revision, which the fake has no revision for.
    f.lore.state.lock().unwrap().branches[0].latest = sig(9);
    let (status, body) = f.compare("base=main&head=topic").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        !body.contains("ahead") && !body.contains("behind"),
        "a failed count is left out, never a wrong number: {body}"
    );
    assert!(
        body.contains("Change 5") && body.contains("3 revisions"),
        "the Revisions panel keeps its count: {body}"
    );
    assert!(strip(&body).contains("<span>file changed</span>"), "{body}");
}

/// An asset at `path` changed by `action`, its sides the blobs under the hashes `from` and `to`.
fn asset(path: &str, action: Action, from: Option<u8>, to: Option<u8>) -> RevisionDiffResponse {
    let address = |n: Option<u8>| {
        n.map(|n| Address {
            hash: Bytes::from(vec![n; 2]),
            context: Bytes::new(),
        })
    };
    let change = DiffChange {
        path: path.to_string(),
        action: action as i32,
        node_type: NodeType::File as i32,
        content_from: address(from),
        content_to: address(to),
        ..Default::default()
    };
    RevisionDiffResponse {
        payload: Some(Payload::Change(change)),
    }
}

impl Fixture {
    /// A binary (non-UTF-8) blob of `len` bytes under the hash `n`.
    pub(crate) fn binary_blob(&self, n: u8, len: usize) {
        let fragment = Fragment {
            flags: 0,
            size_payload: len as _,
            size_content: len as _,
        };
        self.lore
            .state
            .lock()
            .unwrap()
            .blobs
            .insert(vec![n; 2], (fragment, vec![0xff; len]));
    }
}

#[tokio::test]
async fn the_asset_files_growth_and_shrinkage_are_the_binary_totals() {
    let f = setup("topic").await;
    for (n, len) in [(0xa1, 2_048), (0xa2, 5_000), (0xa3, 3_000), (0xa4, 1_000), (0xa5, 700)] {
        f.binary_blob(n, len);
    }
    f.lore.state.lock().unwrap().diff = vec![
        asset("Content/A.umap", Action::Keep, Some(0xa1), Some(0xa2)),
        asset("Content/B.uasset", Action::Add, None, Some(0xa3)),
        asset("Content/C.uasset", Action::Delete, Some(0xa4), None),
        asset("Content/D.uasset", Action::Keep, Some(0xa4), Some(0xa5)),
    ];
    let (status, body) = f.compare("base=main&head=topic").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let strip = strip(&body);
    let added = format!(
        r#"<b class="chg"><span class="a">+{}</span></b><span>binary added</span>"#,
        size(2_952 + 3_000)
    );
    let removed = format!(
        r#"<b class="chg"><span class="d">−{}</span></b><span>binary removed</span>"#,
        size(1_000 + 300)
    );
    assert!(strip.contains(&added), "{added} missing: {strip}");
    assert!(strip.contains(&removed), "{removed} missing: {strip}");
    let files = strip.find("files changed").unwrap();
    assert!(
        files < strip.find("binary added").unwrap(),
        "the totals follow the files: {strip}"
    );
}

#[tokio::test]
async fn an_asset_whose_size_is_unknown_or_files_past_the_diffed_ones_leave_the_binary_totals_out() {
    let f = setup("topic").await;
    f.binary_blob(0xa1, 2_048);
    f.lore.state.lock().unwrap().diff = vec![
        asset("Content/A.umap", Action::Keep, Some(0xa1), Some(0xa1)),
        asset("Content/B.umap", Action::Keep, Some(0xa1), Some(0xee)),
    ];
    let (status, body) = f.compare("base=main&head=topic").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("could not be read"), "the unread side is said: {body}");
    assert!(
        !body.contains("binary added"),
        "an unknown size leaves the totals out: {body}"
    );

    let f = setup("topic").await;
    f.binary_blob(0xa1, 2_048);
    let mut diff = vec![asset("Content/A.umap", Action::Add, None, Some(0xa1))];
    diff.extend((0..MAX_DIFFS).map(|i| file(&format!("f{i}"))));
    f.lore.state.lock().unwrap().diff = diff;
    let (status, body) = f.compare("base=main&head=topic").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("the other 1 are only listed"), "{body}");
    assert!(
        !body.contains("binary added"),
        "a file not read may be an asset, so the totals would be short: {body}"
    );
}

#[tokio::test]
async fn the_bar_picks_base_and_head_from_the_branch_names_in_a_get_form() {
    let f = setup("topic").await;
    let (status, body) = f.compare("base=main&head=topic").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let action = format!("{}/compare", attr(&format!("/r/{REPO}")));
    assert!(
        body.contains(&format!(r#"<form method="get" action="{action}">"#)),
        "{body}"
    );
    let bar = bar(&body);
    let base = bar.find(r#"<select class="select mono" name="base" aria-label="Base"><option value="main" selected>main</option><option value="feature&#x2f;mine">feature&#x2f;mine</option><option value="topic">topic</option></select>"#);
    let head = bar.find(r#"<select class="select mono" name="head" aria-label="Head"><option value="main">main</option><option value="feature&#x2f;mine">feature&#x2f;mine</option><option value="topic" selected>topic</option></select>"#);
    let compare = bar.find(r#"<button class="btn sm" type="submit">Compare</button>"#);
    let swap = bar.find(">Swap</a>");
    let (base, head, compare, swap) = (
        base.expect(bar),
        head.expect(bar),
        compare.expect(bar),
        swap.expect(bar),
    );
    assert!(
        base < head && head < compare && compare < swap,
        "Base, Head, Compare, then Swap: {bar}"
    );
    assert!(
        bar.contains(r#"<span class="k">Base</span>"#) && bar.contains(r#"<span class="k">Head</span>"#),
        "{bar}"
    );
}

#[tokio::test]
async fn an_unknown_base_stays_selected_in_the_picker() {
    let f = setup("topic").await;
    let (status, body) = f.compare("base=nope&head=topic").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(bar(&body).contains(r#"name="base" aria-label="Base"><option value="nope" selected>nope</option><option value="main">main</option>"#), "{body}");
}

#[tokio::test]
async fn a_cut_listing_makes_the_pickers_free_text_inputs() {
    let f = setup("topic").await;
    {
        let mut state = f.lore.state.lock().unwrap();
        for i in 0..LISTING_CAP {
            let name = format!("filler/{i}");
            state.branches.push(Branch {
                id: branch_id(&name),
                name,
                ..Default::default()
            });
        }
    }
    let (status, body) = f.compare("base=main&head=topic").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let bar = bar(&body);
    assert!(
        bar.contains(r#"<input class="input mono" name="base" aria-label="Base" value="main">"#),
        "{bar}"
    );
    assert!(
        bar.contains(r#"<input class="input mono" name="head" aria-label="Head" value="topic">"#),
        "{bar}"
    );
    assert!(!bar.contains("<select"), "{bar}");
}
