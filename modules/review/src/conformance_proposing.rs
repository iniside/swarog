//! The probes of `propose_change`, run as [`crate::conformance`] says.

use reviewapi::{ChangeAction, ChangedFile, ProposedChange, User as _, LORE_ID_LEN, REVISION_LEN};

use crate::conformance::{invalid, outcome, user};

/// Whether a change whose `field` is `len` long (or has `len` files), every other field valid, is refused as Invalid.
#[doc(hidden)]
pub fn conformance_propose_change_rejected(field: &str, len: usize) -> bool {
    // The ids differ, since a new branch may not have the id of its parent or target.
    let text = |name: &str, letter: &str, valid: usize| letter.repeat(if name == field { len } else { valid });
    let file = ChangedFile {
        path: text("path", "p", 1),
        action: ChangeAction::Delete,
        content: None,
    };
    let change = ProposedChange {
        repository: text("repository", "a", LORE_ID_LEN),
        branch: text("branch", "b", LORE_ID_LEN),
        name: text("name", "n", 1),
        parent: text("parent", "c", LORE_ID_LEN),
        start: text("start", "e", REVISION_LEN),
        target_branch: text("target_branch", "d", LORE_ID_LEN),
        title: text("title", "t", 1),
        description: text("description", "t", 0),
        message: text("message", "m", 1),
        files: vec![file; if field == "files" { len } else { 1 }],
    };
    let token = text("token", "t", 1);
    outcome(
        |svc| async move { svc.propose_change(user(), change, token).await },
        invalid,
    )
}
