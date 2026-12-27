use axum::http::StatusCode;
use serde_json::json;
use tonic::Code;

use crate::fake_gateway::review::NOW;
use crate::fake_issuer::{HANDLE, USER_ID};
use crate::lore::history::DIFF_CAP;

use super::{
    ann, bob, branch_hex, change, conflict, escaped, fixture, linked_conflict, merge_box, BOB, BOB_HANDLE, MINE, REPO,
};

fn lock(path: &str, owner: (&str, &str)) -> serde_json::Value {
    json!({ "branch": MINE, "path": path, "owner_id": owner.0, "owner_handle": owner.1, "locked_at": NOW })
}

#[tokio::test]
async fn an_open_merge_request_with_a_whole_diff_and_no_conflicts_is_ready_with_the_merge_commands() {
    let f = fixture().await;
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    for text in [
        "Ready to merge",
        r#"No conflicts with <span class="ref">main</span>"#,
        "1 approval",
        "No changes requested",
        "No changed files locked by others",
        "Run with the Lore client",
        "<pre>lore branch switch -- main\nlore sync\nlore branch merge --message &quot;Merge feature&#x2f;mine: Mine open&quot; -- feature&#x2f;mine\nlore push</pre>",
    ] {
        assert!(shown.contains(text), "{text} missing: {shown}");
    }
    assert!(
        f.lore_calls().contains(&"RevisionDiff"),
        "the box reads the diff: {:?}",
        f.lore_calls()
    );
    let locks = f.lock_calls();
    assert_eq!(locks.len(), 1, "one lorehub.locks page: {locks:?}");
    assert_eq!(locks[0]["branch"], "feature/mine", "the locks of the source branch");
}

#[tokio::test]
async fn conflicts_are_listed_by_path_with_the_commands_that_bring_the_target_in() {
    let f = fixture().await;
    f.lore.state.lock().unwrap().diff = vec![
        change("Docs/readme.md"),
        conflict("Content/Maps/A.umap"),
        conflict("Source/<b>.cpp"),
        conflict("Content/Maps/A.umap"),
    ];
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        f.read_from_the_base(),
        "conflicts come with a base, so the source's side is read"
    );
    let shown = merge_box(&body);
    for text in [
        r#"Conflicts with <span class="ref">main</span>"#,
        "2 files have conflicts",
        "2 files changed on both sides. Bring",
        r#"<li><span class="mono">Content&#x2f;Maps&#x2f;A.umap</span></li><li><span class="mono">Source&#x2f;&lt;b&gt;.cpp</span></li></ul>"#,
        "<pre>lore branch switch -- feature&#x2f;mine\nlore branch merge -- main\n<span class=\"note\">resolve the conflicts</span>\nlore commit &quot;Merge main&quot;\nlore push</pre>",
    ] {
        assert!(shown.contains(text), "{text} missing: {shown}");
    }
    assert!(
        !shown.contains("Ready to merge") && !shown.contains("No conflicts"),
        "{shown}"
    );
    assert!(
        !body.contains(crate::browse_pages::tests::STALE),
        "a full read is not partial: {body}"
    );
}

#[tokio::test]
async fn a_cut_diff_is_unknown_never_clean() {
    let f = fixture().await;
    f.lore.state.lock().unwrap().diff = (0..=DIFF_CAP).map(|i| change(&format!("file{i}"))).collect();
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    assert!(shown.contains("Mergeability unknown"), "{shown}");
    assert!(
        shown.contains("Conflicts unknown: the comparison has more than 1,000 changes"),
        "{shown}"
    );
    assert!(
        !shown.contains("Ready to merge") && !shown.contains("No conflicts"),
        "a cut diff shown as clean: {shown}"
    );
}

#[tokio::test]
async fn a_failed_diff_is_unknown_and_the_page_still_renders() {
    let f = fixture().await;
    f.lore.state.lock().unwrap().refuse = Some(Code::Internal);
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    assert!(shown.contains("Mergeability unknown"), "{shown}");
    assert!(
        shown.contains("Conflicts unknown: the comparison could not be read right now"),
        "{shown}"
    );
    assert!(
        !shown.contains("Ready to merge") && !shown.contains("No conflicts"),
        "a failed diff shown as clean: {shown}"
    );
}

