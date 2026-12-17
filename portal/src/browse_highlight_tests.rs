//! The text file page's changed-line highlight over the fake loreserver: the lines the file's latest revision changed
//! from its parent, on the branch, pinned by `?rev=` and across a rename, with the footer saying what they mean; none for a first
//! revision, a parent read that fails, runs late, is binary or past the content cap, a change that does not end at
//! the shown content, and a copy;
//! and the line diff itself, none past its deadline.

use std::time::{Duration, Instant};

use axum::http::StatusCode;
use lore_wire::lore::model::v1::{Address, Fragment};
use lore_wire::lore::thin_client::v1::revision::Parent;
use lore_wire::lore::thin_client::v1::revision_diff_response::Payload as DiffPayload;
use lore_wire::lore::thin_client::v1::revision_tree_response::Payload;
use lore_wire::lore::thin_client::v1::{
    Action, DiffChange, NodeType, RevisionDiffResponse, RevisionTreeResponse, TreeNode, TreeRevision,
};
use tonic::codegen::Bytes;

use super::tests::{forked, page, portal, sig, REPO};
use crate::fake_issuer::FakeIssuer;
use crate::file_highlight::changed;
use crate::lore::content::CONTENT_CAP;
use crate::lore::fake_lore::FakeLore;
use crate::pages_history::hex;

const OLD: &[u8] = b"alpha\nbeta\ngamma\ndelta\n";
/// [`OLD`] with line 2 replaced and line 5 added.
const NEW: &[u8] = b"alpha\nBETA\ngamma\ndelta\nepsilon\n";
const FOOTER: &str = "Highlighted lines changed in the latest revision for this file.";

fn address(byte: u8) -> Address {
    Address {
        hash: Bytes::from(vec![byte; 32]),
        context: Bytes::new(),
    }
}

fn blob(bytes: &[u8]) -> (Fragment, Vec<u8>) {
    (
        Fragment {
            flags: 0,
            size_payload: bytes.len() as u32,
            size_content: bytes.len() as u64,
        },
        bytes.to_vec(),
    )
}

/// [`forked`] with a root `notes.txt` of [`NEW`] (address 7) last changed by m1, whose parent (m0, when
/// `parent`) held [`OLD`] (address 8); the diff from m0 to m1 modifies it.
fn edited(parent: bool) -> FakeLore {
    let fake = forked();
    let mut state = fake.state.lock().unwrap();
    let m1 = state.revisions.get_mut(&sig("m1").to_vec()).unwrap();
    if parent {
        m1.parent_self = Some(Parent {
            signature: sig("m0"),
            ..Default::default()
        });
    }
    let attribution = TreeRevision {
        index: 1,
        link_repository_index: 0,
        revision: Some(Box::new(m1.clone())),
    };
    let notes = TreeNode {
        path: "notes.txt".to_string(),
        node_type: NodeType::File as i32,
        address: Some(address(7)),
        last_revision_index: 1,
        ..Default::default()
    };
    state.tree = vec![
        RevisionTreeResponse {
            payload: Some(Payload::Revision(attribution)),
        },
        RevisionTreeResponse {
            payload: Some(Payload::Node(notes)),
        },
    ];
    state.blobs.insert(vec![7; 32], blob(NEW));
    state.blobs.insert(vec![8; 32], blob(OLD));
    let change = DiffChange {
        path: "notes.txt".to_string(),
        action: Action::Keep as i32,
        node_type: NodeType::File as i32,
        content_from: Some(address(8)),
        content_to: Some(address(7)),
        ..Default::default()
    };
    state.diff = vec![RevisionDiffResponse {
        payload: Some(DiffPayload::Change(change)),
    }];
    drop(state);
    fake
}

