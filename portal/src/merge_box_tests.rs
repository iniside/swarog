//! The merge box's pure parts: mergeability from a diff (I8), the paths a diff changes and which branch names its
//! commands print.

use std::collections::HashSet;

use lore_wire::lore::thin_client::v1::{DiffChange, DiffConflict};

use super::{changed, commands, merge_box, shell_safe, Held, Mergeability, Reads, Unknown, MERGE_SUBCOMMANDS};
use crate::gateway::review::MergeRequest;
use crate::gateway::Lock;
use crate::lore::history::Diff;

fn conflict(path: &str) -> DiffConflict {
    let change = DiffChange { path: path.to_string(), ..Default::default() };
    DiffConflict { change_from: Some(change.clone()), change_to: Some(change) }
}

#[test]
fn a_whole_diff_without_conflicts_is_clean_and_a_cut_one_is_unknown() {
    assert_eq!(Mergeability::of(&Diff::default()), Mergeability::Clean);
    let cut = Diff { cut: true, ..Default::default() };
    assert_eq!(Mergeability::of(&cut), Mergeability::Unknown(Unknown::Cut));
}

#[test]
fn conflicts_are_kept_once_by_path_and_say_when_the_diff_was_cut() {
    let diff = Diff { conflicts: vec![conflict("a"), conflict("b"), conflict("a")], cut: true, ..Default::default() };
    let paths = vec!["a".to_string(), "b".to_string()];
    assert_eq!(Mergeability::of(&diff), Mergeability::Conflicts { paths, own: 2, linked: 0, cut: true });
}

#[test]
fn a_conflict_naming_no_path_still_counts() {
    let pathless = DiffConflict { change_from: Some(DiffChange::default()), change_to: None };
    let diff = Diff { conflicts: vec![DiffConflict::default(), pathless], ..Default::default() };
    assert_eq!(Mergeability::of(&diff), Mergeability::Conflicts { paths: Vec::new(), own: 2, linked: 0, cut: false });
}

#[test]
fn a_conflict_hidden_in_linked_content_is_a_conflict_even_in_a_cut_diff() {
    let hidden = Diff { hidden_conflicts: 2, ..Default::default() };
    assert_eq!(Mergeability::of(&hidden), Mergeability::Conflicts { paths: Vec::new(), own: 0, linked: 2, cut: false });
    let cut = Diff { hidden_conflicts: 1, cut: true, ..Default::default() };
    assert_eq!(Mergeability::of(&cut), Mergeability::Conflicts { paths: Vec::new(), own: 0, linked: 1, cut: true });
}

#[test]
fn a_whole_diff_changes_its_changes_and_conflict_halves_and_a_cut_one_is_not_known() {
    let change = DiffChange { path: "/Docs/readme.md".to_string(), ..Default::default() };
    let diff = Diff { changes: vec![change], conflicts: vec![conflict("Maps/A.umap")], ..Default::default() };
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
    for unsafe_ in ["", "a b", "a&calc", "a'b", "x;rm", "#x", "--dry-run", "-x", "a\"b", "%PATH%", "$x", "a`b", "fö"] {
        assert!(!shell_safe(unsafe_), "{unsafe_}");
    }
}

#[test]
fn a_merge_subcommand_is_no_safe_branch_name_and_its_commands_are_a_note() {
    for word in MERGE_SUBCOMMANDS {
        assert!(!shell_safe(word), "{word}");
    }
    let lines = commands(&open("feature", "resolve"), false);
    assert_eq!(lines.len(), 1);
    assert!(lines[0].note && lines[0].text.contains("subcommand"), "{}", lines[0].text);
}

fn lock(path: &str) -> Lock {
    Lock { path: path.to_string(), owner_id: "p2".to_string(), owner_handle: "bob".to_string(), locked_at: None }
}

fn kept(locks: &[&str], changed: Option<&HashSet<String>>) -> Vec<String> {
    let held = Held { others: locks.iter().map(|path| lock(path)).collect(), more: false, whole_branch: false };
    held.on(changed).others.into_iter().map(|lock| lock.path).collect()
}

#[test]
fn a_moved_file_changes_its_old_path_and_a_lock_there_is_kept() {
    let (path, path_from) = ("Maps/New.umap".to_string(), "/Maps/Old.umap".to_string());
    let moved = DiffChange { path, path_from, ..Default::default() };
    let diff = Diff { changes: vec![moved], ..Default::default() };
    assert_eq!(kept(&["/Maps/Old.umap", "Maps/Other.umap"], changed(&diff).as_ref()), ["/Maps/Old.umap"]);
}

#[test]
fn a_conflict_half_s_old_path_and_the_paths_no_entry_names_are_changed() {
    let mut moved = conflict("Maps/A.umap");
    moved.change_to.as_mut().unwrap().path_from = "Maps/Was.umap".to_string();
    let other_paths = vec!["/old/lib".to_string(), String::new(), "/".to_string()];
    let diff = Diff { conflicts: vec![moved], other_paths, ..Default::default() };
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

fn open(source: &str, target: &str) -> MergeRequest {
    let text = |s: &str| s.to_string();
    MergeRequest {
        id: text("mr1"),
        repository: String::new(),
        source_branch: text(source),
        target_branch: text(target),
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
        comment_count: 0,
    }
}

fn conflicts_text(own: usize, linked: usize, cut: bool) -> String {
    let paths = if own == 0 { Vec::new() } else { vec!["a".to_string()] };
    let mergeability = Mergeability::Conflicts { paths, own, linked, cut };
    let reads = Reads { mergeability, locks: None };
    merge_box(&open("feature", "main"), &[], "", Some(reads), "/r", |at| at.to_string()).mergeable.conflicts_text
}

#[test]
fn conflicts_only_in_linked_content_are_named_without_a_file_count() {
    assert_eq!(conflicts_text(0, 2, false), "2 conflicts in linked content");
    assert_eq!(conflicts_text(0, 1, true), "At least 1 conflict in linked content");
    assert_eq!(conflicts_text(1, 2, false), "1 file has conflicts, plus 2 in linked content");
    assert_eq!(conflicts_text(3, 0, true), "At least 3 files have conflicts");
}
