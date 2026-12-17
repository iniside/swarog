//! What the merge request page's side panel reads beyond the review ops: the head revision of the source (Details'
//! "Head", read by signature from the repository the counts already opened) and the tracker items that implement the
//! merge request (the "Implements" block). Each is left out when its read failed, missed its budget or found none,
//! never shown as a guess; and a raw id appears only for something the read answered.

use serde::Serialize;
use tonic::codegen::Bytes;

use crate::browse_pages::COUNT_BUDGET;
use crate::gateway::review::MergeRequest;
use crate::gateway::tracker::LinkedItem;
use crate::gateway::OpError;
use crate::lore::browse::{BrowseError, Repo};
use crate::lore::history::RevisionRef;
use crate::merge_request_pages::counted;
use crate::pages_history::{hex, unhex};
use crate::tracker_pages::item_link;
use crate::{read_budget, Portal};

/// The tracker object kind of a merge request in an `implemented-by` link.
const KIND_REVIEW: &str = "lore-review";

/// The Head line of Details: "rev:4339 · 3fe88a1" linking the revision's page.
#[derive(Serialize)]
pub(crate) struct HeadRevision {
    pub(crate) label: String,
    pub(crate) href: String,
}

/// The source head of `mr` read by signature from `repo` (the repository at `repo_href`) by `deadline`; none when
/// the merge request names no head or the read failed or missed it.
pub(crate) async fn head_revision(
    repo: &Repo<'_>,
    mr: &MergeRequest,
    repo_href: &str,
    deadline: tokio::time::Instant,
) -> Option<HeadRevision> {
    let signature = unhex(&mr.source_head)?;
    let read = async { Ok::<_, BrowseError>(repo.revision(RevisionRef::Signature(Bytes::from(signature))).await?) };
    let revision = counted(deadline, "head revision", &mr.id, read).await?;
    let id = hex(&revision.signature);
    let short: String = id.chars().take(7).collect();
    Some(HeadRevision {
        label: format!("rev:{} · {short}", revision.number),
        href: format!("{repo_href}/rev/{id}"),
    })
}

/// One item of the Implements block.
#[derive(Serialize)]
pub(crate) struct ImplementsRow {
    key: String,
    href: String,
    title: String,
    state: String,
    badge: &'static str,
    /// "plan <slug> step <id>" when the item is a plan step.
    plan: Option<String>,
}

/// The Implements block: the items linked to the merge request, and whether more exist than are shown.
#[derive(Serialize)]
pub(crate) struct Implements {
    rows: Vec<ImplementsRow>,
    more: bool,
}

fn badge(state: &str) -> &'static str {
    match state {
        "in-progress" => "accent",
        "open" => "info",
        "done" | "fixed" => "ok",
        _ => "plain",
    }
}

fn row(project_key: &str, repo_href: &str, item: LinkedItem) -> ImplementsRow {
    let plan = match (item.plan.is_empty(), item.step.is_empty()) {
        (true, _) => None,
        (false, true) => Some(format!("plan {}", item.plan)),
        (false, false) => Some(format!("plan {} step {}", item.plan, item.step)),
    };
    ImplementsRow {
        href: item_link(project_key, Some(repo_href), &item.key),
        badge: badge(&item.state),
        key: item.key,
        title: item.title,
        state: item.state,
        plan,
    }
}

/// The items implementing merge request `mr` of the repository `hex` (page links under `repo_href`), read with
/// `bearer` (none: the public reads) within [`COUNT_BUDGET`] of their own: the project linked to the repository, then
/// its items linked to the merge request. None for no linked project (or one the caller cannot read), no items, or a
/// failed or late read.
pub(crate) async fn read_implements(
    portal: &Portal,
    bearer: Option<&str>,
    hex: &str,
    repo_href: &str,
    mr: &str,
) -> Option<Implements> {
    let tracker = portal.gateway.tracker(bearer);
    let what = format!("the tracker items implementing merge request {mr}");
    let read = async {
        let project = match tracker.project_by_repository(hex).await {
            Ok(project) => project,
            Err(OpError::NotFound) => return Ok(None),
            Err(error) => return Err(error),
        };
        match tracker.items_linked_to(&project.id, KIND_REVIEW, mr).await {
            Ok(linked) => Ok(Some((project.key, linked))),
            Err(OpError::NotFound) => Ok(None),
            Err(error) => Err(error),
        }
    };
    let (key, linked) = read_budget::within(COUNT_BUDGET, &what, read).await.flatten()?;
    if linked.items.is_empty() {
        return None;
    }
    let rows = linked
        .items
        .into_iter()
        .map(|item| row(&key, repo_href, item))
        .collect();
    Some(Implements {
        rows,
        more: linked.more,
    })
}
