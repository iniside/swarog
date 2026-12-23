//! The merge box's pure parts: mergeability from a diff (I8), the paths a diff changes and which branch names its
//! commands print.

use std::collections::HashSet;

use lore_wire::lore::thin_client::v1::{DiffChange, DiffConflict};

use lore_wire::lore::model::v1::Branch;
use tonic::codegen::Bytes;

use super::{
    commands, locked_detail, merge_box, merge_message, shell_safe, Gate, Held, HeldRow, Mergeability, Reads, Unknown,
    MERGE_SUBCOMMANDS,
};
use crate::branch_names::{Ends, UNKNOWN_BRANCH};
use crate::gateway::review::{MergeRequest, Reviewer};
use crate::gateway::Lock;
use crate::lock_rows::changed;
use crate::lore::history::Diff;

fn conflict(path: &str) -> DiffConflict {
    let change = DiffChange {
        path: path.to_string(),
        ..Default::default()
    };
    DiffConflict {
        change_from: Some(change.clone()),
        change_to: Some(change),
    }
}

#[test]
fn a_whole_diff_without_conflicts_is_clean_and_a_cut_one_is_unknown() {
    assert_eq!(Mergeability::of(&Diff::default()), Mergeability::Clean);
    let cut = Diff {
        cut: true,
        ..Default::default()
    };
    assert_eq!(Mergeability::of(&cut), Mergeability::Unknown(Unknown::Cut));
}

#[test]
fn conflicts_are_kept_once_by_path_and_say_when_the_diff_was_cut() {
    let diff = Diff {
        conflicts: vec![conflict("a"), conflict("b"), conflict("a")],
        cut: true,
        ..Default::default()
    };
    let paths = vec!["a".to_string(), "b".to_string()];
    assert_eq!(
        Mergeability::of(&diff),
        Mergeability::Conflicts {
            paths,
            own: 2,
            linked: 0,
            cut: true
        }
    );
}

#[test]
fn a_conflict_naming_no_path_still_counts() {
    let pathless = DiffConflict {
        change_from: Some(DiffChange::default()),
        change_to: None,
    };
    let diff = Diff {
        conflicts: vec![DiffConflict::default(), pathless],
        ..Default::default()
    };
    assert_eq!(
        Mergeability::of(&diff),
        Mergeability::Conflicts {
            paths: Vec::new(),
            own: 2,
            linked: 0,
            cut: false
        }
    );
}

#[test]
fn a_conflict_hidden_in_linked_content_is_a_conflict_even_in_a_cut_diff() {
    let hidden = Diff {
        hidden_conflicts: 2,
        ..Default::default()
    };
    assert_eq!(
        Mergeability::of(&hidden),
        Mergeability::Conflicts {
            paths: Vec::new(),
            own: 0,
            linked: 2,
            cut: false
        }
    );
    let cut = Diff {
        hidden_conflicts: 1,
        cut: true,
        ..Default::default()
    };
    assert_eq!(
        Mergeability::of(&cut),
        Mergeability::Conflicts {
            paths: Vec::new(),
            own: 0,
            linked: 1,
            cut: true
        }
    );
}

#[test]
fn a_whole_diff_changes_its_changes_and_conflict_halves_and_a_cut_one_is_not_known() {
    let change = DiffChange {
        path: "/Docs/readme.md".to_string(),
        ..Default::default()
    };
    let diff = Diff {
        changes: vec![change],
        conflicts: vec![conflict("Maps/A.umap")],
        ..Default::default()
    };
    let mut paths: Vec<String> = changed(&diff).unwrap().into_iter().collect();
    paths.sort();
    assert_eq!(paths, ["Docs/readme.md", "Maps/A.umap"]);
    assert_eq!(changed(&Diff { cut: true, ..diff }), None);
}

#[test]
fn a_branch_name_is_safe_only_with_plain_characters_and_no_leading_dash() {
    for safe in ["feature/fog-2.1_x", "main", "Resolve", "a-b"] {
        assert!(shell_safe(safe), "{safe}");
    }
    for unsafe_ in [
        "",
        "a b",
        "a&calc",
        "a'b",
        "x;rm",
        "#x",
        "--dry-run",
        "-x",
        "a\"b",
        "%PATH%",
        "$x",
        "a`b",
        "fö",
    ] {
        assert!(!shell_safe(unsafe_), "{unsafe_}");
    }
}

