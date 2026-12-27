//! Which two revisions a merge request's changed files are compared between, on the pages that show or count them: after
//! the target was merged into the source, once the request is merged, and when no merge base can be told.

use axum::http::StatusCode;
use lore_wire::lore::thin_client::v1::revision::Parent;
use lore_wire::lore::thin_client::v1::Revision;
use serde_json::json;
use tonic::Code;

use crate::browse_pages::tests::STALE;
use crate::fake_gateway::review::NOW;
use crate::lore::fake_lore::diff_header;
use crate::merge_request_files::tests::{above, modified, setup, viewed_form};
use crate::merge_request_pages::tests::{change, fixture, sig, sig_hex, tabs, Fixture};

const FORK: u8 = 2;
const OWN: &str = "src/a.txt";
/// [`OWN`] as a page escapes it.
const SHOWN: &str = "src&#x2f;a.txt";
const THEIRS: &str = "theirs.txt";

impl Fixture {
    /// The target branch's latest revision.
    fn target(&self, head: u8) {
        let mut state = self.lore.state.lock().unwrap();
        let main = state.branches.iter_mut().find(|branch| branch.name == "main");
        main.expect("the target branch").latest = sig(head);
    }

    /// loreserver's answer for `target` to `source`: from `base` when both moved, else one holds the other and the
    /// later signature is the later revision. The diff from `base` holds the source's own file alone.
    fn meet(&self, target: u8, source: u8, base: Option<u8>) {
        let mut state = self.lore.state.lock().unwrap();
        let ends = ((sig(target), target.into()), (sig(source), source.into()));
        let answer = vec![diff_header(ends.0, ends.1, base.map(sig)), change(THEIRS)];
        state.diffs.insert((sig(target).to_vec(), sig(source).to_vec()), answer);
        if let Some(base) = base {
            let own = vec![modified(OWN)];
            state.diffs.insert((sig(base).to_vec(), sig(source).to_vec()), own);
        }
    }

