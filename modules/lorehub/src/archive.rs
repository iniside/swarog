//! `Revisions::archive_branch`: read the branch, the default branch and the branch's locks from
//! loreserver, refuse on what they show, then `BranchDelete`.
//!
//! The locks are loreserver's, not `lorehub.locks`: that table is as old as the last reconcile, up
//! to a sweep period behind, and nothing in Lore looks at locks when it deletes a branch.

use lorehubapi::{ArchiveOutcome, ArchiveRefusal};
use opsapi::Error;
use tonic::Code;

use crate::ancestry::{Signature, NONE};
use crate::client::{Answered, LoreClient};
use crate::service::to_hex;
use crate::store::RepositoryId;

/// loreserver's words for the refusals lorehub names, exactly as v0.16.0 sends them. `BranchDelete`
/// answers every refusal of its own with one code, and a server hook may use these codes too; the
/// run against a real loreserver (`tests/live_lore.rs`) pins the words.
pub(crate) const PROTECTED: &str = "Branch is delete protected";
pub(crate) const DEFAULT_BRANCH: &str = "Branch is the default branch";
pub(crate) const NO_ACCESS: &str = "Unauthorized";

pub(crate) async fn archive(
    lore: &LoreClient,
    repository: &RepositoryId,
    branch: &RepositoryId,
    expected: Signature,
) -> Result<ArchiveOutcome, Error> {
    let read = tokio::try_join!(
        lore.branch_record(repository, branch),
        lore.default_branch(repository),
        lore.branch_locked(repository, branch),
    );
    let (found, default_branch, locked) = match read {
        Ok(read) => read,
        Err(e) => return refused_or_unavailable(&e).map(ArchiveOutcome::Refused),
    };
    let Some((found, archived)) = found else {
        return Ok(ArchiveOutcome::Refused(ArchiveRefusal::UnknownBranch));
    };
    if archived {
        return Ok(ArchiveOutcome::AlreadyArchived {
            name: found.name,
            head: named(&found.head),
        });
    }
    let head = Signature::try_from(found.head.as_slice()).map_err(|_| {
        Error::internal(format!(
            "lorehub: loreserver answered a {}-byte head for branch {}",
            found.head.len(),
            to_hex(branch)
        ))
    })?;
    // An archive needs a known default branch: loreserver's own guard skips a repository record it
    // cannot read.
    let Some((default_branch, _)) = default_branch else {
        return Ok(ArchiveOutcome::Refused(ArchiveRefusal::UnknownBranch));
    };
    let default_branch = RepositoryId::try_from(default_branch.as_slice())
        .ok()
        .filter(|id| *id != [0; 16])
        .ok_or_else(|| {
            Error::internal(format!(
                "lorehub: loreserver answered the default branch id {default_branch:02x?} for repository {}",
                to_hex(repository)
            ))
        })?;
    let refusal = if default_branch == *branch {
        Some(ArchiveRefusal::DefaultBranch)
    } else if head == NONE {
        Some(ArchiveRefusal::NoHead)
    } else if head != expected {
        Some(ArchiveRefusal::HeadMoved { head: to_hex(&head) })
    } else {
        locked.then_some(ArchiveRefusal::Locked)
    };
    if let Some(refusal) = refusal {
        return Ok(ArchiveOutcome::Refused(refusal));
    }
    match lore.delete_branch(repository, branch).await {
        Ok(head) => {
            let head = named(&head);
            tracing::info!(
                repository = %to_hex(repository),
                branch = %to_hex(branch),
                expected = %to_hex(&expected),
                head = head.as_deref().unwrap_or("unknown"),
                "lorehub: branch archived"
            );
            Ok(ArchiveOutcome::Archived { name: found.name, head })
        }
        Err(e) => refused_or_unavailable(&e).map(ArchiveOutcome::Refused),
    }
}

/// The signature loreserver named, `None` for its all-zero or unset one.
fn named(head: &[u8]) -> Option<String> {
    Signature::try_from(head)
        .ok()
        .filter(|head| *head != NONE)
        .map(|head| to_hex(&head))
}

/// A failed call's refusal, or Unavailable for an error that does not say loreserver declined:
/// after a `BranchDelete` that one may hide a deletion.
fn refused_or_unavailable(e: &anyhow::Error) -> Result<ArchiveRefusal, Error> {
    let answer = e.downcast_ref::<Answered>();
    match answer.map(|answer| (answer.code, answer.message.as_str())) {
        Some((Code::FailedPrecondition, PROTECTED)) => Ok(ArchiveRefusal::Protected),
        Some((Code::FailedPrecondition, DEFAULT_BRANCH)) => Ok(ArchiveRefusal::DefaultBranch),
        Some((Code::PermissionDenied, NO_ACCESS)) => {
            tracing::warn!("lorehub: the service client may not archive a branch, it needs write: {e:#}");
            Ok(ArchiveRefusal::NotSetUp)
        }
        Some((Code::NotFound, _)) => Ok(ArchiveRefusal::UnknownBranch),
        Some((Code::FailedPrecondition | Code::PermissionDenied | Code::InvalidArgument, _)) => {
            tracing::warn!("lorehub: loreserver refused to archive a branch: {e:#}");
            Ok(ArchiveRefusal::ByServer)
        }
        _ => Err(Error::unavailable(format!("{e:#}"))),
    }
}