#[test]
fn a_merge_subcommand_is_no_safe_branch_name_and_its_commands_are_a_note() {
    for word in MERGE_SUBCOMMANDS {
        assert!(!shell_safe(word), "{word}");
    }
    let lines = commands(&open(), &ends("feature", "resolve"), false);
    assert_eq!(lines.len(), 1);
    assert!(
        lines[0].note && lines[0].text.contains("subcommand"),
        "{}",
        lines[0].text
    );
}

fn lock(path: &str) -> Lock {
    Lock {
        repository: String::new(),
        repository_name: String::new(),
        branch: "main".to_string(),
        path: path.to_string(),
        stale: false,
        owner_id: "p2".to_string(),
        owner_handle: "bob".to_string(),
        locked_at: None,
    }
}

fn kept(locks: &[&str], changed: Option<&HashSet<String>>) -> Vec<String> {
    let held = Held {
        others: locks.iter().map(|path| lock(path)).collect(),
        mine: Vec::new(),
        more: false,
        whole_branch: false,
    };
    held.on(changed).others.into_iter().map(|lock| lock.path).collect()
}

#[test]
fn a_moved_file_changes_its_old_path_and_a_lock_there_is_kept() {
    let (path, path_from) = ("Maps/New.umap".to_string(), "/Maps/Old.umap".to_string());
    let moved = DiffChange {
        path,
        path_from,
        ..Default::default()
    };
    let diff = Diff {
        changes: vec![moved],
        ..Default::default()
    };
    assert_eq!(
        kept(&["/Maps/Old.umap", "Maps/Other.umap"], changed(&diff).as_ref()),
        ["/Maps/Old.umap"]
    );
}

#[test]
fn a_conflict_half_s_old_path_and_the_paths_no_entry_names_are_changed() {
    let mut moved = conflict("Maps/A.umap");
    moved.change_to.as_mut().unwrap().path_from = "Maps/Was.umap".to_string();
    let other_paths = vec!["/old/lib".to_string(), String::new(), "/".to_string()];
    let diff = Diff {
        conflicts: vec![moved],
        other_paths,
        ..Default::default()
    };
    let mut paths: Vec<String> = changed(&diff).unwrap().into_iter().collect();
    paths.sort();
    assert_eq!(paths, ["Maps/A.umap", "Maps/Was.umap", "old/lib"]);
}

#[test]
fn a_lock_under_a_changed_directory_or_mount_is_kept() {
    let changed = HashSet::from(["Maps".to_string()]);
    let locks = ["/Maps/A.umap", "Maps/Sub/B.umap", "MapsOld/C.umap", "Docs/readme.md"];
    assert_eq!(kept(&locks, Some(&changed)), ["/Maps/A.umap", "Maps/Sub/B.umap"]);
    assert_eq!(kept(&locks, None).len(), 4, "with no changed paths every lock is kept");
}

const SOURCE_ID: &str = "11111111111111111111111111111111";
const TARGET_ID: &str = "22222222222222222222222222222222";

/// Branches `source` and `target`, read by the ids of [`open`].
fn ends(source: &str, target: &str) -> Ends {
    let branch = |id: u8, name: &str| {
        Some(Branch {
            id: Bytes::from(vec![id; 16]),
            name: name.to_string(),
            ..Default::default()
        })
    };
    Ends {
        source: branch(0x11, source),
        target: branch(0x22, target),
    }
}

fn open() -> MergeRequest {
    let text = |s: &str| s.to_string();
    MergeRequest {
        id: text("mr1"),
        number: 1,
        repository: String::new(),
        source_branch: text(SOURCE_ID),
        target_branch: text(TARGET_ID),
        source_head: String::new(),
        base_head: String::new(),
        title: String::new(),
        description: String::new(),
        author_id: String::new(),
        author_handle: String::new(),
        state: text("open"),
        draft: false,
        labels: Vec::new(),
        created_at: String::new(),
        updated_at: String::new(),
        merged_at: String::new(),
        closed_by_handle: String::new(),
        closed_at: String::new(),
        merged_by_handle: String::new(),
        merge_revision: String::new(),
        comment_count: 0,
        source_deleted_at: String::new(),
        source_branch_name: String::new(),
    }
}

fn conflicts_text(own: usize, linked: usize, cut: bool) -> String {
    let paths = if own == 0 { Vec::new() } else { vec!["a".to_string()] };
    let mergeability = Mergeability::Conflicts {
        paths,
        own,
        linked,
        cut,
    };
    let reads = Reads {
        mergeability,
        kinds: Vec::new(),
        locks: None,
    };
    merge_box(
        &open(),
        &ends("feature", "main"),
        &[],
        &Gate::default(),
        "",
        Some(reads),
        "/r",
        |at| at.to_string(),
    )
    .mergeable
    .conflicts_text
}

