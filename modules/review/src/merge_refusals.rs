//! Why a merge did not happen, as it is stored with its attempt and shown.

use lorehubapi::{BuildRefusal, ClashKind, MergeLock, PushRefusal};
use reviewapi::{
    MergeRefusal, RefusedPath, MAX_ID_BYTES, MAX_REFUSED_PATHS, PATH_BINARY, PATH_CONFLICT, PATH_LINK, PATH_LOCKED,
    REFUSED_CONFLICTS, REFUSED_LOCKED, REFUSED_SOURCE_MOVED, REFUSED_TARGET_MOVED,
};

use crate::merge_attempts::{NOT_SENT, TARGET_GONE, TIMED_OUT};

/// Bytes kept of one path; a longer one is cut.
const MAX_PATH_BYTES: usize = 1024;

const NO_COMMON_HISTORY: &str = "no_common_history";
pub(crate) const BUSY: &str = "busy";
pub(crate) const TOO_SLOW: &str = "too_slow";
pub(crate) const TOO_LATE: &str = "too_late";
const NOT_THE_MERGE: &str = "not_the_merge";
pub(crate) const NOT_FOUND: &str = "not_found";
pub(crate) const TOKEN_REFUSED: &str = "token_refused";
pub(crate) const NOT_ALLOWED: &str = "not_allowed";
pub(crate) const NOT_SET_UP: &str = "not_set_up";
pub(crate) const UNREACHABLE: &str = "unreachable";

/// The files a refusal names, bounded in number and size, with their total.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Details {
    pub(crate) paths: Vec<InTheWay>,
    pub(crate) total: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct InTheWay {
    pub(crate) path: String,
    pub(crate) kind: &'static str,
    /// Who holds the lock, empty for another kind.
    pub(crate) owner_id: String,
    pub(crate) owner_handle: String,
}

fn stored_path(path: &str) -> String {
    let mut end = path.len().min(MAX_PATH_BYTES);
    while !path.is_char_boundary(end) {
        end -= 1;
    }
    path[..end].replace('\0', "")
}

/// The reason and the files of a build that made no merge. `None` for a source that is in the target already.
pub(crate) fn of_build(refusal: &BuildRefusal) -> Option<(&'static str, Details)> {
    let reason = match refusal {
        BuildRefusal::NothingToMerge => return None,
        BuildRefusal::Clashes { clashes, total } => {
            let paths = clashes.iter().take(MAX_REFUSED_PATHS).map(|clash| InTheWay {
                path: stored_path(&clash.path),
                kind: match clash.kind {
                    ClashKind::Conflict => PATH_CONFLICT,
                    ClashKind::Binary => PATH_BINARY,
                    ClashKind::Link => PATH_LINK,
                },
                ..InTheWay::default()
            });
            let details = Details {
                paths: paths.collect(),
                total: i64::try_from(*total).unwrap_or(i64::MAX),
            };
            return Some((REFUSED_CONFLICTS, details));
        }
        BuildRefusal::SourceMoved { .. } => REFUSED_SOURCE_MOVED,
        BuildRefusal::NoCommonHistory => NO_COMMON_HISTORY,
        BuildRefusal::Busy => BUSY,
        BuildRefusal::TooSlow => TOO_SLOW,
        BuildRefusal::NotFound => NOT_FOUND,
        BuildRefusal::TokenRefused => TOKEN_REFUSED,
        BuildRefusal::NotAllowed => NOT_ALLOWED,
        BuildRefusal::NotSetUp { .. } => NOT_SET_UP,
        BuildRefusal::Unreachable => UNREACHABLE,
    };
    Some((reason, Details::default()))
}

pub(crate) fn of_push(refusal: &PushRefusal) -> &'static str {
    match refusal {
        PushRefusal::TargetMoved => REFUSED_TARGET_MOVED,
        PushRefusal::Locked { .. } => REFUSED_LOCKED,
        PushRefusal::TooLate => TOO_LATE,
        PushRefusal::NotTheMerge => NOT_THE_MERGE,
        PushRefusal::NotFound => NOT_FOUND,
        PushRefusal::TokenRefused => TOKEN_REFUSED,
        PushRefusal::NotAllowed => NOT_ALLOWED,
        PushRefusal::NotSetUp { .. } => NOT_SET_UP,
        PushRefusal::Unreachable => UNREACHABLE,
    }
}