    /// Every page that shows or counts the files has the source's own file alone.
    async fn shows_its_own_file(&self, what: &str) {
        let (status, body) = self.files().await;
        assert_eq!(status, StatusCode::OK, "{what}: {body}");
        assert!(body.contains(SHOWN) && !body.contains(THEIRS), "{what}: {body}");
        assert!(!body.contains(STALE), "{what}: {body}");
        let (_, conversation) = self.page(&self.path(&self.mine)).await;
        let (_, revisions) = self.revisions().await;
        for page in [&body, &conversation, &revisions] {
            let tabs = tabs(page);
            assert!(
                tabs.contains(r#"Files changed <span class="count">1</span></a>"#),
                "{what}: {tabs}"
            );
        }
    }

    /// `mine` merged by the revision `landed`, whose first parent is `before`.
    fn landed(&self, landed: u8, before: u8) {
        self.set(&self.mine, "state", json!("merged"));
        self.set(&self.mine, "merged_at", json!(NOW));
        self.set(&self.mine, "merge_revision", json!(sig_hex(landed)));
        let revision = Revision {
            signature: sig(landed),
            parent_self: Some(Parent {
                signature: sig(before),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut state = self.lore.state.lock().unwrap();
        state.revisions.insert(sig(landed).to_vec(), revision);
    }
}

#[tokio::test]
async fn a_target_merged_into_the_source_brings_none_of_its_files_and_keeps_the_list_of_revisions() {
    // The target merged at 10 and again at 20; it stayed there, or moved on.
    for (what, target, source, base) in [
        ("never merged", 9, 5, Some(FORK)),
        ("merged once", 12, 15, Some(10)),
        ("merged twice", 22, 25, Some(20)),
    ] {
        let f = setup().await;
        f.chain(FORK, source);
        f.source(source, Some(("main", FORK)));
        f.target(target);
        f.meet(target, source, base);
        f.lore.state.lock().unwrap().diff = vec![modified(OWN), change(THEIRS)];
        f.shows_its_own_file(what).await;
        let (_, body) = f.revisions().await;
        assert!(
            body.contains(&format!("<b>{} revisions</b>", source - FORK)),
            "{what}: the request's own revisions, back to the fork point: {body}"
        );
    }
}

#[tokio::test]
async fn a_target_that_did_not_move_since_it_was_merged_is_the_base_itself() {
    let f = setup().await;
    f.chain(FORK, 15);
    f.source(15, Some(("main", FORK)));
    f.target(10);
    let own = vec![diff_header((sig(10), 10), (sig(15), 15), None), modified(OWN)];
    {
        let mut state = f.lore.state.lock().unwrap();
        state.diffs.insert((sig(10).to_vec(), sig(15).to_vec()), own);
        state.diff = vec![change(THEIRS)];
    }
    f.shows_its_own_file("the target's head is the base").await;
}

#[tokio::test]
async fn a_merged_request_is_compared_with_the_target_its_merge_was_made_on() {
    let f = setup().await;
    f.chain(FORK, 15);
    f.source(15, Some(("main", FORK)));
    // The target holds the source since 30; before that it was at 12.
    f.target(30);
    f.meet(30, 15, None);
    f.meet(12, 15, Some(10));
    f.landed(30, 12);
    f.shows_its_own_file("the merge revision's first parent").await;
}

#[tokio::test]
async fn a_fast_forwarded_request_is_compared_with_the_target_it_was_opened_on() {
    // 13 to 15 are the source's; the last is its own revision, or the merge of the target's 10.
    for (what, opened_on, base) in [
        ("several revisions", FORK, None),
        ("an update merge last", 12, Some(10)),
    ] {
        let f = setup().await;
        f.chain(FORK, 15);
        f.source(15, Some(("main", FORK)));
        f.set(&f.mine, "base_head", json!(sig_hex(opened_on)));
        f.target(15);
        f.meet(opened_on, 15, base);
        // The source's previous revision, the first parent of what landed, lacks the source's own file.
        f.meet(14, 15, None);
        if base.is_none() {
            let own = vec![diff_header((sig(opened_on), 2), (sig(15), 15), None), modified(OWN)];
            let ends = (sig(opened_on).to_vec(), sig(15).to_vec());
            f.lore.state.lock().unwrap().diffs.insert(ends, own);
        }
        f.landed(15, 14);
        f.shows_its_own_file(what).await;
    }
}

#[tokio::test]
async fn a_target_that_holds_the_source_already_leaves_the_one_the_request_was_opened_on() {
    let f = setup().await;
    f.chain(FORK, 15);
    f.source(15, Some(("main", FORK)));
    f.set(&f.mine, "base_head", json!(sig_hex(12)));
    f.target(30);
    f.meet(30, 15, None);
    f.meet(12, 15, Some(10));
    f.shows_its_own_file("a merge not recorded yet").await;
    // A merge found late names a revision past the merge.
    f.meet(29, 15, None);
    f.landed(30, 29);
    f.shows_its_own_file("a merge revision past the merge").await;
}

#[tokio::test]
async fn two_branches_with_no_common_history_are_a_notice_and_no_failure() {
    let f = setup().await;
    f.chain(FORK, 5);
    f.lore.state.lock().unwrap().refuse_diff_from = Some((sig(1).to_vec(), Code::FailedPrecondition));
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("have no common history"), "{body}");
    assert!(
        !body.contains("could not be read right now") && !body.contains("No files changed"),
        "{body}"
    );
    assert!(!body.contains(STALE), "an answer, not a miss: {body}");
    let (_, conversation) = f.page(&f.path(&f.mine)).await;
    assert!(
        tabs(&conversation).contains("/files\">Files changed</a>"),
        "no count: {conversation}"
    );
}

#[tokio::test]
async fn an_update_shows_earlier_comments_as_outdated_and_viewed_files_as_changed() {
    let f = setup().await;
    f.line_comment("Before the update", OWN, 10, "new", &sig_hex(5));
    f.set_mark(OWN, &sig_hex(5));
    let (_, body) = f.files().await;
    assert!(
        above(&body, "outdated").is_empty() && body.contains("Before the update"),
        "{body}"
    );
    f.chain(FORK, 15);
    f.source(15, Some(("main", FORK)));
    f.target(12);
    f.meet(12, 15, Some(10));
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(above(&body, "outdated").contains("Before the update"), "{body}");
    assert!(viewed_form(&body).contains("Changed since viewed"), "{body}");
}

#[tokio::test]
async fn an_unread_target_branch_is_told_and_leaves_the_one_the_request_was_opened_on() {
    let f = setup().await;
    f.source(15, Some(("main", FORK)));
    f.set(&f.mine, "base_head", json!(sig_hex(12)));
    f.meet(12, 15, Some(10));
    f.lore.state.lock().unwrap().branches.retain(|b| b.name != "main");
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("The target branch could not be read"), "{body}");
    assert!(body.contains(SHOWN) && !body.contains(THEIRS), "{body}");
}

#[tokio::test]
async fn a_source_without_a_fork_point_has_its_files_and_no_count_of_revisions() {
    let f = fixture().await;
    f.source(5, None);
    f.lore.state.lock().unwrap().diff = vec![modified(OWN)];
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(SHOWN) && !body.contains("The target branch could not be read"),
        "{body}"
    );
    assert!(tabs(&body).contains("/revisions\">Revisions</a>"), "{body}");
}