#[test]
fn conflicts_only_in_linked_content_are_named_without_a_file_count() {
    assert_eq!(conflicts_text(0, 2, false), "2 conflicts in linked content");
    assert_eq!(conflicts_text(0, 1, true), "At least 1 conflict in linked content");
    assert_eq!(
        conflicts_text(1, 2, false),
        "1 file has conflicts, plus 2 in linked content"
    );
    assert_eq!(conflicts_text(3, 0, true), "At least 3 files have conflicts");
}

#[test]
fn the_box_names_the_branches_read_by_id_and_never_shows_an_id() {
    let reads = Reads {
        mergeability: Mergeability::Clean,
        kinds: Vec::new(),
        locks: None,
    };
    let shown = merge_box(
        &open(),
        &ends("feature/fog", "main"),
        &[],
        &Gate::default(),
        "",
        Some(reads),
        "/r",
        |at| at.to_string(),
    );
    assert_eq!((shown.source.as_str(), shown.target.as_str()), ("feature/fog", "main"));
    let lines: Vec<&str> = shown.commands.iter().map(|line| line.text.as_str()).collect();
    assert!(
        lines.contains(&"lore branch switch -- main") && lines.iter().any(|l| l.ends_with("-- feature/fog")),
        "{lines:?}"
    );
}

#[test]
fn a_branch_not_read_is_unknown_and_its_commands_are_a_note() {
    let unread = Ends {
        source: None,
        ..ends("feature", "main")
    };
    let reads = Reads {
        mergeability: Mergeability::Clean,
        kinds: Vec::new(),
        locks: None,
    };
    let shown = merge_box(&open(), &unread, &[], &Gate::default(), "", Some(reads), "/r", |at| {
        at.to_string()
    });
    assert_eq!((shown.source.as_str(), shown.target.as_str()), (UNKNOWN_BRANCH, "main"));
    assert_eq!(shown.commands.len(), 1);
    assert!(shown.commands[0].note, "{}", shown.commands[0].text);
    assert!(!shown.source.contains(SOURCE_ID) && !shown.commands[0].text.contains(SOURCE_ID));
}

#[test]
fn the_merge_message_names_the_branch_and_keeps_only_quote_safe_title_characters() {
    assert_eq!(
        merge_message("feature/mr-test", "Test merge request: DefaultEngine.ini"),
        "Merge feature/mr-test: Test merge request: DefaultEngine.ini"
    );
    assert_eq!(
        merge_message("fog", "Say \"hi\" $HOME `id` 100% & more!"),
        "Merge fog: Say hi HOME id 100 more"
    );
    assert_eq!(
        merge_message("fog", "Żółw (#12) + mgła"),
        "Merge fog: Żółw (#12) + mgła"
    );
    assert_eq!(merge_message("fog", "\"$`!\""), "Merge fog");
    let long = merge_message("fog", &"a".repeat(200));
    assert_eq!(long, format!("Merge fog: {}", "a".repeat(72)));
}

fn both_sides(own: usize, linked: usize, cut: bool) -> String {
    let paths = if own == 0 { Vec::new() } else { vec!["a".to_string()] };
    let reads = Reads {
        mergeability: Mergeability::Conflicts {
            paths,
            own,
            linked,
            cut,
        },
        kinds: Vec::new(),
        locks: None,
    };
    merge_box(
        &open(),
        &ends("feature", "main"),
        &[],
        &Gate::default(),
        "",
        Some(reads),
        "/r",
        |at| at.to_string(),
    )
    .mergeable
    .both_sides
}

#[test]
fn the_conflicts_detail_counts_the_files_changed_on_both_sides() {
    assert_eq!(both_sides(1, 0, false), "1 file changed on both sides.");
    assert_eq!(both_sides(3, 0, true), "At least 3 files changed on both sides.");
    assert_eq!(both_sides(0, 2, false), "Files changed on both sides.");
}

fn row(handle: &str) -> HeldRow {
    HeldRow {
        path: "Maps/A.umap".to_string(),
        handle: handle.to_string(),
        initials: String::new(),
        when: String::new(),
        stale: false,
    }
}

