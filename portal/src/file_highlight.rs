//! The text file page's changed-line highlight: the lines the file's latest revision (the one the page's head names)
//! changed, from the file's content there, already read for the page, and at that revision's first parent
//! (`parent_self`), diffed by line with `similar`. No parent (a first revision), a parent read that fails, runs past
//! [`READS_BUDGET`], is binary or past the content cap, and a line diff past [`LINE_DIFF_TIME`] all mean no
//! highlight, never a wrong one; a read that fails or runs late (not one answering not found) marks the page partial.

use std::time::{Duration, Instant};

use lore_wire::lore::thin_client::v1::{Action, TreeNode};
use similar::{Algorithm, DiffTag, TextDiff};

use crate::browse_pages::{text, COUNT_BUDGET};
use crate::lore::browse::{BrowseError, Repo};
use crate::lore::content::Content;
use crate::lore::history::RevisionRef;
use crate::lore::Tree;
use crate::pages;
use crate::read_budget;

/// How long the three reads behind a highlight (the revision, its diff from its parent, the parent's content) may
/// take together.
const READS_BUDGET: Duration = COUNT_BUDGET;

/// How long the line diff may take: a diff stopped at its deadline is not minimal, so it marks lines that did not
/// change, and the page shows none instead.
const LINE_DIFF_TIME: Duration = Duration::from_millis(500);

/// Which lines of `text`, the content of `node` at `path` of `tree`, its latest revision changed, by line index;
/// None when the page shows no highlight.
pub(crate) async fn changed_lines(
    repo: &Repo<'_>,
    tree: &Tree,
    node: &TreeNode,
    path: &str,
    text: &str,
) -> Option<Vec<bool>> {
    let what = format!("the parent content of {path:?} for its highlight");
    let parent = read_budget::in_time(READS_BUDGET, &what, parent_text(repo, tree, node, path)).await??;
    let new = text.to_owned();
    // The line diff is CPU work bounded by LINE_DIFF_TIME: off the runtime's worker threads.
    let diffed = tokio::task::spawn_blocking(move || changed(&parent, &new, Instant::now() + LINE_DIFF_TIME));
    diffed.await.ok().flatten()
}

/// The text of `node` at the first parent of the revision that last changed it, read through that revision's diff
/// from its parent: the change at `path` names the parent's content, and a rename's old path with it.
async fn parent_text(repo: &Repo<'_>, tree: &Tree, node: &TreeNode, path: &str) -> Option<String> {
    let last = pages::revision_of(tree, node).filter(|revision| !revision.signature.is_empty())?;
    let to = last.signature.clone();
    let parent = match repo.revision(RevisionRef::Signature(to.clone())).await {
        Ok(revision) => revision.parent_self?.signature,
        Err(BrowseError::NotFound) => return None,
        Err(error) => {
            read_budget::failed(&format!("the revision that last changed {path:?}"), &error);
            return None;
        }
    };
    let diff = match repo
        .diff(RevisionRef::Signature(parent), RevisionRef::Signature(to))
        .await
    {
        Ok(diff) => diff,
        Err(BrowseError::NotFound) => return None,
        Err(error) => {
            read_budget::failed(&format!("the diff of the revision that last changed {path:?}"), &error);
            return None;
        }
    };
    let change = diff.changes.iter().find(|change| change.path == path)?;
    // The change must end at the content the page shows, and its other side must be this file before it: a copy's
    // is the file it was copied from.
    let shown = node.address.as_ref().map(|address| &address.hash);
    let kept = matches!(change.action(), Action::Keep | Action::Move);
    if !kept || change.content_to.as_ref().map(|address| &address.hash) != shown {
        return None;
    }
    match repo.content(change.content_from.clone()?).await {
        Ok(Content::Bytes(bytes)) => text(bytes).ok(),
        Ok(Content::TooLarge { .. } | Content::CannotPreview { .. }) | Err(BrowseError::NotFound) => None,
        Err(error) => {
            read_budget::failed(&format!("the parent content of {path:?}"), &error);
            None
        }
    }
}

/// Which lines of `new` (as `str::lines` splits it) the line diff from `old` inserts or replaces; None when the diff
/// ran to `deadline` or splits `new` into another number of lines than the page shows.
pub(crate) fn changed(old: &str, new: &str, deadline: Instant) -> Option<Vec<bool>> {
    let diff = TextDiff::configure()
        .algorithm(Algorithm::Myers)
        .deadline(deadline)
        .diff_lines(old, new);
    if Instant::now() >= deadline {
        return None;
    }
    let mut lines = vec![false; new.lines().count()];
    if diff.new_slices().len() != lines.len() {
        return None;
    }
    for op in diff.ops() {
        if matches!(op.tag(), DiffTag::Insert | DiffTag::Replace) {
            for line in op.new_range() {
                *lines.get_mut(line)? = true;
            }
        }
    }
    Some(lines)
}
