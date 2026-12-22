//! The merge of the user's repository list with the public one: one row per id, public rows marked, gaps filled.

use crate::lore::browse::merge;
use crate::lore::{ListedRepository, Listing, RepositoryId};

fn listed(n: u8, public: bool) -> ListedRepository {
    let id = RepositoryId([n; 16]);
    ListedRepository {
        id,
        name: format!("r{n}"),
        description: None,
        topics: Vec::new(),
        registered_at: None,
        default_branch: "main".into(),
        public,
        actions: Vec::new(),
        last_push_at: None,
        last_push_handle: None,
        locks: None,
        stars: 0,
        watchers: 0,
    }
}

#[test]
fn merge_keeps_one_row_per_id_and_marks_each_public_row() {
    let mut mine = Listing {
        entries: vec![listed(1, false), listed(2, false)],
        cut: false,
    };
    let public = Listing {
        entries: vec![listed(2, false), listed(3, false), listed(3, false)],
        cut: true,
    };
    merge(&mut mine, public);
    let rows: Vec<_> = mine.entries.iter().map(|r| (r.id.0[0], r.public)).collect();
    assert_eq!(rows, [(1, false), (2, true), (3, true)]);
    assert!(mine.cut);
}

#[test]
fn merge_fills_a_lore_list_rows_description_and_default_branch_from_the_public_row() {
    let bare = |n: u8| ListedRepository {
        description: None,
        topics: Vec::new(),
        registered_at: None,
        default_branch: String::new(),
        ..listed(n, false)
    };
    let mut mine = Listing {
        entries: vec![bare(1), bare(2)],
        cut: false,
    };
    let mut described = listed(2, false);
    described.description = Some("the shared game".into());
    merge(
        &mut mine,
        Listing {
            entries: vec![described],
            cut: false,
        },
    );
    assert_eq!(
        (mine.entries[0].default_branch.as_str(), mine.entries[0].public),
        ("", false)
    );
    let shared = &mine.entries[1];
    assert_eq!(
        (
            shared.description.as_deref().unwrap_or_default(),
            shared.default_branch.as_str(),
            shared.public
        ),
        ("the shared game", "main", true)
    );
}

#[test]
fn merge_fills_a_missing_last_push_and_lock_count_from_the_public_row() {
    let mut pushed = listed(1, false);
    pushed.last_push_at = Some("2026-12-01T00:00:00Z".into());
    pushed.last_push_handle = Some("Mine#0001".into());
    let mut mine = Listing {
        entries: vec![pushed, listed(2, false)],
        cut: false,
    };
    let mut public = listed(1, false);
    public.last_push_at = Some("2026-12-09T00:00:00Z".into());
    public.locks = Some(4);
    let mut other = listed(2, false);
    other.last_push_at = Some("2026-12-09T00:00:00Z".into());
    other.last_push_handle = Some("Other#0002".into());
    other.locks = Some(0);
    merge(
        &mut mine,
        Listing {
            entries: vec![public, other],
            cut: false,
        },
    );
    let kept = &mine.entries[0];
    assert_eq!(
        (
            kept.last_push_at.as_deref(),
            kept.last_push_handle.as_deref(),
            kept.locks
        ),
        (Some("2026-12-01T00:00:00Z"), Some("Mine#0001"), Some(4))
    );
    let filled = &mine.entries[1];
    assert_eq!(
        (
            filled.last_push_at.as_deref(),
            filled.last_push_handle.as_deref(),
            filled.locks
        ),
        (Some("2026-12-09T00:00:00Z"), Some("Other#0002"), Some(0))
    );
}