#[test]
fn the_locked_detail_names_each_holder_once_and_counts_the_locks() {
    let tail_one = "Ask them to release it. This page cannot merge until then, and no override lifts a lock.";
    let tail_many = "Ask them to release them. This page cannot merge until then, and no override lifts a lock.";
    assert_eq!(
        locked_detail(&[row("bob")], false),
        format!("bob holds a lock on a changed file. {tail_one}")
    );
    assert_eq!(
        locked_detail(&[row("bob"), row("bob")], false),
        format!("bob holds locks on 2 changed files. {tail_many}")
    );
    let three = [row("bob"), row("cy"), row("dee"), row("cy")];
    assert_eq!(
        locked_detail(&three, false),
        format!("bob, cy and dee hold locks on 4 changed files. {tail_many}")
    );
    assert_eq!(
        locked_detail(&[row("bob"), row("")], false),
        format!("bob and others hold locks on 2 changed files. {tail_many}")
    );
    assert_eq!(
        locked_detail(&[row("bob")], true),
        format!("bob holds locks on changed files. {tail_many}"),
        "more: no count"
    );
    assert_eq!(
        locked_detail(&[row(""), row("")], false),
        "",
        "no holder named, no detail"
    );
    assert_eq!(locked_detail(&[], true), "");
}

fn reviewer(handle: &str, state: &str) -> Reviewer {
    Reviewer {
        user_id: format!("id-{handle}"),
        handle: handle.to_string(),
        state: state.to_string(),
        reviewed_head: String::new(),
        reviewed_at: String::new(),
        rounds: 1,
        current: true,
        verdict_comment: String::new(),
        model: String::new(),
        agent_type: String::new(),
    }
}

#[test]
fn a_stale_approval_is_listed_apart_and_not_counted_as_current() {
    let mut old = reviewer("ann", "approved");
    old.current = false;
    let reviewers = [old, reviewer("bob", "approved")];
    let gate = Gate {
        allowed: false,
        blockers: vec!["Not approved at this revision.".to_string()],
        overridden: None,
        ..Gate::default()
    };
    let reads = Reads {
        mergeability: Mergeability::Clean,
        kinds: Vec::new(),
        locks: None,
    };
    let shown = merge_box(
        &open(),
        &ends("feature", "main"),
        &reviewers,
        &gate,
        "1 approval",
        Some(reads),
        "/r",
        |at| at.to_string(),
    );
    let json = serde_json::to_value(&shown).unwrap();
    assert_eq!(
        (json["approved"].clone(), json["stale"].clone()),
        (serde_json::json!(["bob"]), serde_json::json!(["ann"]))
    );
    assert_eq!(json["kind"], "blocked");
    assert_eq!(json["blockers"], serde_json::json!(["Not approved at this revision."]));
}

#[test]
fn a_change_request_of_an_older_revision_is_no_live_blocker() {
    let mut old = reviewer("cy", "changes_requested");
    old.current = false;
    let reviewers = [old, reviewer("bob", "approved")];
    let gate = Gate {
        allowed: true,
        blockers: Vec::new(),
        overridden: Some("urgent".to_string()),
        ..Gate::default()
    };
    let reads = Reads {
        mergeability: Mergeability::Clean,
        kinds: Vec::new(),
        locks: None,
    };
    let shown = merge_box(
        &open(),
        &ends("feature", "main"),
        &reviewers,
        &gate,
        "1 approval",
        Some(reads),
        "/r",
        |at| at.to_string(),
    );
    assert!(shown.changes.is_empty(), "{:?}", shown.changes);
    assert_eq!(
        shown.overridden,
        "merged despite changes requested by a reviewer: urgent"
    );
    let reads = Reads {
        mergeability: Mergeability::Clean,
        kinds: Vec::new(),
        locks: None,
    };
    let shown = merge_box(
        &open(),
        &ends("feature", "main"),
        &reviewers,
        &Gate::default(),
        "1 approval",
        Some(reads),
        "/r",
        |at| at.to_string(),
    );
    assert_eq!((shown.kind, shown.changes.len()), ("ready", 0));
}

#[test]
fn two_approvals_and_a_change_request_leave_the_approvals_check_unwarned() {
    let reviewers = [
        reviewer("ann", "approved"),
        reviewer("bob", "approved"),
        reviewer("cy", "changes_requested"),
    ];
    let gate = Gate {
        allowed: false,
        blockers: vec!["cy requested changes at the current head".to_string()],
        overridden: None,
        ..Gate::default()
    };
    let reads = Reads {
        mergeability: Mergeability::Clean,
        kinds: Vec::new(),
        locks: None,
    };
    let shown = merge_box(
        &open(),
        &ends("feature", "main"),
        &reviewers,
        &gate,
        "2 approvals",
        Some(reads),
        "/r",
        |at| at.to_string(),
    );
    assert_eq!(shown.kind, "changes");
    assert_eq!(
        (shown.approvals.class, shown.approvals.text.as_str()),
        ("ok", "2 approvals")
    );
}

