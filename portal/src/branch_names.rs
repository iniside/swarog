//! A merge request's branches: review keeps each as a Lore branch id (32 lowercase hex), the pages read them by id and
//! show the branch name, never the id.

use std::collections::HashMap;
use std::time::Instant;

use lore_wire::lore::model::v1::Branch;
use tonic::codegen::Bytes;

use crate::gateway::review::MergeRequest;
use crate::lore::browse::{not_found, BrowseError, Repo};
use crate::lore::{BranchQuery, RepositoryId};
use crate::pages_history::{hex, unhex};
use crate::session::Session;
use crate::Portal;

/// What a page shows for a branch id it could not resolve.
pub(crate) const UNKNOWN_BRANCH: &str = "unknown branch";

/// The bytes of branch id `text`: reviewapi's id check, 32 lowercase hex characters; none for anything else.
pub(crate) fn branch_id(text: &str) -> Option<Bytes> {
    let lore_id = text.len() == 32 && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !lore_id {
        return None;
    }
    unhex(text).map(Bytes::from)
}

/// The id review keeps for `branch`.
pub(crate) fn id_of(branch: &Branch) -> String {
    hex(&branch.id)
}

/// Branch `id` of `repo`, read by id; a malformed id is NotFound.
async fn by_id(repo: &Repo<'_>, id: &str) -> Result<Branch, BrowseError> {
    let Some(bytes) = branch_id(id) else {
        return Err(not_found(format_args!("branch id {id:?} is not a Lore branch id")));
    };
    repo.branch(BranchQuery::Id(bytes)).await
}

/// A merge request's source and target branches, each `None` when it could not be read.
#[derive(Default)]
pub(crate) struct Ends {
    pub(crate) source: Option<Branch>,
    pub(crate) target: Option<Branch>,
}

impl Ends {
    /// `mr`'s two branches as `session`'s user reads `repository`, one read by id each.
    pub(crate) async fn read(portal: &Portal, session: &Session, repository: RepositoryId, mr: &MergeRequest) -> Ends {
        let repo = match Repo::open(portal, Some(session), repository, Instant::now()).await {
            Ok(repo) => repo,
            Err(error) => {
                tracing::warn!("the branches of merge request {} could not be read: {error}", mr.id);
                return Ends::default();
            }
        };
        let (source, target) = tokio::join!(by_id(&repo, &mr.source_branch), by_id(&repo, &mr.target_branch));
        let kept = |end: &str, read: Result<Branch, BrowseError>| match read {
            Ok(branch) => Some(branch),
            Err(error) => {
                tracing::warn!("the {end} branch of merge request {} could not be read: {error}", mr.id);
                None
            }
        };
        Ends { source: kept("source", source), target: kept("target", target) }
    }

    pub(crate) fn source_name(&self) -> String {
        shown(self.source.as_ref())
    }

    pub(crate) fn target_name(&self) -> String {
        shown(self.target.as_ref())
    }
}

fn shown(branch: Option<&Branch>) -> String {
    branch.map_or_else(|| UNKNOWN_BRANCH.to_string(), |branch| branch.name.clone())
}

/// The names of `branches` by id.
pub(crate) fn names<'b>(branches: impl IntoIterator<Item = &'b Branch>) -> HashMap<String, String> {
    branches.into_iter().map(|branch| (id_of(branch), branch.name.clone())).collect()
}

/// Branch `id`'s name in `names`, else [`UNKNOWN_BRANCH`].
pub(crate) fn name_in(names: Option<&HashMap<String, String>>, id: &str) -> String {
    names.and_then(|names| names.get(id)).cloned().unwrap_or_else(|| UNKNOWN_BRANCH.to_string())
}

/// One repository's branch names by id, as one branch listing read them.
pub(crate) struct Named {
    pub(crate) names: HashMap<String, String>,
    /// The listing held more branches than it returned: a branch missing from `names` may still exist.
    pub(crate) cut: bool,
}

/// The branch names of each repository (hex) in `repositories` as `session`'s user reads it: one branch listing per
/// distinct repository, all at once. A repository whose listing could not be read has no entry; a cut listing names
/// only the branches it holds and says so.
pub(crate) async fn names_by_repository<'r>(
    portal: &Portal,
    session: &Session,
    repositories: impl IntoIterator<Item = &'r str>,
) -> HashMap<String, Named> {
    let mut distinct: Vec<&str> = repositories.into_iter().collect();
    distinct.sort_unstable();
    distinct.dedup();
    let reads = distinct.into_iter().filter_map(|hex| Some((hex, RepositoryId::parse(hex)?))).map(|(hex, id)| async move {
        let listed = async { Repo::open(portal, Some(session), id, Instant::now()).await?.branches().await };
        match listed.await {
            Ok(listing) => Some((hex.to_string(), Named { names: names(&listing.entries), cut: listing.cut })),
            Err(error) => {
                tracing::warn!("the branches of repository {hex} could not be listed: {error}");
                None
            }
        }
    });
    futures::future::join_all(reads).await.into_iter().flatten().collect()
}

#[cfg(test)]
#[path = "branch_names_tests.rs"]
mod tests;
