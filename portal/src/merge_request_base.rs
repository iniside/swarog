//! The two revisions a merge request's changed files are compared between: the merge base of the target and the source,
//! and the source head. The Files changed page, its tab's count and the Conversation page's counts use this one pair.

use tonic::codegen::Bytes;

use crate::branch_names::Ends;
use crate::gateway::review::MergeRequest;
use crate::lore::browse::{not_found, BrowseError, Repo};
use crate::lore::history::RevisionRef;
use crate::pages_history;

/// The revisions a merge request's files are diffed between.
pub(crate) struct Pair {
    pub(crate) base: Bytes,
    pub(crate) source: Bytes,
    /// The target branch was not read: `base` is the merge base with the revision the merge request was opened on.
    pub(crate) target_unread: bool,
}

/// The [`Pair`] of `mr` with its branches `ends`; none when the target and the source have no common history.
pub(crate) async fn diff_pair(repo: &Repo<'_>, mr: &MergeRequest, ends: &Ends) -> Result<Option<Pair>, BrowseError> {
    let source = source_head(mr)?;
    let opened_on = unhex(&mr.base_head, "base head")?;
    let target = target_head(repo, mr, ends, (&source, &opened_on)).await?;
    let target_unread = target.is_none();
    let target = target.unwrap_or_else(|| opened_on.clone());
    let mut base = repo.merge_base(target.clone(), source.clone()).await?;
    // A target that already holds the source no longer tells where the source's changes began.
    if base.as_ref() == Some(&source) && target != opened_on {
        base = repo.merge_base(opened_on, source.clone()).await?;
    }
    Ok(base.map(|base| Pair {
        base,
        source,
        target_unread,
    }))
}

/// The target head `mr`, of the head `source`, is compared with: the target's latest revision, or for a merged request
/// the one its merge was made on; none when neither is known.
async fn target_head(
    repo: &Repo<'_>,
    mr: &MergeRequest,
    ends: &Ends,
    (source, opened_on): (&Bytes, &Bytes),
) -> Result<Option<Bytes>, BrowseError> {
    if mr.state == "merged" && !mr.merge_revision.is_empty() {
        let landed = unhex(&mr.merge_revision, "merge revision")?;
        // A fast forward is recorded as the source head itself, whose first parent is the source's own revision.
        if landed == *source {
            return Ok(Some(opened_on.clone()));
        }
        match repo.revision(RevisionRef::Signature(landed)).await {
            Ok(revision) => {
                if let Some(parent) = revision.parent_self {
                    return Ok(Some(parent.signature));
                }
            }
            Err(BrowseError::NotFound) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(ends.target.as_ref().map(|target| target.latest.clone()))
}

/// The source head review keeps for `mr`.
pub(crate) fn source_head(mr: &MergeRequest) -> Result<Bytes, BrowseError> {
    unhex(&mr.source_head, "source head")
}

fn unhex(text: &str, what: &str) -> Result<Bytes, BrowseError> {
    pages_history::unhex(text)
        .map(Bytes::from)
        .ok_or_else(|| not_found(format_args!("the {what} {text:?} is not hex")))
}

#[cfg(test)]
#[path = "merge_request_base_tests.rs"]
mod tests;
