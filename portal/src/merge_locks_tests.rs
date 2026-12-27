//! The files locked by others that the merge box, the Compare page and the new merge request page list, by where the
//! target stands against the source: moved since the source left it, behind it (whatever the revision numbers say), and
//! with the read of the source's own changes failing or late.

use std::time::Instant;

use axum::http::StatusCode;
use serde_json::{json, Value};
use tonic::Code;

use crate::browse_pages::tests::STALE;
use crate::browse_pages::COUNT_BUDGET;
use crate::change_summary::SUMMARY_TIME;
use crate::fake_gateway::review::NOW;
use crate::lore::fake_lore::diff_header;

use super::tests::{change, fixture, merge_box, sig, sig_hex, Fixture, BOB, BOB_HANDLE, MINE, REPO};

/// The heads of `main` and of the source branch in the fixture, and the common ancestor of a moved target.
const TARGET: u8 = 1;
const SOURCE: u8 = 2;
const BASE: u8 = 9;

const OURS: &str = "Content/Mine.umap";
const THEIRS: &str = "Content/Theirs.umap";

#[derive(Clone, Copy, PartialEq)]
enum Target {
    Moved,
    Behind,
    /// Behind by the graph, the source numbered lower than the target: a rewritten target looks like this.
    NumberedLower,
    /// Moved, and the read of the source's own changes is refused.
    ChangesUnread,
    /// Moved, and that read answers only long after its budget.
    ChangesLate,
}

/// Bob holds [`OURS`], which only the source changes, and Cid [`THEIRS`], which only the target does.
async fn setup(target: Target) -> Fixture {
    let f = fixture().await;
    f.set(&f.mine, "source_head", json!(sig_hex(SOURCE)));
    let lock = |path: &str, owner: (&str, &str)| -> Value {
        json!({ "branch": MINE, "path": path, "owner_id": owner.0, "owner_handle": owner.1, "locked_at": NOW })
    };
    f.gateway.state.lock().unwrap().locks = vec![lock(OURS, (BOB, BOB_HANDLE)), lock(THEIRS, ("user-cid", "Cid#0001"))];
    let mut state = f.lore.state.lock().unwrap();
    let ends = |from_number, base: Option<u8>| diff_header((sig(TARGET), from_number), (sig(SOURCE), 4), base.map(sig));
    // As loreserver v0.16.0 answers target head -> source head in each case.
    let answer = match target {
        Target::Moved | Target::ChangesUnread | Target::ChangesLate => vec![ends(5, Some(BASE)), change(THEIRS)],
        Target::Behind => vec![ends(2, None), change(OURS)],
        Target::NumberedLower => vec![ends(7, None), change(OURS)],
    };
    state.diffs.insert((sig(TARGET).to_vec(), sig(SOURCE).to_vec()), answer);
    let own = vec![diff_header((sig(BASE), 3), (sig(SOURCE), 4), None), change(OURS)];
    state.diffs.insert((sig(BASE).to_vec(), sig(SOURCE).to_vec()), own);
    if target == Target::ChangesUnread {
        state.refuse_diff_from = Some((sig(BASE).to_vec(), Code::Unavailable));
    }
    if target == Target::ChangesLate {
        state.late_diff = Some((sig(BASE).to_vec(), COUNT_BUDGET * 8));
    }
    drop(state);
    f
}

async fn shown(f: &Fixture, path: &str) -> String {
    let (status, body) = f.page(path).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

async fn box_of(target: Target) -> String {
    let f = setup(target).await;
    let body = shown(&f, &f.path(&f.mine)).await;
    assert_eq!(
        body.contains(STALE),
        target == Target::ChangesUnread,
        "only a failed read is partial: {body}"
    );
    merge_box(&body).to_string()
}

async fn compare_of(target: Target) -> String {
    let f = setup(target).await;
    shown(&f, &format!("/r/{REPO}/compare?base=main&head=feature%2Fmine")).await
}

async fn new_of(target: Target) -> String {
    let f = setup(target).await;
    shown(&f, &format!("/r/{REPO}/mr/new?base=main&head=feature%2Fmine")).await
}

#[tokio::test]
async fn the_merge_box_lists_the_locks_on_what_the_source_changed() {
    for target in [Target::Moved, Target::Behind, Target::NumberedLower] {
        let shown = box_of(target).await;
        assert!(shown.contains("1 changed file locked by others"), "{shown}");
        assert!(shown.contains("Mine.umap") && !shown.contains("Theirs.umap"), "{shown}");
    }
    let unread = box_of(Target::ChangesUnread).await;
    assert!(
        unread.contains("2 files locked by others on the branch; the changed files could not be read"),
        "{unread}"
    );
    assert!(!unread.contains("No changed files locked"), "{unread}");
    assert!(unread.contains("No conflicts with"), "mergeability was read: {unread}");
}

#[tokio::test]
async fn compare_counts_the_locks_on_what_the_source_changed() {
    for target in [Target::Moved, Target::Behind, Target::NumberedLower] {
        let body = compare_of(target).await;
        assert!(body.contains("1 file locked by Bob#5678"), "{body}");
    }
    let unread = compare_of(Target::ChangesUnread).await;
    assert!(unread.contains("2 files locked by others on the branch"), "{unread}");
    assert!(unread.contains("Can merge without conflicts"), "{unread}");
    assert!(unread.contains(STALE), "{unread}");
}

#[tokio::test]
async fn the_new_merge_request_page_lists_the_locks_on_what_the_source_changed() {
    for target in [Target::Moved, Target::Behind, Target::NumberedLower] {
        let body = new_of(target).await;
        assert!(body.contains("1 file is locked by someone else"), "{body}");
        assert!(body.contains("Mine.umap") && !body.contains("Theirs.umap"), "{body}");
    }
    let unread = new_of(Target::ChangesUnread).await;
    assert!(unread.contains("2 files are locked by others"), "{unread}");
    assert!(
        unread.contains("Mine.umap") && unread.contains("Theirs.umap"),
        "{unread}"
    );
    assert!(unread.contains("Can merge without conflicts"), "{unread}");
    assert!(unread.contains(STALE), "{unread}");
}

#[tokio::test]
async fn a_late_read_of_the_sources_changes_is_a_failed_one_within_the_budget() {
    let f = setup(Target::ChangesLate).await;
    let started = Instant::now();
    let body = shown(&f, &f.path(&f.mine)).await;
    assert!(
        started.elapsed() < COUNT_BUDGET * 4,
        "the merge box waits for the budget, not the diff"
    );
    let shown_box = merge_box(&body);
    assert!(
        shown_box.contains("2 files locked by others on the branch; the changed files could not be read"),
        "{shown_box}"
    );
    assert!(!shown_box.contains("No changed files locked"), "{shown_box}");
    assert!(
        shown_box.contains("No conflicts with"),
        "mergeability was read: {shown_box}"
    );
    assert!(body.contains(STALE), "{body}");

    let started = Instant::now();
    let body = shown(&f, &format!("/r/{REPO}/mr/new?base=main&head=feature%2Fmine")).await;
    // The form's summary diffs from the same merge base, under its own deadline.
    assert!(
        started.elapsed() < SUMMARY_TIME + COUNT_BUDGET,
        "the new merge request page waits for its deadlines, not the diff"
    );
    assert!(body.contains("2 files are locked by others"), "{body}");
    assert!(body.contains("Can merge without conflicts"), "{body}");
    assert!(body.contains(STALE), "{body}");
}
