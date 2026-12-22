use std::time::Instant;

use axum::http::StatusCode;
use lore_wire::lore::model::v1::{Address, Fragment, Repository};
use lore_wire::lore::thin_client::v1::revision_diff_response::Payload;
use lore_wire::lore::thin_client::v1::{
    Action, ContentDiffHeader, DiffChange, DiffConflict, NodeType, RevisionDiffResponse,
};
use tonic::codegen::Bytes;
use tonic::Code;

use crate::browse_pages::COUNT_BUDGET;
use crate::lore::history::DIFF_CAP;
use crate::merge_box::KIND_CAP;
use crate::pages::size;

use super::{
    assert_numbered, branch_id, change, escaped, fixture, merge_box, sig, sig_hex, tabs, Fixture, BOB, BOB_HANDLE,
    OTHER, REPO,
};

#[tokio::test]
async fn revisions_are_listed_newest_first_back_to_the_fork_point_each_linking_its_revision() {
    let f = fixture().await;
    f.chain(2, 5);
    f.source(5, Some(("main", 2)));
    let (status, body) = f.revisions().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let links: Vec<usize> = (3..=5u8)
        .rev()
        .map(|n| {
            let link = format!(
                r#"href="{}&#x2f;rev&#x2f;{}">Change {n}</a>"#,
                escaped(&format!("/r/{REPO}")),
                sig_hex(n)
            );
            body.find(&link)
                .unwrap_or_else(|| panic!("revision {n} links its page: {body}"))
        })
        .collect();
    assert!(links.windows(2).all(|w| w[0] < w[1]), "newest first: {links:?}");
    assert!(
        !body.contains(">Change 2</a>"),
        "the fork point is the target's revision, not listed: {body}"
    );
    assert!(
        body.contains("<b>3 revisions</b>") && !body.contains("fork point unknown"),
        "{body}"
    );
    assert_numbered(&body, "Mine open", f.number_of(&f.mine));
    let walked = f.lore.state.lock().unwrap().histories.clone();
    assert_eq!(walked.len(), 1, "one history read");
    assert_eq!(
        (walked[0].source.clone(), walked[0].target.clone()),
        (Some(sig(5)), Some(sig(2)))
    );
}

#[tokio::test]
async fn each_revisions_author_is_named_by_one_lore_users_call_else_shown_as_unknown_user() {
    for (named, failing) in [(true, false), (false, false), (false, true)] {
        let f = fixture().await;
        f.chain(2, 5);
        f.source(5, Some(("main", 2)));
        f.authored_by_bob(named);
        if failing {
            f.gateway.state.lock().unwrap().users_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
        }
        let (status, body) = f.revisions().await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let shown = if named { BOB_HANDLE } else { crate::views::UNKNOWN_USER };
        let rows = &body[body.find(">Change 5</a>").expect("the revision rows")..];
        assert!(
            rows.contains(shown) && !rows.contains(&BOB[..8]),
            "{named} {failing}: {rows}"
        );
        assert_eq!(
            body.contains(crate::browse_pages::tests::STALE),
            failing,
            "only a failed lorehub.users call marks the page: {named}: {body}"
        );
        assert_eq!(f.users_calls(), 1, "one lorehub.users call for the page");
    }
}

#[tokio::test]
async fn a_walk_with_more_counts_its_page_with_a_plus() {
    let f = fixture().await;
    f.chain(2, 150);
    f.source(150, Some(("main", 2)));
    let (status, body) = f.revisions().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("<b>100+ revisions</b>"), "{body}");
}

#[tokio::test]
async fn a_source_forked_from_another_branch_or_from_none_is_listed_from_its_head_with_the_fork_point_unknown() {
    for fork in [Some(("other", 2)), None] {
        let f = fixture().await;
        f.chain(2, 4);
        f.source(4, fork);
        let (status, body) = f.revisions().await;
        assert_eq!(status, StatusCode::OK, "{fork:?}: {body}");
        assert!(body.contains("fork point unknown"), "{fork:?}: {body}");
        assert!(
            body.contains(">Change 4</a>") && body.contains(">Change 3</a>"),
            "{fork:?}: {body}"
        );
        let walked = f.lore.state.lock().unwrap().histories.clone();
        assert_eq!(walked.len(), 1, "{fork:?}: one history read");
        assert_eq!(walked[0].source, Some(sig(4)), "{fork:?}: from the source head");
        assert_eq!(walked[0].target, None, "{fork:?}: no target");
    }
}

