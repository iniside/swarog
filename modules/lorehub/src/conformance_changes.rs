//! The probes of `lorehubapi::Changes`, on a `LorehubMerges` with nothing wired as `conformance_merges.rs`, and of
//! `lorehub.commitChange`, which reads the unreachable database once every field passed.

use lorehubapi::{
    BuildChange, Changes as _, CreateBranch, FileAction, FileChange, PushChange, StoredContent, User as _,
};

use super::{as_user, hex, id, revision, user_rejected};
use crate::merges::LorehubMerges;

/// The files of one change.
#[doc(hidden)]
pub const MAX_CHANGE_FILES: usize = lorehubapi::MAX_CHANGE_FILES;
#[doc(hidden)]
pub const MAX_CHANGE_PATH_BYTES: usize = lorehubapi::MAX_CHANGE_PATH_BYTES;
/// The message a person gives a change.
#[doc(hidden)]
pub const MAX_COMMIT_MESSAGE_BYTES: usize = lorehubapi::MAX_COMMIT_MESSAGE_BYTES;

fn replaced(path: String) -> FileChange {
    FileChange {
        path,
        action: FileAction::Replace,
        content: Some("Yg==".into()),
        stored: None,
    }
}

fn stored(hash: String, file: String) -> FileChange {
    FileChange {
        content: None,
        stored: Some(StoredContent { hash, file, size: 1 }),
        ..replaced(hex(1))
    }
}

/// Whether `create_branch` refuses `field` at `len` bytes, every other one valid.
#[doc(hidden)]
pub fn conformance_create_branch_rejected(field: &str, len: usize) -> bool {
    let mut branch = CreateBranch {
        repository: id(),
        person: hex(1),
        token: hex(1),
        branch: id(),
        name: hex(1),
        parent: id(),
        start: revision(),
    };
    *match field {
        "repository" => &mut branch.repository,
        "person" => &mut branch.person,
        "token" => &mut branch.token,
        "branch" => &mut branch.branch,
        "name" => &mut branch.name,
        "parent" => &mut branch.parent,
        "start" => &mut branch.start,
        other => panic!("CreateBranch has no field {other}"),
    } = hex(len);
    super::invalid(async { LorehubMerges::default().create_branch(branch).await })
}

/// Whether `build_change` refuses `field` at `len` bytes, every other one valid; `files` counts files.
#[doc(hidden)]
pub fn conformance_build_change_rejected(field: &str, len: usize) -> bool {
    let mut change = BuildChange {
        repository: id(),
        person: hex(1),
        token: hex(1),
        branch: id(),
        head: revision(),
        parent: Some(id()),
        message: hex(1),
        files: vec![replaced(hex(1))],
    };
    match field {
        "repository" => change.repository = hex(len),
        "person" => change.person = hex(len),
        "token" => change.token = hex(len),
        "branch" => change.branch = hex(len),
        "head" => change.head = hex(len),
        "parent" => change.parent = Some(hex(len)),
        "message" => change.message = hex(len),
        "files" => change.files = vec![replaced(hex(1)); len],
        "path" => change.files = vec![replaced(hex(len))],
        "hash" => change.files = vec![stored(hex(len), id())],
        "file" => change.files = vec![stored(revision(), hex(len))],
        other => panic!("BuildChange has no field {other}"),
    }
    super::invalid(async { LorehubMerges::default().build_change(change).await })
}

/// Whether `push_change` refuses `field` at `len` bytes, every other one valid.
#[doc(hidden)]
pub fn conformance_push_change_rejected(field: &str, len: usize) -> bool {
    let mut push = PushChange {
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
        other => panic!("PushChange has no field {other}"),
    } = hex(len);
    super::invalid(async { LorehubMerges::default().push_change(push).await })
}

/// Whether `lorehub.commitChange` refuses `field` at `len` bytes, every other one valid; `files` counts files.
#[doc(hidden)]
pub fn conformance_commit_change_rejected(field: &str, len: usize) -> bool {
    let of = |name: &str, valid: String| if name == field { hex(len) } else { valid };
    let files = match field {
        "files" => vec![replaced(hex(1)); len],
        "hash" | "file" => vec![stored(of("hash", revision()), of("file", id()))],
        _ => vec![replaced(of("path", hex(1)))],
    };
    let (repository, branch, head) = (of("repository", id()), of("branch", id()), of("head", revision()));
    let (message, token) = (of("message", hex(1)), of("token", hex(1)));
    user_rejected(|p| async move {
        p.commit_change(as_user(), repository, branch, head, message, files, token)
            .await
    })
}
