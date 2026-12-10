//! The merge box's pure parts: mergeability from a diff (I8), the paths a diff changes and which branch names its
//! commands print.

use lore_wire::lore::thin_client::v1::{DiffChange, DiffConflict};

use super::{changed, shell_safe, Mergeability, Unknown};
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
    for safe in ["feature/fog-2.1_x", "main", "resolve", "a-b"] {
        assert!(shell_safe(safe), "{safe}");
    }
    for unsafe_ in ["", "a b", "a&calc", "a'b", "x;rm", "#x", "--dry-run", "-x", "a\"b", "%PATH%", "$x", "a`b", "fö"] {
        assert!(!shell_safe(unsafe_), "{unsafe_}");
    }
}