#[tokio::test]
async fn a_history_that_cannot_be_read_is_a_notice_never_no_revisions() {
    let f = fixture().await;
    // The head is in no graph: the branches read, the walk fails.
    f.source(9, Some(("main", 2)));
    let (status, body) = f.revisions().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("The revisions could not be read right now"), "{body}");
    assert!(
        !body.contains("No revisions") && !body.contains("revisions</b>"),
        "a failure shown as a list: {body}"
    );
    let f = fixture().await;
    f.chain(2, 5);
    f.source(5, Some(("main", 2)));
    f.lore.state.lock().unwrap().refuse = Some(Code::Internal);
    let (status, body) = f.revisions().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("The revisions could not be read right now"), "{body}");
}

#[tokio::test]
async fn the_revisions_of_an_unreadable_or_unnamed_repository_are_not_found() {
    let f = fixture().await;
    f.gateway.state.lock().unwrap().reviews.unreadable = vec![REPO.to_string()];
    let (status, _) = f.revisions().await;
    assert_eq!(status, StatusCode::NOT_FOUND, "an unreadable repository");
    let (status, _) = f.page(&format!("/r/not-an-id/mr/{}/revisions", f.mine)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "a URL naming no repository");
    let (status, _) = f.page(&format!("/r/{OTHER}/mr/{}/revisions", f.mine)).await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "a merge request of REPO under OTHER's URL"
    );
}

