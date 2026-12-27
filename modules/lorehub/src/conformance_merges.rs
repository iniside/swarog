//! The probes of `lorehubapi::Merges`: each op runs on a `LorehubMerges` with nothing wired, so within
//! a field's cap it answers its `not_set_up` refusal and past it only the field's own check answers
//! `Invalid`.

use lorehubapi::{BuildMerge, BuildUpdate, Merges as _, PushMerge, PushUpdate};

use super::{hex, id, revision};
use crate::merges::LorehubMerges;

/// A repository token every op takes.
#[doc(hidden)]
pub const MAX_REPOSITORY_TOKEN_BYTES: usize = lorehubapi::MAX_REPOSITORY_TOKEN_BYTES;
/// The message of a merge revision.
#[doc(hidden)]
pub const MAX_MERGE_MESSAGE_BYTES: usize = lorehubapi::MAX_MERGE_MESSAGE_BYTES;

/// Whether `build_merge` refuses `field` at `len` bytes, every other one valid.
#[doc(hidden)]
pub fn conformance_build_merge_rejected(field: &str, len: usize) -> bool {
    let mut merge = BuildMerge {
        repository: id(),
        person: hex(1),
        token: hex(1),
        source_branch: id(),
        source_head: revision(),
        target_branch: id(),
        message: hex(1),
        squash: false,
    };
    *match field {
        "repository" => &mut merge.repository,
        "person" => &mut merge.person,
        "token" => &mut merge.token,
        "source_branch" => &mut merge.source_branch,
        "source_head" => &mut merge.source_head,
        "target_branch" => &mut merge.target_branch,
        "message" => &mut merge.message,
        other => panic!("BuildMerge has no field {other}"),
    } = hex(len);
    super::invalid(async { LorehubMerges::default().build_merge(merge).await })
}

/// Whether `push_merge` refuses `field` at `len` bytes, every other one valid.
#[doc(hidden)]
pub fn conformance_push_merge_rejected(field: &str, len: usize) -> bool {
    let mut push = PushMerge {
        repository: id(),
        person: hex(1),
        token: hex(1),
        source_branch: id(),
        target_branch: id(),
        revision: revision(),
        target_head: revision(),
        squash_of: Some(revision()),
        start_by: u64::MAX,
    };
    *match field {
        "repository" => &mut push.repository,
        "person" => &mut push.person,
        "token" => &mut push.token,
        "source_branch" => &mut push.source_branch,
        "target_branch" => &mut push.target_branch,
        "revision" => &mut push.revision,
        "target_head" => &mut push.target_head,
        "squash_of" => push.squash_of.get_or_insert_default(),
        other => panic!("PushMerge has no field {other}"),
    } = hex(len);
    super::invalid(async { LorehubMerges::default().push_merge(push).await })
}

/// Whether `build_update` refuses `field` at `len` bytes, every other one valid.
#[doc(hidden)]
pub fn conformance_build_update_rejected(field: &str, len: usize) -> bool {
    let mut update = BuildUpdate {
        repository: id(),
        person: hex(1),
        token: hex(1),
        branch: id(),
        head: revision(),
        from_branch: id(),
        message: hex(1),
    };
    *match field {
        "repository" => &mut update.repository,
        "person" => &mut update.person,
        "token" => &mut update.token,
        "branch" => &mut update.branch,
        "head" => &mut update.head,
        "from_branch" => &mut update.from_branch,
        "message" => &mut update.message,
        other => panic!("BuildUpdate has no field {other}"),
    } = hex(len);
    super::invalid(async { LorehubMerges::default().build_update(update).await })
}

/// Whether `push_update` refuses `field` at `len` bytes, every other one valid.
#[doc(hidden)]
pub fn conformance_push_update_rejected(field: &str, len: usize) -> bool {
    let mut push = PushUpdate {
        repository: id(),
        person: hex(1),
        token: hex(1),
        branch: id(),
        head: revision(),
        revision: revision(),
        start_by: u64::MAX,
    };
    *match field {
        "repository" => &mut push.repository,
        "person" => &mut push.person,
        "token" => &mut push.token,
        "branch" => &mut push.branch,
        "head" => &mut push.head,
        "revision" => &mut push.revision,
        other => panic!("PushUpdate has no field {other}"),
    } = hex(len);
    super::invalid(async { LorehubMerges::default().push_update(push).await })
}
