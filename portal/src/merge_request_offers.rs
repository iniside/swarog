//! What a merge request's page offers beside its forms: whether the signed-in user may merge it with the button, and
//! the source branch once it is merged or gone.

use std::time::Duration;

use serde::Serialize;

use crate::branch_names::Ends;
use crate::browse_pages::{open, COUNT_BUDGET};
use crate::gateway::review::{MergeRequest, MergeRequestView};
use crate::gateway::OpError;
use crate::lore::browse::{self, BrowseError};
use crate::lore::RepositoryId;
use crate::merge_request_pages::token;
use crate::merge_request_timeline::Source;
use crate::pages_history::hex;
use crate::session::Session;
use crate::source_branch::{self, Notice, Segment};
use crate::{read_budget, Portal};

/// The dialog that confirms the delete of the source branch, and `?confirm=` naming it.
pub(crate) const DELETE_DIALOG: &str = "delete-source";

/// How long the page waits for what the Merge button needs.
const BUTTON_BUDGET: Duration = Duration::from_secs(3);

/// What the Merge button needs of the signed-in user and the repository, none where not read.
#[derive(Clone, Copy, Default)]
pub(crate) struct Merger {
    pub(crate) writes: bool,
    pub(crate) cleanup: Option<bool>,
}

/// Reads [`Merger`] for `view`; nothing for a merge request no button could change. Whether the user may write is
/// read for a blocked merge too, since Update branch is offered then.
pub(crate) async fn merger(
    portal: &Portal,
    session: Option<&Session>,
    repository: RepositoryId,
    view: &MergeRequestView,
) -> Merger {
    let Some(session) = session else {
        return Merger::default();
    };
    if view.merge_request.state != "open" || view.running_merge.is_some() {
        return Merger::default();
    }
    let what = format!("who may merge merge request {}", view.merge_request.id);
    let writes = read_budget::within(BUTTON_BUDGET, &what, async {
        let listed = browse::repositories(portal, Some(session)).await?.listing.entries;
        Ok::<_, BrowseError>(listed.iter().any(|r| r.id == repository && r.writes()))
    })
    .await;
    let writes = writes == Some(true);
    if !writes || !view.merge_allowed {
        return Merger { writes, cleanup: None };
    }
    let token = token(session).await;
    let what = format!("the branch cleanup rule for merge request {}", view.merge_request.id);
    let cleanup = read_budget::within(BUTTON_BUDGET, &what, async {
        let rules = portal.gateway.review(&token).rules(&repository.hex()).await?;
        Ok::<_, OpError>(rules.branch_cleanup.map(|cleanup| cleanup.enabled))
    })
    .await;
    Merger {
        writes,
        cleanup: cleanup.flatten(),
    }
}

/// The source branch of a merged merge request as the foot of its merge box says it.
#[derive(Serialize)]
pub(crate) struct Cleanup {
    /// The caller may delete the branch now: the foot has the button and the page its dialog.
    offer: bool,
    foot: Vec<Segment>,
    name: String,
    /// The branch id, and the head the dialog names.
    id: String,
    head: String,
    number: i64,
    stays: Vec<Segment>,
}

/// The banner of a reopen review refused because the source branch is gone.
pub(crate) fn reopen_refused(source: &Source<'_>) -> Notice {
    let mut text = vec![
        source_branch::plain("Not reopened: the source branch "),
        source_branch::branch(&source.name),
        source_branch::plain(" no longer exists."),
    ];
    if let Some(command) = source_branch::restore_command(&source.name, source.id) {
        text.extend([
            source_branch::plain(" Bring it back first: "),
            source_branch::mono(command),
            source_branch::plain(format!(". {}", source_branch::ANOTHER_BRANCH)),
        ]);
    }
    Notice { class: "err", text }
}

/// The foot of merged request `mr`, whose source branch is shown as `name`: that it is deleted, the delete the caller
/// may ask for, or nothing.
pub(crate) fn cleanup(mr: &MergeRequest, name: &str, deletable: bool) -> Cleanup {
    let stays = source_branch::history_stays(name, &mr.source_branch);
    let foot = if !mr.source_deleted_at.is_empty() {
        let mut foot = vec![source_branch::plain("Source branch deleted. ")];
        foot.extend(source_branch::history_stays(name, &mr.source_branch));
        foot
    } else if deletable {
        let mut foot = vec![
            source_branch::branch(name),
            source_branch::plain(" is still at the merged revision. "),
        ];
        foot.extend(source_branch::history_stays(name, &mr.source_branch));
        foot
    } else {
        // The box's head already says what was merged into.
        Vec::new()
    };
    Cleanup {
        offer: deletable,
        foot,
        name: name.to_string(),
        id: mr.source_branch.clone(),
        head: source_branch::rev(&mr.source_head),
        number: mr.number,
        stays,
    }
}

/// Whether the caller of `session` may delete the source branch of `mr` now: merged, still at the merged revision, not
/// the default branch, `write` on the repository and no open merge request using it. False when a read fails, or from a
/// gateway without the ops, so the page offers nothing it cannot know.
pub(crate) async fn deletable(
    portal: &Portal,
    session: &Session,
    repository: RepositoryId,
    mr: &MergeRequest,
    ends: &Ends,
) -> bool {
    let Some(source) = &ends.source else {
        return false;
    };
    if mr.state != "merged"
        || !mr.source_deleted_at.is_empty()
        || !hex(&source.latest).eq_ignore_ascii_case(&mr.source_head)
    {
        return false;
    }
    let hex = repository.hex();
    let read = async {
        let opened = open(portal, Some(session), &hex).await?;
        if !opened.writes() || opened.repo.opened_publicly() || source.id == opened.default_branch.id {
            return Ok(false);
        }
        let token = token(session).await;
        let merged = portal
            .gateway
            .review(&token)
            .merged_by_source(&hex, std::slice::from_ref(&mr.source_branch))
            .await?;
        Ok::<_, BrowseError>(merged.iter().any(|m| m.branch == mr.source_branch && m.in_use_by == 0))
    };
    let what = format!("whether the source branch of merge request {} may be deleted", mr.id);
    read_budget::within(COUNT_BUDGET, &what, read).await.unwrap_or(false)
}