#[tokio::test]
async fn both_pages_show_the_tabs_with_their_own_on() {
    let f = fixture().await;
    f.chain(2, 3);
    f.source(3, Some(("main", 2)));
    let href = escaped(&f.path(&f.mine));
    let (_, conversation) = f.page(&f.path(&f.mine)).await;
    let (_, revisions) = f.revisions().await;
    for (page, on) in [(&conversation, "Conversation"), (&revisions, "Revisions")] {
        let tabs = tabs(page);
        // Both pages count the files and the revisions.
        let (files, revisions) = (
            r#"Files changed <span class="count">0</span></a>"#,
            r#"Revisions <span class="count">1</span></a>"#,
        );
        assert!(
            tabs.contains(&format!(r#"href="{href}/files">{files}"#)),
            "{on}: {tabs}"
        );
        let conversation_on = tabs.contains(&format!(r#"<a class="tab on" href="{href}">Conversation"#));
        let revisions_on = tabs.contains(&format!(r#"<a class="tab on" href="{href}/revisions">{revisions}"#));
        assert_eq!(
            (conversation_on, revisions_on),
            (on == "Conversation", on == "Revisions"),
            "{on}: {tabs}"
        );
        let revisions_off = tabs.contains(&format!(r#"<a class="tab" href="{href}/revisions">{revisions}"#));
        assert!(
            revisions_on || revisions_off,
            "{on}: the revisions tab with its label: {tabs}"
        );
    }
    assert!(
        conversation.contains("wants to merge 1 revision from"),
        "one revision, singular: {conversation}"
    );
    assert!(
        revisions.contains("wants to merge 1 revision from"),
        "one revision, singular: {revisions}"
    );
}

#[tokio::test]
async fn the_revisions_page_leaves_out_a_files_count_it_could_not_read_and_a_revision_count_without_a_fork_point() {
    let f = fixture().await;
    f.chain(2, 5);
    f.source(5, Some(("main", 2)));
    f.lore.state.lock().unwrap().refuse_method = Some(("RevisionDiff", Code::Unavailable));
    let (status, body) = f.revisions().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let tabs = tabs(&body);
    assert!(tabs.contains("/files\">Files changed</a>"), "no files count: {tabs}");
    assert!(
        tabs.contains(r#"Revisions <span class="count">3</span></a>"#),
        "the revisions are still counted: {tabs}"
    );
    assert!(body.contains("wants to merge 3 revisions from"), "{body}");
    assert!(
        body.contains(crate::browse_pages::tests::STALE),
        "a files count left out is partial: {body}"
    );

    f.lore.state.lock().unwrap().refuse_method = None;
    f.source(5, None);
    let (status, body) = f.revisions().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let bar = self::tabs(&body);
    assert!(
        bar.contains(r#"Files changed <span class="count">0</span></a>"#),
        "{bar}"
    );
    assert!(
        bar.contains("/revisions\">Revisions</a>"),
        "no fork point, no revision count: {bar}"
    );
    assert!(
        body.contains(r#"wants to merge <span class="ref">feature&#x2f;mine</span>"#),
        "{body}"
    );
    assert!(
        !body.contains(crate::browse_pages::tests::STALE),
        "no fork point is an answer: {body}"
    );
}

/// The address of the test content under the hash `n`.
fn address(n: u8) -> Address {
    Address {
        hash: Bytes::from(vec![n; 2]),
        context: Bytes::new(),
    }
}

/// A file at `path` changed by `action`, its sides the blobs under the hashes `from` and `to`.
fn file_change(path: &str, action: Action, from: Option<u8>, to: Option<u8>) -> RevisionDiffResponse {
    let change = DiffChange {
        path: path.to_string(),
        action: action as i32,
        node_type: NodeType::File as i32,
        content_from: from.map(address),
        content_to: to.map(address),
        ..Default::default()
    };
    RevisionDiffResponse {
        payload: Some(Payload::Change(change)),
    }
}

/// A conflict on the file `path`: both sides changed the ancestor's content `base`, the target's to `base + 1`, the
/// source's to `base + 2`, the hash the fake answers `ContentDiff` by.
fn file_conflict(path: &str, base: u8) -> RevisionDiffResponse {
    let half = |to: u8| DiffChange {
        path: path.to_string(),
        action: Action::Keep as i32,
        node_type: NodeType::File as i32,
        content_from: Some(address(base)),
        content_to: Some(address(to)),
        ..Default::default()
    };
    let conflict = DiffConflict {
        change_from: Some(half(base + 1)),
        change_to: Some(half(base + 2)),
    };
    RevisionDiffResponse {
        payload: Some(Payload::Conflict(conflict)),
    }
}

impl Fixture {
    /// `ContentDiff`'s header for the conflict `file_conflict(_, base)`.
    fn content_diff(&self, base: u8, header: ContentDiffHeader) {
        self.lore
            .state
            .lock()
            .unwrap()
            .content_diffs
            .insert(vec![base + 2; 2], header);
    }
}

/// The side panel's Details list of `body`.
fn details(body: &str) -> &str {
    let start = body
        .find(r#"<div class="k">Details</div>"#)
        .expect("the page has its Details");
    &body[start..start + body[start..].find("</dl>").unwrap()]
}

#[tokio::test]
async fn the_head_the_tabs_and_details_count_the_revisions_back_to_the_fork_point_and_the_changed_files() {
    let f = fixture().await;
    f.chain(2, 5);
    f.source(5, Some(("main", 2)));
    f.lore.state.lock().unwrap().diff = vec![
        file_change("Config/A.ini", Action::Add, None, Some(0x31)),
        file_change("Config/B.ini", Action::Delete, Some(0x32), None),
    ];
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(r#"wants to merge 3 revisions from <span class="ref">feature&#x2f;mine</span>"#),
        "{body}"
    );
    let tabs = tabs(&body);
    assert!(
        tabs.contains(r#"Files changed <span class="count">2</span></a>"#),
        "{tabs}"
    );
    assert!(tabs.contains(r#"Revisions <span class="count">3</span></a>"#), "{tabs}");
    let details = details(&body);
    assert!(details.contains("<dt>Revisions</dt><dd>3</dd>"), "{details}");
    assert!(
        !details.contains("<dt>Binary</dt>"),
        "no asset file read, no binary line: {details}"
    );
    let walked = f.lore.state.lock().unwrap().histories.clone();
    assert_eq!(walked.len(), 1, "one history read");
    assert_eq!(
        (walked[0].source.clone(), walked[0].target.clone()),
        (Some(sig(5)), Some(sig(2)))
    );
}

#[tokio::test]
async fn a_source_with_no_fork_point_counts_its_files_and_not_its_revisions() {
    let f = fixture().await;
    f.chain(2, 4);
    f.source(4, None);
    f.lore.state.lock().unwrap().diff = vec![file_change("Config/A.ini", Action::Add, None, Some(0x31))];
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(r#"wants to merge <span class="ref">feature&#x2f;mine</span>"#),
        "no count, no number: {body}"
    );
    let tabs = tabs(&body);
    assert!(
        tabs.contains(r#"Files changed <span class="count">1</span></a>"#),
        "{tabs}"
    );
    assert!(tabs.contains("/revisions\">Revisions</a>"), "{tabs}");
    assert!(!details(&body).contains("<dt>Revisions</dt>"), "{body}");
    assert!(
        f.lore.state.lock().unwrap().histories.is_empty(),
        "no fork point, no walk"
    );
}

#[tokio::test]
async fn more_than_a_history_page_of_revisions_counts_with_a_plus() {
    let f = fixture().await;
    f.chain(2, 150);
    f.source(150, Some(("main", 2)));
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("wants to merge 100+ revisions from"), "{body}");
    assert!(
        tabs(&body).contains(r#"Revisions <span class="count">100+</span></a>"#),
        "{body}"
    );
    assert!(details(&body).contains("<dt>Revisions</dt><dd>100+</dd>"), "{body}");
}

#[tokio::test]
async fn a_revision_walk_past_the_count_budget_is_left_out_and_the_page_renders() {
    let f = fixture().await;
    f.chain(2, 5);
    f.source(5, Some(("main", 2)));
    f.lore.state.lock().unwrap().late_history = Some((sig(5).to_vec(), COUNT_BUDGET * 5));
    let started = Instant::now();
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        started.elapsed() < COUNT_BUDGET * 4,
        "the page waits for the budget, not the walk"
    );
    assert!(
        body.contains(r#"wants to merge <span class="ref">feature&#x2f;mine</span>"#),
        "{body}"
    );
    assert!(!details(&body).contains("<dt>Revisions</dt>"), "{body}");
    let tabs = tabs(&body);
    assert!(tabs.contains("/revisions\">Revisions</a>"), "{tabs}");
    assert!(
        tabs.contains(r#"Files changed <span class="count">0</span></a>"#),
        "the files are counted in time: {tabs}"
    );
}

#[tokio::test]
async fn a_files_diff_past_its_cap_counts_with_a_plus() {
    let f = fixture().await;
    f.lore.state.lock().unwrap().diff = (0..=DIFF_CAP).map(|i| change(&format!("file{i}"))).collect();
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        tabs(&body).contains(r#"Files changed <span class="count">1,000+</span></a>"#),
        "{body}"
    );
}

#[tokio::test]
async fn details_sum_what_the_asset_files_grew_and_shrank_by() {
    let f = fixture().await;
    for (n, len) in [(0xa1, 2_048), (0xa2, 5_000), (0xa3, 3_000), (0xa4, 1_000), (0xa5, 700)] {
        f.binary_blob(n, len);
    }
    f.lore.state.lock().unwrap().diff = vec![
        file_change("Content/A.umap", Action::Keep, Some(0xa1), Some(0xa2)),
        file_change("Content/B.uasset", Action::Add, None, Some(0xa3)),
        file_change("Content/C.uasset", Action::Delete, Some(0xa4), None),
        file_change("Content/D.uasset", Action::Keep, Some(0xa4), Some(0xa5)),
    ];
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let line = format!(
        r#"<dt>Binary</dt><dd class="chg"><span class="a">+{}</span> <span class="d">−{}</span></dd>"#,
        size(2_952 + 3_000),
        size(1_000 + 300)
    );
    let details = details(&body);
    assert!(details.contains(&line), "{line} missing: {details}");
    assert!(
        tabs(&body).contains(r#"Files changed <span class="count">4</span></a>"#),
        "{body}"
    );
}

#[tokio::test]
async fn a_refused_files_diff_leaves_the_files_count_and_the_binary_line_out_and_the_page_renders() {
    let f = fixture().await;
    f.chain(2, 5);
    f.source(5, Some(("main", 2)));
    f.binary_blob(0xa1, 2_048);
    f.lore.state.lock().unwrap().diff = vec![file_change("Content/B.uasset", Action::Add, None, Some(0xa1))];
    f.lore.state.lock().unwrap().refuse_method = Some(("RevisionDiff", Code::Unavailable));
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let tabs = tabs(&body);
    assert!(tabs.contains("/files\">Files changed</a>"), "no files count: {tabs}");
    assert!(
        tabs.contains(r#"Revisions <span class="count">3</span></a>"#),
        "the revisions are still counted: {tabs}"
    );
    assert!(!details(&body).contains("<dt>Binary</dt>"), "{body}");
}

#[tokio::test]
async fn a_files_diff_past_the_count_budget_leaves_the_files_count_and_the_binary_line_out_and_the_page_renders() {
    let f = fixture().await;
    f.chain(2, 5);
    f.source(5, Some(("main", 2)));
    f.binary_blob(0xa1, 2_048);
    {
        let mut state = f.lore.state.lock().unwrap();
        state.diff = vec![file_change("Content/B.uasset", Action::Add, None, Some(0xa1))];
        // Only the counts' diff starts at the fork point: the merge box diffs from the target's head, and reads a second
        // time, from a common ancestor, only when that answer names one, which this one does not.
        state.late_diff = Some((sig(2).to_vec(), COUNT_BUDGET * 5));
    }
    let started = Instant::now();
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        started.elapsed() < COUNT_BUDGET * 4,
        "the page waits for the budget, not the diff"
    );
    let tabs = tabs(&body);
    assert!(tabs.contains("/files\">Files changed</a>"), "no files count: {tabs}");
    assert!(
        tabs.contains(r#"Revisions <span class="count">3</span></a>"#),
        "the revisions are counted in time: {tabs}"
    );
    assert!(!details(&body).contains("<dt>Binary</dt>"), "{body}");
    assert!(
        body.contains(crate::browse_pages::tests::STALE),
        "a files count past the budget is partial: {body}"
    );
}

#[tokio::test]
async fn the_counts_read_each_side_the_sizes_need_once_and_no_folder() {
    let f = fixture().await;
    f.binary_blob(0xa1, 2_048);
    f.binary_blob(0xa2, 5_000);
    let text = b"[Game]\nName=Swarog\n".to_vec();
    let fragment = Fragment {
        flags: 0,
        size_payload: text.len() as _,
        size_content: text.len() as _,
    };
    f.lore
        .state
        .lock()
        .unwrap()
        .blobs
        .insert(vec![0x31; 2], (fragment, text));
    f.lore.state.lock().unwrap().diff = vec![
        file_change("Content/A.umap", Action::Keep, Some(0xa1), Some(0xa2)),
        file_change("Config/B.ini", Action::Delete, Some(0x31), None),
        RevisionDiffResponse {
            payload: Some(Payload::Change(DiffChange {
                path: "Content".to_string(),
                action: Action::Keep as i32,
                node_type: NodeType::Directory as i32,
                content_from: Some(address(0x41)),
                content_to: Some(address(0x42)),
                ..Default::default()
            })),
        },
    ];
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut gets = f.lore.state.lock().unwrap().gets.clone();
    gets.sort();
    assert_eq!(
        gets,
        vec![vec![0x31; 2], vec![0xa1; 2], vec![0xa2; 2]],
        "one read per file side, none of a folder"
    );
    assert!(
        tabs(&body).contains(r#"Files changed <span class="count">2</span></a>"#),
        "{body}"
    );
    let line = format!(
        r#"<dt>Binary</dt><dd class="chg"><span class="a">+{}</span> <span class="d">−{}</span></dd>"#,
        size(2_952),
        size(0)
    );
    assert!(
        details(&body).contains(&line),
        "the text file adds nothing to the asset's growth: {line} missing: {body}"
    );
}

fn header(binary: bool, conflict_count: u32) -> ContentDiffHeader {
    ContentDiffHeader {
        binary,
        has_conflicts: conflict_count > 0,
        conflict_count,
        ..Default::default()
    }
}

#[tokio::test]
async fn each_conflicting_file_names_its_kind_from_one_content_diff_over_the_ancestor() {
    let f = fixture().await;
    f.lore.state.lock().unwrap().diff = vec![
        file_conflict("Content/Map.umap", 0x10),
        file_conflict("Config/Game.ini", 0x20),
    ];
    f.content_diff(0x10, header(true, 0));
    f.content_diff(0x20, header(false, 2));
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    for text in [
        r#"<li><span class="mono">Content&#x2f;Map.umap</span><span class="dim">binary · both sides changed</span></li>"#,
        r#"<li><span class="mono">Config&#x2f;Game.ini</span><span class="dim">text · 2 hunks</span></li>"#,
    ] {
        assert!(shown.contains(text), "{text} missing: {shown}");
    }
    let requests = f.lore.state.lock().unwrap().content_diff_requests.clone();
    assert_eq!(requests.len(), 2, "one ContentDiff per conflict");
    for (request, base) in requests.iter().zip([0x10u8, 0x20]) {
        let hash = |a: &Option<Address>| a.as_ref().map(|a| a.hash.to_vec());
        assert_eq!(
            hash(&request.address_base),
            Some(vec![base; 2]),
            "over the ancestor's content"
        );
        assert_eq!(
            hash(&request.address_from),
            Some(vec![base + 1; 2]),
            "the target's side"
        );
        assert_eq!(hash(&request.address_to), Some(vec![base + 2; 2]), "the source's side");
        assert_eq!(request.max_diff_size, Some(1), "the header alone");
    }
}

#[tokio::test]
async fn a_text_conflict_with_one_hunk_is_singular_and_a_merge_with_no_region_names_no_kind() {
    let f = fixture().await;
    f.lore.state.lock().unwrap().diff = vec![file_conflict("A.ini", 0x10), file_conflict("B.ini", 0x20)];
    f.content_diff(0x10, header(false, 1));
    f.content_diff(0x20, header(false, 0));
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    assert!(
        shown.contains(r#"<span class="mono">A.ini</span><span class="dim">text · 1 hunk</span>"#),
        "{shown}"
    );
    assert!(shown.contains(r#"<span class="mono">B.ini</span></li>"#), "{shown}");
}

#[tokio::test]
async fn only_the_first_kind_cap_conflicts_are_read_and_the_rest_are_listed_by_path_alone() {
    let f = fixture().await;
    let count = KIND_CAP as u8 + 1;
    f.lore.state.lock().unwrap().diff = (0..count)
        .map(|i| file_conflict(&format!("file{i:02}"), i * 4))
        .collect();
    for i in 0..count {
        f.content_diff(i * 4, header(true, 0));
    }
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        f.lore.state.lock().unwrap().content_diff_requests.len(),
        KIND_CAP,
        "one read per conflict, at most the cap"
    );
    let shown = merge_box(&body);
    assert_eq!(
        shown.matches("binary · both sides changed").count(),
        KIND_CAP,
        "{shown}"
    );
    let last = format!(r#"<span class="mono">file{:02}</span></li>"#, KIND_CAP);
    assert!(
        shown.contains(&last),
        "the file past the cap is listed by path alone: {shown}"
    );
}

#[tokio::test]
async fn kinds_past_the_count_budget_are_left_out_and_the_page_renders() {
    let f = fixture().await;
    f.lore.state.lock().unwrap().diff = vec![file_conflict("A.ini", 0x10)];
    f.content_diff(0x10, header(false, 2));
    f.lore.state.lock().unwrap().late_content_diff = Some(COUNT_BUDGET * 5);
    let started = Instant::now();
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        started.elapsed() < COUNT_BUDGET * 4,
        "the page waits for the budget, not the read"
    );
    let shown = merge_box(&body);
    assert!(
        shown.contains(r#"<span class="mono">A.ini</span></li>"#) && !shown.contains("hunks"),
        "{shown}"
    );
    assert!(
        body.contains(crate::browse_pages::tests::STALE),
        "kinds past the budget are partial: {body}"
    );
}

#[tokio::test]
async fn a_failed_content_diff_names_no_kind_and_the_page_renders() {
    let f = fixture().await;
    f.lore.state.lock().unwrap().diff = vec![file_conflict("A.ini", 0x10)];
    f.content_diff(0x10, header(false, 2));
    f.lore.state.lock().unwrap().refuse_method = Some(("ContentDiff", Code::Unavailable));
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    assert!(
        shown.contains("1 file has conflicts") || shown.contains("conflict"),
        "{shown}"
    );
    assert!(
        shown.contains(r#"<span class="mono">A.ini</span></li>"#) && !shown.contains("hunks"),
        "{shown}"
    );
    assert!(
        body.contains(crate::browse_pages::tests::STALE),
        "a kind that failed is partial: {body}"
    );
}

#[tokio::test]
async fn a_repository_past_the_first_page_of_names_is_named_by_its_own_read_and_the_page_is_whole() {
    let f = past_the_first_page_of_names().await;
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("game") && !body.contains(crate::repository_names::UNKNOWN_REPOSITORY),
        "{body}"
    );
    assert!(
        !body.contains(crate::browse_pages::tests::STALE),
        "a name read by id is no miss: {body}"
    );
    assert!(
        f.lore.seen().iter().any(|seen| seen.method == "RepositoryGet"),
        "read by id"
    );
}

#[tokio::test]
async fn a_failed_name_read_past_the_first_page_is_unknown_never_the_id_and_the_page_is_partial() {
    let f = past_the_first_page_of_names().await;
    f.lore.state.lock().unwrap().refuse_method = Some(("RepositoryGet", Code::Unavailable));
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(crate::repository_names::UNKNOWN_REPOSITORY), "{body}");
    assert!(
        body.contains(crate::browse_pages::tests::STALE),
        "a failed name read is partial: {body}"
    );
}

#[tokio::test]
async fn a_name_past_the_first_page_lore_does_not_find_is_unknown_and_the_page_is_whole() {
    let f = past_the_first_page_of_names().await;
    f.lore.state.lock().unwrap().refuse_method = Some(("RepositoryGet", Code::NotFound));
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(crate::repository_names::UNKNOWN_REPOSITORY), "{body}");
    assert!(
        !body.contains(crate::browse_pages::tests::STALE),
        "not found is an answer, no banner Retry could clear: {body}"
    );
}

/// [`fixture`] whose first `lorehub.list` page of names holds `OTHER` alone, with `REPO` past it.
pub(crate) async fn past_the_first_page_of_names() -> Fixture {
    let f = fixture().await;
    {
        let id: Vec<u8> = (0..16)
            .map(|i| u8::from_str_radix(&OTHER[i * 2..i * 2 + 2], 16).unwrap())
            .collect();
        let other = Repository {
            id: Bytes::from(id),
            name: "other".to_string(),
            ..Default::default()
        };
        f.lore.state.lock().unwrap().repositories.insert(0, other);
    }
    f.gateway.state.lock().unwrap().page = 1;
    f
}

#[tokio::test]
async fn a_merge_request_whose_target_branch_is_gone_is_unknown_and_the_page_is_whole() {
    let f = fixture().await;
    f.lore
        .state
        .lock()
        .unwrap()
        .branches
        .retain(|branch| branch.id != branch_id("main"));
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(merge_box(&body).contains("Mergeability unknown"), "{body}");
    assert!(
        !body.contains(crate::browse_pages::tests::STALE),
        "a gone branch is an answer, no banner Retry could clear: {body}"
    );
}

#[tokio::test]
async fn a_repository_name_that_cannot_be_read_is_unknown_never_the_id_and_the_page_is_partial() {
    let f = fixture().await;
    f.gateway.state.lock().unwrap().list_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(crate::repository_names::UNKNOWN_REPOSITORY), "{body}");
    assert!(
        body.contains(crate::browse_pages::tests::STALE),
        "an unread name is partial: {body}"
    );
}

#[tokio::test]
async fn revisions_that_cannot_be_read_mark_the_revisions_page_partial() {
    let f = fixture().await;
    f.chain(2, 5);
    f.source(5, Some(("main", 2)));
    f.lore.state.lock().unwrap().refuse_method = Some(("BranchRevisionList", Code::Unavailable));
    let (status, body) = f.revisions().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(crate::browse_pages::tests::STALE),
        "unread revisions are partial: {body}"
    );
}