/// The locks in the way, their holders without a handle yet.
pub(crate) fn of_locks(locks: &[MergeLock], total: u64) -> Details {
    let paths = locks.iter().take(MAX_REFUSED_PATHS).map(|lock| InTheWay {
        path: stored_path(&lock.path),
        kind: PATH_LOCKED,
        owner_id: Some(&lock.owner_id)
            .filter(|id| id.len() <= MAX_ID_BYTES && !id.contains('\0'))
            .cloned()
            .unwrap_or_default(),
        owner_handle: String::new(),
    });
    Details {
        paths: paths.collect(),
        total: i64::try_from(total).unwrap_or(i64::MAX),
    }
}

/// What a person reads for `reason`.
fn text(reason: &str) -> &'static str {
    match reason {
        REFUSED_CONFLICTS => "both branches changed the same files; merge the target into the source branch in a working copy, resolve them and push",
        REFUSED_LOCKED => "somebody else holds a lock on files this merge changes; ask them to release it, then try again",
        REFUSED_TARGET_MOVED => "the target branch got a push meanwhile and nothing was merged; try again",
        REFUSED_SOURCE_MOVED => "the source branch got a push meanwhile; look at the new changes, then try again",
        TARGET_GONE => "the target branch was deleted and nothing was merged",
        TIMED_OUT => "the server did not take the merge in time and nothing was merged; try again",
        NO_COMMON_HISTORY => "no common revision of the two branches was found; try again, and merge in a working copy if it stays so",
        BUSY => "the server is building other merges; try again in a moment",
        TOO_SLOW | TOO_LATE => "preparing the merge took too long and nothing was merged; try again, and merge in a working copy if it stays so",
        NOT_FOUND => "the repository or one of the branches is not on the server; reload the page",
        TOKEN_REFUSED => "the server did not accept your sign-in for this repository; sign in again, then try again",
        NOT_ALLOWED => "you may not push to the target branch of this repository",
        NOT_SET_UP => "merging from the portal is not set up on this server; merge in a working copy",
        UNREACHABLE | NOT_SENT => "the server could not be reached and nothing was merged; try again",
        _ => "nothing was merged; try again, and merge in a working copy if it stays so",
    }
}

/// What a person reads for `reason` of an update, which brings the target's changes into the source branch.
fn update_text(reason: &str) -> &'static str {
    match reason {
        REFUSED_CONFLICTS => "both branches changed the same files; merge the target into the source branch in a working copy, resolve them and push",
        REFUSED_LOCKED => "somebody else holds a lock on files this update changes; ask them to release it, then try again",
        REFUSED_SOURCE_MOVED => "the source branch is at another revision than the one you saw; reload the page, then try again",
        NO_COMMON_HISTORY => "no common revision of the two branches was found; try again, and update in a working copy if it stays so",
        BUSY => "the server is building other merges; try again in a moment",
        TOO_SLOW | TOO_LATE => "preparing the update took too long and nothing was changed; try again, and update in a working copy if it stays so",
        NOT_FOUND => "the repository or one of the branches is not on the server; reload the page",
        TOKEN_REFUSED => "the server did not accept your sign-in for this repository; sign in again, then try again",
        NOT_ALLOWED => "you may not push to the source branch of this merge request",
        NOT_SET_UP => "updating from the portal is not set up on this server; update in a working copy",
        UNREACHABLE | NOT_SENT => "the server could not be reached and nothing was changed; try again",
        _ => "the branch was not updated; try again, and update in a working copy if it stays so",
    }
}

/// The refusal of an update. The branch that is pushed to is the merge request's source, whichever call found it moved.
pub(crate) fn of_update(reason: &str, details: &Details) -> MergeRefusal {
    let reason = if reason == REFUSED_TARGET_MOVED {
        REFUSED_SOURCE_MOVED
    } else {
        reason
    };
    MergeRefusal {
        text: update_text(reason).to_string(),
        ..view(reason, details, "", "", "")
    }
}

pub(crate) fn view(reason: &str, details: &Details, kind: &str, by_handle: &str, at: &str) -> MergeRefusal {
    MergeRefusal {
        reason: reason.to_string(),
        text: text(reason).to_string(),
        kind: kind.to_string(),
        paths: details
            .paths
            .iter()
            .map(|p| RefusedPath {
                path: p.path.clone(),
                kind: p.kind.to_string(),
                owner_handle: p.owner_handle.clone(),
            })
            .collect(),
        paths_total: details.total,
        by_handle: by_handle.to_string(),
        at: at.to_string(),
    }
}