#[test]
fn a_blocked_box_shows_no_merge_commands() {
    let reviewers = [reviewer("ann", "requested")];
    let gate = Gate {
        allowed: false,
        blockers: vec!["0 of 1 required approvals at the current head".to_string()],
        overridden: None,
        ..Gate::default()
    };
    let reads = Reads {
        mergeability: Mergeability::Clean,
        kinds: Vec::new(),
        locks: None,
    };
    let shown = merge_box(
        &open(),
        &ends("feature", "main"),
        &reviewers,
        &gate,
        "0 approvals",
        Some(reads),
        "/r",
        |at| at.to_string(),
    );
    assert_eq!((shown.kind, shown.approvals.class), ("blocked", "warn"));
    assert!(shown.commands.is_empty());
}

#[test]
fn an_active_override_is_named_with_who_requested_changes_and_why() {
    let reviewers = [reviewer("cy", "changes_requested")];
    let gate = Gate {
        allowed: true,
        blockers: Vec::new(),
        overridden: Some("urgent".to_string()),
        ..Gate::default()
    };
    let reads = Reads {
        mergeability: Mergeability::Clean,
        kinds: Vec::new(),
        locks: None,
    };
    let shown = merge_box(
        &open(),
        &ends("feature", "main"),
        &reviewers,
        &gate,
        "",
        Some(reads),
        "/r",
        |at| at.to_string(),
    );
    let json = serde_json::to_value(&shown).unwrap();
    assert_eq!(
        (json["kind"].clone(), json["overridden"].clone()),
        ("ready".into(), "merged despite changes requested by cy: urgent".into())
    );
}

#[test]
fn a_requested_reviewer_is_pending_and_one_without_a_handle_is_left_out() {
    let reviewers = [
        reviewer("ann", "requested"),
        reviewer("", "requested"),
        reviewer("bob", "approved"),
        reviewer("cy", "changes_requested"),
    ];
    let reads = Reads {
        mergeability: Mergeability::Clean,
        kinds: Vec::new(),
        locks: None,
    };
    let shown = merge_box(
        &open(),
        &ends("feature", "main"),
        &reviewers,
        &Gate::default(),
        "",
        Some(reads),
        "/r",
        |at| at.to_string(),
    );
    assert_eq!(shown.pending, ["ann"]);
    assert_eq!(
        (shown.approved.as_slice(), shown.changes.as_slice()),
        (&["bob".to_string()][..], &["cy".to_string()][..])
    );
    assert!(
        !shown.pending.iter().any(|h| h.starts_with("id-")),
        "names, never ids: {:?}",
        shown.pending
    );
}

fn mine(path: &str) -> Lock {
    Lock {
        owner_id: "p1".to_string(),
        owner_handle: "ann".to_string(),
        stale: true,
        ..lock(path)
    }
}

/// The box's locks check and its rows for `held`.
fn locks_shown(held: Held) -> (String, Vec<String>, Vec<(String, bool)>) {
    let reads = Reads {
        mergeability: Mergeability::Clean,
        kinds: Vec::new(),
        locks: Some(held),
    };
    let shown = merge_box(
        &open(),
        &ends("feature", "main"),
        &[],
        &Gate::default(),
        "",
        Some(reads),
        "/r",
        |at| at.to_string(),
    );
    let rows = |rows: &[HeldRow]| rows.iter().map(|row| (row.path.clone(), row.stale)).collect::<Vec<_>>();
    (
        shown.locks.map(|check| check.text).unwrap_or_default(),
        shown.held.iter().map(|row| row.path.clone()).collect(),
        rows(&shown.mine),
    )
}

