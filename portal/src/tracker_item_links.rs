//! The titles of an item page's Lore links (SWG-17): a `lore-revision` link shows its commit's subject with the
//! revision number and short signature beside it, a `lore-review` link `!<number> <title>` of its merge request and
//! links to that merge request's page. Each target is read with the caller's credentials (a revision through the
//! repository token the revision page uses, a merge request through `review.get`, signed in only); a target the
//! caller cannot read, a malformed one, or a read that fails or runs late stays unresolved: the row reads "commit" or
//! "merge request" and carries no id and no link (decision 5), so neither a title nor an id the caller may not read is
//! shown.

use std::fmt::Display;
use std::future::Future;
use std::time::Instant;

use futures::stream::{self, StreamExt as _};
use tonic::codegen::Bytes;

use crate::browse_pages::COUNT_BUDGET;
use crate::gateway::OpError;
use crate::lore::browse::{BrowseError, Repo};
use crate::lore::history::RevisionRef;
use crate::lore::RepositoryId;
use crate::pages_history::{first_line, unhex};
use crate::read_budget;
use crate::session::Session;
use crate::tracker_pages::encode_key;
use crate::Portal;

use super::view::{revision_href, LinkGroup, LinkRow};

/// How many link targets one page reads at once.
const READS_AT_ONCE: usize = 8;

/// Gives the Lore rows of `groups` the titles of their targets, each read with the caller's `session` and its
/// `bearer`; a row whose target is not read stays unresolved.
pub(super) async fn titled(portal: &Portal, session: Option<&Session>, bearer: Option<&str>, groups: &mut [LinkGroup]) {
    let rows = groups
        .iter_mut()
        .flat_map(|group| group.rows.iter_mut())
        .filter(|row| row.to_kind == "lore-revision" || row.to_kind == "lore-review");
    stream::iter(rows)
        .for_each_concurrent(READS_AT_ONCE, |row| title(portal, session, bearer, row))
        .await;
}

async fn title(portal: &Portal, session: Option<&Session>, bearer: Option<&str>, row: &mut LinkRow) {
    if row.to_kind == "lore-revision" {
        if let Some((subject, secondary)) = revision_title(portal, session, &row.raw_to).await {
            row.target_label = subject;
            row.secondary = secondary;
            row.href = revision_href(&row.raw_to);
            row.unresolved = false;
            row.unlink_to = row.raw_to.clone();
        }
    } else if let Some((label, href)) = review_title(portal, bearer, &row.raw_to).await {
        row.target_label = label;
        row.href = Some(href);
        row.unresolved = false;
        row.unlink_to = row.raw_to.clone();
    }
}

/// The subject (first line of the message) of revision `value` (`<repository id>:<signature hex>`) and its
/// `rev:<number> · <short signature>`.
async fn revision_title(portal: &Portal, session: Option<&Session>, value: &str) -> Option<(String, String)> {
    let (repository, signature) = value.split_once(':')?;
    let id = RepositoryId::parse(repository)?;
    let bytes = Bytes::from(unhex(signature)?);
    let read = async {
        let repo = Repo::open(portal, session, id, Instant::now()).await?;
        repo.revision(RevisionRef::Signature(bytes)).await
    };
    let revision = quietly("a linked revision", read, |error| {
        matches!(error, BrowseError::NotFound)
    })
    .await?;
    let subject = first_line(&revision.commit_message).trim();
    if subject.is_empty() {
        return None;
    }
    let short: String = signature.chars().take(7).collect();
    Some((subject.to_string(), format!("rev:{} \u{b7} {short}", revision.number)))
}

/// `!<number> <title>` of merge request `id` and the link to its page under its own repository; signed in only.
async fn review_title(portal: &Portal, bearer: Option<&str>, id: &str) -> Option<(String, String)> {
    let bearer = bearer?;
    if id.is_empty() {
        return None;
    }
    let review = portal.gateway.review(bearer);
    let unreadable =
        |error: &OpError| matches!(error, OpError::NotFound | OpError::Forbidden(_) | OpError::Unauthorized);
    let view = quietly("a linked merge request", review.get(id, "", 1), unreadable).await?;
    let mr = view.merge_request;
    let repository = RepositoryId::parse(&mr.repository.to_ascii_lowercase())?;
    let label = format!("!{} {}", mr.number, mr.title);
    Some((label, format!("/r/{}/mr/{}", repository.hex(), encode_key(&mr.id))))
}

/// `read` within [`COUNT_BUDGET`]: `None` for an error `unreadable` keeps quiet (a target the caller may not read),
/// and for any other error or a late answer, which [`read_budget`] logs and marks the page partial for.
async fn quietly<T, E: Display>(
    what: &str,
    read: impl Future<Output = Result<T, E>>,
    unreadable: impl Fn(&E) -> bool,
) -> Option<T> {
    let read = async {
        match read.await {
            Ok(answer) => Ok(Some(answer)),
            Err(error) if unreadable(&error) => Ok(None),
            Err(error) => Err(error),
        }
    };
    read_budget::within(COUNT_BUDGET, what, read).await.flatten()
}
