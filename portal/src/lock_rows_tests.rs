//! The compare page's lock badge: who holds the locks on the changed files, how many, and past the page read.

use super::Held;
use crate::gateway::Lock;

fn lock(path: &str, handle: &str) -> Lock {
    Lock {
        repository: String::new(),
        repository_name: String::new(),
        branch: "feature".to_string(),
        path: path.to_string(),
        stale: false,
        owner_id: format!("id-{handle}"),
        owner_handle: handle.to_string(),
        locked_at: None,
    }
}

fn badge(others: Vec<Lock>, more: bool, whole_branch: bool) -> Option<String> {
    Held {
        others,
        mine: vec![lock("Mine.umap", "me")],
        more,
        whole_branch,
    }
    .badge()
}

#[test]
fn one_holder_is_named_and_several_or_an_unnamed_one_are_others() {
    assert_eq!(
        badge(vec![lock("A.umap", "diego.r")], false, false).as_deref(),
        Some("1 file locked by diego.r")
    );
    assert_eq!(
        badge(vec![lock("A.umap", "diego.r"), lock("B.umap", "diego.r")], false, false).as_deref(),
        Some("2 files locked by diego.r")
    );
    assert_eq!(
        badge(vec![lock("A.umap", "diego.r"), lock("B.umap", "priya.n")], false, false).as_deref(),
        Some("2 files locked by others")
    );
    assert_eq!(
        badge(vec![lock("A.umap", "")], false, false).as_deref(),
        Some("1 file locked by others"),
        "never an id"
    );
}

#[test]
fn no_lock_of_others_is_no_badge_and_the_viewers_own_never_count() {
    assert_eq!(badge(Vec::new(), false, false), None);
}

#[test]
fn a_branch_past_the_page_read_counts_with_a_plus_and_the_whole_branch_says_so() {
    assert_eq!(
        badge(vec![lock("A.umap", "diego.r")], true, false).as_deref(),
        Some("1+ files locked by diego.r")
    );
    assert_eq!(
        badge(Vec::new(), true, false).as_deref(),
        Some("Files past the first 100 locks may be locked by others")
    );
    assert_eq!(
        badge(vec![lock("A.umap", "diego.r")], false, true).as_deref(),
        Some("1 file locked by diego.r on the branch")
    );
}