#[test]
fn the_locks_check_splits_the_changed_files_locked_by_others_from_those_locked_by_you() {
    let held = Held {
        others: vec![lock("Maps/A.umap")],
        mine: vec![mine("Maps/B.umap")],
        more: false,
        whole_branch: false,
    };
    let (text, others, yours) = locks_shown(held);
    assert_eq!(text, "1 changed file locked by others, 1 by you");
    assert_eq!(others, ["Maps/A.umap"]);
    assert_eq!(
        yours,
        [("Maps/B.umap".to_string(), true)],
        "the viewer's own lock is a row of its own, its stale flag kept"
    );
    let only_yours = Held {
        others: Vec::new(),
        mine: vec![mine("Maps/B.umap"), mine("Maps/C.umap")],
        more: false,
        whole_branch: false,
    };
    assert_eq!(locks_shown(only_yours).0, "No changed files locked by others, 2 by you");
    let alone = Held {
        others: vec![lock("Maps/A.umap")],
        mine: Vec::new(),
        more: false,
        whole_branch: false,
    };
    assert_eq!(
        locks_shown(alone).0,
        "1 changed file locked by others",
        "no lock of yours, no split"
    );
}

#[test]
fn the_whole_branchs_locks_are_never_split_as_yours() {
    let held = Held {
        others: vec![lock("Maps/A.umap")],
        mine: vec![mine("Maps/B.umap")],
        more: false,
        whole_branch: true,
    };
    let (text, _, yours) = locks_shown(held);
    assert_eq!(
        text,
        "1 file locked by others on the branch; the changed files could not be read"
    );
    assert!(yours.is_empty(), "{yours:?}");
}

fn closed() -> MergeRequest {
    MergeRequest {
        state: "closed".to_string(),
        ..open()
    }
}

#[test]
fn a_closed_merge_request_says_its_source_branch_still_exists_only_when_it_was_read() {
    let shown = merge_box(
        &closed(),
        &ends("feature", "main"),
        &[],
        &Gate::default(),
        "",
        None,
        "/r",
        |at| at.to_string(),
    );
    assert!(shown.source_exists);
    let gone = Ends {
        source: None,
        ..ends("feature", "main")
    };
    assert!(
        !merge_box(&closed(), &gone, &[], &Gate::default(), "", None, "/r", |at| at
            .to_string())
        .source_exists
    );
}

#[test]
fn current_changes_requested_reviewers_carry_verdict_comments_and_stale_ones_do_not() {
    let mut with_comment = reviewer("jonas.l", "changes_requested");
    with_comment.verdict_comment = "  Alert state never times out.  ".to_string();
    let mut stale_comment = reviewer("old.rev", "changes_requested");
    stale_comment.current = false;
    stale_comment.verdict_comment = "Ignored old comment".to_string();
    let mut purged_with_comment = reviewer("", "changes_requested");
    purged_with_comment.verdict_comment = "Purged note".to_string();
    let reviewers = [with_comment, stale_comment, purged_with_comment];
    let reads = Reads {
        mergeability: Mergeability::Clean,
        kinds: Vec::new(),
        locks: None,
    };
    let shown = merge_box(
        &open(),
        &ends("feature", "main"),
        &reviewers,
        &Gate::default(),
        "",
        Some(reads),
        "/r",
        |at| at.to_string(),
    );
    let json = serde_json::to_value(&shown).unwrap();
    assert_eq!(json["kind"], "changes");
    assert_eq!(json["changes_quoted"], true);
    assert_eq!(
        json["change_requests"],
        serde_json::json!([
            { "handle": "jonas.l", "comment": "Alert state never times out." },
            { "handle": "A reviewer", "comment": "Purged note" },
        ])
    );

    let plain = reviewer("bob", "changes_requested");
    let reads = Reads {
        mergeability: Mergeability::Clean,
        kinds: Vec::new(),
        locks: None,
    };
    let shown = merge_box(
        &open(),
        &ends("feature", "main"),
        &[plain],
        &Gate::default(),
        "",
        Some(reads),
        "/r",
        |at| at.to_string(),
    );
    let json = serde_json::to_value(&shown).unwrap();
    assert_eq!(json["changes_quoted"], false);
    assert_eq!(
        json["change_requests"],
        serde_json::json!([{ "handle": "bob", "comment": "" }])
    );
}

#[test]
fn a_merged_box_prefers_merge_revision_over_source_head() {
    let mut mr = open();
    mr.state = "merged".to_string();
    mr.source_head = "a".repeat(64);
    mr.merge_revision = "b".repeat(64);
    let shown = merge_box(
        &mr,
        &ends("feature", "main"),
        &[],
        &Gate::default(),
        "",
        None,
        "/r",
        |at| at.to_string(),
    );
    assert_eq!(shown.revision_short, "bbbbbbb");
    assert_eq!(
        shown.revision.as_deref(),
        Some("/r/rev/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
    );
}