/// The row of line `n` as the page draws it: marked changed or not.
fn row(n: usize, changed: bool) -> String {
    let class = if changed { r#" class="hl""# } else { "" };
    format!(r#"<tr{class}><td class="ln">{n}</td>"#)
}

/// The file page of `notes.txt` over `fake`, at `query`.
async fn notes(fake: &FakeLore, query: &str) -> String {
    let issuer = FakeIssuer::start().await;
    let (app, session) = portal(&issuer, fake).await;
    let (status, body) = page(&app, &format!("/r/{REPO}/blob/notes.txt{query}"), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

fn assert_no_highlight(body: &str) {
    assert!(!body.contains(r#"class="hl""#) && !body.contains(FOOTER), "{body}");
    assert!(body.contains(&row(2, false)) && body.contains(&row(5, false)), "{body}");
}

#[tokio::test]
async fn the_text_page_highlights_the_lines_the_files_latest_revision_changed_on_the_branch_and_pinned() {
    let fake = edited(true);
    for query in [
        String::new(),
        format!("?rev={}", hex(&sig("m1"))),
        format!("?rev={}&branch=feature", hex(&sig("m1"))),
    ] {
        let body = notes(&fake, &query).await;
        for (n, changed) in [(1, false), (2, true), (3, false), (4, false), (5, true)] {
            assert!(body.contains(&row(n, changed)), "{query}: line {n}: {body}");
        }
        assert_eq!(body.matches(r#"class="hl""#).count(), 2, "{query}: {body}");
        assert!(body.contains(FOOTER), "{query}: {body}");
    }
}

#[tokio::test]
async fn a_file_renamed_and_edited_in_its_latest_revision_highlights_the_lines_it_changed() {
    let fake = edited(true);
    if let Some(DiffPayload::Change(change)) = &mut fake.state.lock().unwrap().diff[0].payload {
        change.action = Action::Move as i32;
        change.path_from = "old-notes.txt".to_string();
    }
    let body = notes(&fake, "").await;
    for (n, changed) in [(1, false), (2, true), (3, false), (4, false), (5, true)] {
        assert!(body.contains(&row(n, changed)), "line {n}: {body}");
    }
    assert!(body.contains(FOOTER), "{body}");
}

#[tokio::test]
async fn a_first_revision_has_no_highlight_and_reads_no_diff() {
    let fake = edited(false);
    assert_no_highlight(&notes(&fake, "").await);
    assert!(
        !fake.seen().iter().any(|seen| seen.method == "RevisionDiff"),
        "no parent, no diff"
    );
}

#[tokio::test]
async fn a_parent_read_that_fails_runs_late_or_is_not_text_shows_no_highlight() {
    let missing = edited(true);
    missing.state.lock().unwrap().blobs.remove(&vec![8; 32]);
    let body = notes(&missing, "").await;
    assert_no_highlight(&body);
    assert!(
        !body.contains(crate::browse_pages::tests::STALE),
        "a parent not found is an answer: {body}"
    );

    let refused = edited(true);
    refused.state.lock().unwrap().refuse_method = Some(("RevisionDiff", tonic::Code::Unavailable));
    let body = notes(&refused, "").await;
    assert_no_highlight(&body);
    assert!(
        body.contains(crate::browse_pages::tests::STALE),
        "a highlight read that failed is partial: {body}"
    );

    let late = edited(true);
    late.state.lock().unwrap().late_diff = Some((sig("m0").to_vec(), Duration::from_secs(5)));
    let started = Instant::now();
    let body = notes(&late, "").await;
    assert_no_highlight(&body);
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "the page does not wait for a late diff"
    );
    assert!(
        body.contains(crate::browse_pages::tests::STALE),
        "a highlight past its budget is partial: {body}"
    );

    let binary = edited(true);
    binary
        .state
        .lock()
        .unwrap()
        .blobs
        .insert(vec![8; 32], blob(b"alpha\0beta\n"));
    let body = notes(&binary, "").await;
    assert_no_highlight(&body);
    assert!(
        !body.contains(crate::browse_pages::tests::STALE),
        "a binary parent is an answer: {body}"
    );

    let large = edited(true);
    let past_cap = Fragment {
        flags: 0,
        size_payload: 3,
        size_content: CONTENT_CAP + 1,
    };
    large
        .state
        .lock()
        .unwrap()
        .blobs
        .insert(vec![8; 32], (past_cap, vec![1, 2, 3]));
    assert_no_highlight(&notes(&large, "").await);

    // A change that ends at another content is not the change that made the shown file.
    let other = edited(true);
    if let Some(DiffPayload::Change(change)) = &mut other.state.lock().unwrap().diff[0].payload {
        change.content_to = Some(address(9));
    }
    assert_no_highlight(&notes(&other, "").await);

    // A copy's other side is the file it was copied from, not this file's parent.
    let copied = edited(true);
    if let Some(DiffPayload::Change(change)) = &mut copied.state.lock().unwrap().diff[0].payload {
        change.action = Action::Copy as i32;
    }
    assert_no_highlight(&notes(&copied, "").await);
}

#[test]
fn the_line_diff_marks_inserted_and_replaced_lines_and_none_past_its_deadline() {
    let (old, new) = (std::str::from_utf8(OLD).unwrap(), std::str::from_utf8(NEW).unwrap());
    let later = Instant::now() + Duration::from_secs(10);
    assert_eq!(changed(old, new, later), Some(vec![false, true, false, false, true]));
    // Lines only removed mark nothing on the new side.
    assert_eq!(changed(new, "alpha\ngamma\n", later), Some(vec![false, false]));
    assert_eq!(changed(old, old, later), Some(vec![false; 4]));
    assert_eq!(changed(old, new, Instant::now()), None);
}
