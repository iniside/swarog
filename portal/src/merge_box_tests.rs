//! The merge box's pure parts: mergeability from a diff (I8) and the shell words of its commands.

use lore_wire::lore::thin_client::v1::{DiffChange, DiffConflict};

use super::{shell_word, Mergeability, Unknown};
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
    assert_eq!(Mergeability::of(&diff), Mergeability::Conflicts { paths, cut: true });
}

#[test]
fn a_shell_word_is_quoted_unless_every_character_is_plain() {
    assert_eq!(shell_word("feature/fog-2.1_x"), "feature/fog-2.1_x");
    assert_eq!(shell_word("a b"), "'a b'");
    assert_eq!(shell_word("x;rm -rf ~"), "'x;rm -rf ~'");
    assert_eq!(shell_word("it's"), "'it'\\''s'");
    assert_eq!(shell_word("#x"), "'#x'");
    assert_eq!(shell_word(""), "''");
}