#[tokio::test]
async fn a_draft_shows_draft_and_no_merge_commands() {
    let f = fixture().await;
    f.set(&f.mine, "draft", json!(1));
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    assert!(shown.contains(r#"<div class="mbox-title">Draft</div>"#), "{shown}");
    assert!(shown.contains("No conflicts with"), "the checks still run: {shown}");
    assert!(
        !shown.contains("Run with the Lore client") && !shown.contains("Ready to merge"),
        "{shown}"
    );
}

#[tokio::test]
async fn a_merged_merge_request_names_its_merger_and_links_the_merged_revision_and_reads_nothing_more() {
    let f = fixture().await;
    f.set(&f.mine, "state", json!("merged"));
    f.set(&f.mine, "merged_at", json!(NOW));
    f.set(&f.mine, "merged_by_handle", json!(BOB_HANDLE));
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    let revision = escaped(&format!("/r/{REPO}/rev/{}", "a".repeat(64)));
    for text in [
        format!(r#"Merged by Bob#5678 in <a class="mono" href="{revision}">rev:aaaaaaa</a>"#),
        format!(r#"<a class="btn sm" href="{revision}">View merged revision</a>"#),
        r#"Merged into <span class="ref">main</span>"#.to_string(),
    ] {
        assert!(shown.contains(&text), "{text} missing: {shown}");
    }
    assert!(
        !shown.contains("Run with the Lore client") && !shown.contains("mbox-checks"),
        "{shown}"
    );
    let diffs = f
        .lore_calls()
        .into_iter()
        .filter(|method| *method == "RevisionDiff")
        .count();
    assert_eq!(
        diffs,
        2,
        "a merged request reads the merge base and the files diff of its counts, never the merge diff: {:?}",
        f.lore_calls()
    );
    assert!(
        f.lore.state.lock().unwrap().content_diff_requests.is_empty(),
        "no conflict kinds without the merge diff"
    );
    assert!(f.lock_calls().is_empty(), "a merged request reads no locks");
}

#[tokio::test]
async fn a_merged_merge_request_with_no_merger_names_no_one() {
    let f = fixture().await;
    f.set(&f.mine, "state", json!("merged"));
    f.set(&f.mine, "merged_at", json!(NOW));
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    assert!(
        shown.contains(r#"<div class="mbox-title">Merged in <a class="mono""#),
        "{shown}"
    );
    assert!(!shown.contains("Merged by"), "{shown}");
}

#[tokio::test]
async fn a_closed_merge_request_names_its_closer_and_offers_reopen_in_the_box() {
    let f = fixture().await;
    f.set(&f.theirs, "state", json!("closed"));
    f.set(&f.theirs, "closed_at", json!(NOW));
    f.set(&f.theirs, "closed_by_handle", json!(BOB_HANDLE));
    let (status, body) = f.page(&f.path(&f.theirs)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    assert!(shown.contains("Closed without merging"), "{shown}");
    assert!(shown.contains("Closed by Bob#5678 "), "{shown}");
    let action = format!(
        r#"<form class="mbox-foot" method="post" action="{}/reopen">"#,
        escaped(&f.path(&f.theirs))
    );
    assert!(shown.contains(&action), "Reopen in the box: {shown}");
    assert_eq!(body.matches("Reopen merge request").count(), 1, "one Reopen: {body}");
    assert!(!shown.contains("Run with the Lore client"), "{shown}");
    assert!(
        !shown.contains("still exists"),
        "a source branch not read is never said to exist: {shown}"
    );
    let diffs = f
        .lore_calls()
        .into_iter()
        .filter(|method| *method == "RevisionDiff")
        .count();
    assert_eq!(
        diffs,
        2,
        "a closed request reads the merge base and the files diff of its counts, never the merge diff: {:?}",
        f.lore_calls()
    );
    assert!(f.lock_calls().is_empty(), "a closed request reads no locks");
}

#[tokio::test]
async fn a_closed_merge_request_whose_source_branch_was_read_says_it_still_exists() {
    let f = fixture().await;
    f.set(&f.mine, "state", json!("closed"));
    f.set(&f.mine, "closed_at", json!(NOW));
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    assert!(
        shown.contains(r#"The source branch <span class="ref">feature&#x2f;mine</span> still exists."#),
        "{shown}"
    );
}

#[tokio::test]
async fn the_locks_other_users_hold_on_the_source_branch_are_listed_by_handle_then_the_viewers_own_split_in_the_check()
{
    let f = fixture().await;
    f.gateway.state.lock().unwrap().locks = vec![
        lock("Content/Mine.umap", ann()),
        lock("/Content/Theirs.umap", bob()),
        lock("Content/Elsewhere.umap", bob()),
    ];
    f.lore.state.lock().unwrap().diff = vec![change("Content/Mine.umap"), change("Content/Theirs.umap")];
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    for text in [
        "Files are locked by others",
        "Bob#5678 holds a lock on a changed file. Ask them to release it. This page cannot merge until then, and no override lifts a lock.",
        "1 changed file locked by others, 1 by you<",
        "Content&#x2f;Theirs.umap",
        "Bob#5678",
    ] {
        assert!(shown.contains(text), "{text} missing: {shown}");
    }
    assert!(
        !shown.contains("Others hold locks on"),
        "the unnamed detail is gone when a holder is named: {shown}"
    );
    let side = &body[body
        .find(r#"<div class="k">Locks in this merge request</div>"#)
        .unwrap_or_else(|| panic!("no locks sidebar: {body}"))..];
    let side = &side[..side.find(r#"<div class="side-sec"><div class="k">Details"#).unwrap()];
    assert!(
        side.contains(
            r#"<span class="grow mono small">&#x2f;Content&#x2f;Theirs.umap</span><span class="dim small">Bob#5678 · "#
        ),
        "{side}"
    );
    let you = r#"color: var(--accent)"><rect x="5" y="11" width="14" height="10" rx="2"></rect><path d="M8 11V7a4 4 0 0 1 8 0v4"></path></svg><span class="grow mono small">Content&#x2f;Mine.umap</span><span class="dim small">you</span>"#;
    assert!(
        side.contains(you),
        "the viewer's own lock on a changed file is a \"you\" row: {side}"
    );
    assert!(!side.contains("Elsewhere.umap"), "{side}");
    let in_box = &shown[..shown.find(r#"<div class="panel" style="align-self: start">"#).unwrap()];
    let list = &in_box[in_box
        .find(r#"<ul class="mbox-files">"#)
        .unwrap_or_else(|| panic!("no lock rows: {in_box}"))..];
    let (theirs, own) = (
        list.find("Theirs.umap").unwrap(),
        list.find("Mine.umap").unwrap_or_else(|| panic!("no own row: {list}")),
    );
    assert!(
        theirs < own,
        "the viewer's own lock is listed after the others': {list}"
    );
    assert!(
        !shown.contains("Elsewhere.umap"),
        "a lock on a path the merge does not change does not hold it: {shown}"
    );
    assert!(!body.contains(BOB), "a user id is never shown: {body}");
}

#[tokio::test]
async fn unavailable_locks_are_a_notice_in_the_box_and_the_page_still_renders() {
    let f = fixture().await;
    f.gateway.state.lock().unwrap().locks_status = Some((StatusCode::SERVICE_UNAVAILABLE, "no loreserver".to_string()));
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    assert!(
        shown.contains("The locks on the source branch could not be read right now."),
        "{shown}"
    );
    assert!(
        !shown.contains("locked by others"),
        "unread locks shown as none: {shown}"
    );
    assert!(
        shown.contains("No conflicts with"),
        "the rest of the box still shows: {shown}"
    );
}

#[tokio::test]
async fn with_the_diff_unread_every_lock_others_hold_on_the_branch_counts_and_the_box_says_so() {
    let f = fixture().await;
    f.gateway.state.lock().unwrap().locks = vec![
        lock("Content/Theirs.umap", bob()),
        lock("Content/Elsewhere.umap", bob()),
    ];
    f.set(&f.mine, "source_head", json!("not hex"));
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    for text in [
        "2 files locked by others on the branch; the changed files could not be read",
        "Theirs.umap",
        "Elsewhere.umap",
    ] {
        assert!(shown.contains(text), "{text} missing: {shown}");
    }
    assert!(
        !body.contains("Locks in this merge request"),
        "the whole branch's locks are not this merge request's: {body}"
    );
}

#[tokio::test]
async fn with_the_diff_unread_and_no_lock_others_hold_the_box_says_no_files_locked_by_others() {
    let f = fixture().await;
    f.set(&f.mine, "source_head", json!("not hex"));
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    assert!(shown.contains("No files locked by others<"), "{shown}");
    assert!(
        !shown.contains("No changed files locked by others"),
        "the whole branch is not the changed files: {shown}"
    );
    assert!(
        !body.contains("Locks in this merge request"),
        "no lock rows, no sidebar section: {body}"
    );
}

#[tokio::test]
async fn a_page_of_only_the_viewers_own_locks_with_more_behind_it_still_warns() {
    let f = fixture().await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.page = 2;
        state.locks = (0..3).map(|i| lock(&format!("Content/Mine{i}.umap"), ann())).collect();
    }
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    for text in [
        "Files are locked by others",
        r#"Others hold locks on <span class="ref">feature&#x2f;mine</span>. A merge is refused while one is on a file it changes."#,
        "0 changed files locked by others; the branch holds more than the 100 locks read",
    ] {
        assert!(shown.contains(text), "{text} missing: {shown}");
    }
    assert!(
        !shown.contains("Mine0.umap") && !shown.contains("Ready to merge"),
        "{shown}"
    );
}

#[tokio::test]
async fn a_conflict_hidden_in_linked_content_is_never_clean() {
    let f = fixture().await;
    f.lore.state.lock().unwrap().diff = vec![change("Docs/readme.md"), linked_conflict("Linked/Maps/B.umap")];
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    for text in [
        r#"Conflicts with <span class="ref">main</span>"#,
        "1 conflict in linked content",
    ] {
        assert!(shown.contains(text), "{text} missing: {shown}");
    }
    assert!(
        !shown.contains("No conflicts") && !shown.contains("Ready to merge"),
        "a hidden conflict shown as clean: {shown}"
    );
    assert!(
        !shown.contains("Linked&#x2f;Maps"),
        "linked content is never shown: {shown}"
    );
}

#[tokio::test]
async fn changes_requested_heads_the_box_with_no_merge_commands() {
    let f = fixture().await;
    let reviewer =
        json!({ "user_id": BOB, "handle": BOB_HANDLE, "state": "changes_requested", "current": true, "rounds": 1 });
    f.gateway
        .state
        .lock()
        .unwrap()
        .reviews
        .reviewers
        .insert(f.mine.clone(), vec![reviewer]);
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    for text in [
        r#"<div class="mbox-title">Changes requested</div>"#,
        "Bob#5678 requested changes.",
        r#"<div class="mbox-foot"><span class="dim small">Push a fix and ask Bob#5678 to review again.</span></div>"#,
    ] {
        assert!(shown.contains(text), "{text} missing: {shown}");
    }
    assert!(
        !shown.contains("Run with the Lore client") && !shown.contains("Ready to merge"),
        "{shown}"
    );
}

#[tokio::test]
async fn changes_requested_quotes_non_empty_verdict_comment_and_escapes_html() {
    let f = fixture().await;
    let reviewer = json!({
        "user_id": BOB,
        "handle": BOB_HANDLE,
        "state": "changes_requested",
        "current": true,
        "rounds": 1,
        "verdict_comment": "Alert state <script>x</script> never times out.",
    });
    f.gateway
        .state
        .lock()
        .unwrap()
        .reviews
        .reviewers
        .insert(f.mine.clone(), vec![reviewer]);
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    assert!(
        shown.contains(
            r#"<div class="mbox-detail">Bob#5678 requested changes: “Alert state &lt;script&gt;x&lt;&#x2f;script&gt; never times out.”</div>"#
        ),
        "{shown}"
    );
}

#[tokio::test]
async fn each_branch_follows_the_double_dash_and_one_named_like_a_merge_subcommand_prints_a_note() {
    let f = fixture().await;
    f.rename_source("Resolve");
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    let merge = "lore branch merge --message &quot;Merge Resolve: Mine open&quot; -- Resolve\n";
    assert!(shown.contains(merge), "{merge} missing: {shown}");

    f.rename_source("resolve");
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    let note = "A branch is named like a Lore client subcommand: write these commands by hand.";
    assert!(shown.contains(note), "{note} missing: {shown}");
    assert!(!shown.contains("lore branch"), "{shown}");
}

#[tokio::test]
async fn a_branch_name_no_shell_reads_safely_prints_a_note_in_place_of_the_commands() {
    for name in ["--dry-run", "a&calc", "a'b"] {
        let f = fixture().await;
        f.rename_source(name);
        let (status, body) = f.page(&f.path(&f.mine)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let shown = merge_box(&body);
        assert!(
            shown.contains(r#"<pre><span class="note">Quote the branch names for your shell.</span></pre>"#),
            "{name}: {shown}"
        );
        assert!(!shown.contains("lore branch"), "{name}: {shown}");
    }
}

#[tokio::test]
async fn the_head_the_merge_box_and_the_revisions_name_the_branches_read_by_id_never_the_id() {
    let f = fixture().await;
    let approval = json!({ "user_id": USER_ID, "handle": HANDLE, "state": "approved", "current": true, "rounds": 1 });
    f.gateway
        .state
        .lock()
        .unwrap()
        .reviews
        .reviewers
        .insert(f.theirs.clone(), vec![approval]);
    let ids = [branch_hex(MINE), branch_hex("main")];
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(&escaped(MINE)), "{body}");
    assert!(merge_box(&body).contains("lore branch switch -- main"), "{body}");
    assert!(ids.iter().all(|id| !body.contains(id.as_str())), "{body}");
    let (status, body) = f.revisions().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(&escaped(MINE)), "{body}");
    assert!(ids.iter().all(|id| !body.contains(id.as_str())), "{body}");

    let (status, body) = f.page(&f.path(&f.theirs)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("unknown branch") && !body.contains(&branch_hex("feature/theirs")),
        "{body}"
    );
    assert!(
        merge_box(&body).contains("The branches could not be read right now."),
        "{body}"
    );
}
