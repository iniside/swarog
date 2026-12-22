//! The probes of the ops on source branches and the branch cleanup rule and the approvals per branch, run as [`crate::conformance`] says.

use reviewapi::{BranchApproval, User as _};

use crate::conformance::{hex, id, invalid, outcome, user};

/// One merge request id of `len` bytes that is not one of ours.
#[doc(hidden)]
pub fn conformance_delete_sources_id_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.delete_source_branches(user(), vec!["x".repeat(len)]).await },
        invalid,
    )
}

/// `count` distinct ids, none of them one of ours.
#[doc(hidden)]
pub fn conformance_delete_sources_count_rejected(count: usize) -> bool {
    let ids = (0..count).map(|i| format!("no-{i}")).collect();
    outcome(
        |svc| async move { svc.delete_source_branches(user(), ids).await },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_branch_cleanup_repository_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.set_branch_cleanup(user(), hex(len), true, 0).await },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_branch_approvals_repository_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.set_branch_approvals(user(), hex(len), Vec::new(), 0).await },
        invalid,
    )
}

/// One branch id of `len` hex digits.
#[doc(hidden)]
pub fn conformance_branch_approvals_branch_rejected(len: usize) -> bool {
    let branches = vec![BranchApproval {
        branch: hex(len),
        approvals: 1,
    }];
    outcome(
        |svc| async move { svc.set_branch_approvals(user(), id(), branches, 0).await },
        invalid,
    )
}

/// `count` distinct branch ids.
#[doc(hidden)]
pub fn conformance_branch_approvals_count_rejected(count: usize) -> bool {
    let branches = (0..count)
        .map(|i| BranchApproval {
            branch: format!("{i:0width$x}", width = reviewapi::LORE_ID_LEN),
            approvals: 1,
        })
        .collect();
    outcome(
        |svc| async move { svc.set_branch_approvals(user(), id(), branches, 0).await },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_merged_by_source_repository_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.merged_by_source(user(), hex(len), vec![id()]).await },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_merged_by_source_branch_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.merged_by_source(user(), id(), vec![hex(len)]).await },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_merged_by_source_count_rejected(count: usize) -> bool {
    outcome(
        |svc| async move { svc.merged_by_source(user(), id(), vec![id(); count]).await },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_public_merged_by_source_repository_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.public_merged_by_source(hex(len), vec![id()]).await },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_public_merged_by_source_branch_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.public_merged_by_source(id(), vec![hex(len)]).await },
        invalid,
    )
}
