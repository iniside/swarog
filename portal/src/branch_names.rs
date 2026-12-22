//! A merge request's branches: review keeps each as a Lore branch id (32 lowercase hex), the pages read them by id and
//! show the branch name, never the id.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Instant;

use lore_wire::lore::model::v1::Branch;
use tonic::codegen::Bytes;

use crate::gateway::review::MergeRequest;
use crate::lore::browse::{not_found, BrowseError, Repo};
use crate::lore::{BranchQuery, RepositoryId};
use crate::pages_history::{hex, unhex};
use crate::read_budget;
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
    /// `mr`'s two branches as `session`'s user (none: a visitor) reads `repository`, one read by id each; a read that
    /// fails other than not found marks the page partial.
    pub(crate) async fn read(
        portal: &Portal,
        session: Option<&Session>,
        repository: RepositoryId,
        mr: &MergeRequest,
    ) -> Ends {
        let repo = match Repo::open(portal, session, repository, Instant::now()).await {
            Ok(repo) => repo,
            Err(BrowseError::NotFound) => {
                tracing::warn!("the repository of merge request {} is not found", mr.id);
                return Ends::default();
            }
            Err(error) => {
                read_budget::failed(&format!("the branches of merge request {}", mr.id), &error);
                return Ends::default();
            }
        };
        let (source, target) = tokio::join!(by_id(&repo, &mr.source_branch), by_id(&repo, &mr.target_branch));
        let kept = |end: &str, read: Result<Branch, BrowseError>| match read {
            Ok(branch) => Some(branch),
            // A branch that is gone is an answer; any other failure leaves the page partial.
            Err(BrowseError::NotFound) => {
                tracing::warn!("the {end} branch of merge request {} is not found", mr.id);
                None
            }
            Err(error) => {
                read_budget::failed(&format!("the {end} branch of merge request {}", mr.id), &error);
                None
            }
        };
        Ends {
            source: kept("source", source),
            target: kept("target", target),
        }
    }

    /// The source branch's name; for a deleted one, which no read by id names, the name review kept.
    pub(crate) fn source_name(&self, mr: &MergeRequest) -> String {
        match &self.source {
            None if !mr.source_branch_name.is_empty() => mr.source_branch_name.clone(),
            source => shown(source.as_ref()),
        }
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
    branches
        .into_iter()
        .map(|branch| (id_of(branch), branch.name.clone()))
        .collect()
}

/// The names a branch picker (`templates/branch-select.html`) offers: `default`'s first, then the rest of `branches`.
pub(crate) fn picker_names<'b>(default: &Branch, branches: impl IntoIterator<Item = &'b Branch>) -> Vec<String> {
    let rest = branches
        .into_iter()
        .map(|branch| branch.name.clone())
        .filter(|name| *name != default.name);
    std::iter::once(default.name.clone()).chain(rest).collect()
}

/// Branch `id`'s name in `names`, else [`UNKNOWN_BRANCH`].
pub(crate) fn name_in(names: Option<&HashMap<String, String>>, id: &str) -> String {
    names
        .and_then(|names| names.get(id))
        .cloned()
        .unwrap_or_else(|| UNKNOWN_BRANCH.to_string())
}

/// One repository's branch names by id, as one branch listing read them.
pub(crate) struct Named {
    pub(crate) names: HashMap<String, String>,
    /// The listing held more branches than it returned: a branch missing from `names` may still exist.
    pub(crate) cut: bool,
    /// The shown ids a cut listing lacked that their read by id found absent: no such branch, an answer.
    pub(crate) absent: HashSet<String>,
}

/// The (repository, branch id) pairs `mrs` show: each one's source and target. A `Vec`, not a lazy iterator, so a
/// handler holding it across an await stays `Send` for axum.
pub(crate) fn ends_of<'m>(mrs: impl IntoIterator<Item = &'m MergeRequest>) -> Vec<(&'m str, &'m str)> {
    mrs.into_iter()
        .flat_map(|mr| {
            [
                (mr.repository.as_str(), mr.source_branch.as_str()),
                (mr.repository.as_str(), mr.target_branch.as_str()),
            ]
        })
        .collect()
}

/// Adds to `names`, the names a cut listing of `repo` holds, each branch id of `ids` it lacks, read by id, all at once.
/// Only the ids a page shows are read, never the whole repository; a read that fails or finds no branch leaves its id
/// out, so the page shows [`UNKNOWN_BRANCH`], and none is retried. Answers the ids whose read found no branch.
pub(crate) async fn name_past_the_cut<'i>(
    repo: &Repo<'_>,
    names: &mut HashMap<String, String>,
    ids: impl IntoIterator<Item = &'i str>,
) -> HashSet<String> {
    let mut missing: Vec<&str> = ids.into_iter().filter(|id| !names.contains_key(*id)).collect();
    missing.sort_unstable();
    missing.dedup();
    let reads = missing.into_iter().map(|id| async move { (id, by_id(repo, id).await) });
    let mut absent = HashSet::new();
    for (id, read) in futures::future::join_all(reads).await {
        match read {
            Ok(branch) => {
                names.insert(id.to_string(), branch.name);
            }
            Err(BrowseError::NotFound) => {
                absent.insert(id.to_string());
            }
            Err(error) => read_budget::failed(&format!("branch {id}, past its repository's cut listing,"), &error),
        }
    }
    absent
}

/// The branch names of each repository (hex) in `shown`, pairs of a repository and a branch id a page shows, as
/// `session`'s user reads it: one branch listing per distinct repository, all at once. When a listing is cut, the shown
/// ids it lacks are read by id ([`name_past_the_cut`]). A repository whose listing could not be read has no entry; a
/// cut listing still says so, since a branch it misses that could not be read by id may exist. Either failure marks the
/// page partial ([`read_budget::failed`]); a repository or a branch id not found is an answer and does not: review
/// keeps merge requests of a repository loreserver has since deleted, and every load of the page would be partial.
pub(crate) async fn names_by_repository<'r>(
    portal: &Portal,
    session: &Session,
    shown: impl IntoIterator<Item = (&'r str, &'r str)>,
) -> HashMap<String, Named> {
    let mut wanted: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (repository, id) in shown {
        wanted.entry(repository).or_default().push(id);
    }
    let reads = wanted
        .into_iter()
        .filter_map(|(hex, ids)| Some((hex, ids, RepositoryId::parse(hex)?)))
        .map(|(hex, ids, id)| async move {
            let listed = async {
                let repo = Repo::open(portal, Some(session), id, Instant::now()).await?;
                let listing = repo.branches().await?;
                let mut names = names(&listing.entries);
                let absent = if listing.cut {
                    name_past_the_cut(&repo, &mut names, ids).await
                } else {
                    HashSet::new()
                };
                Ok::<_, BrowseError>(Named {
                    names,
                    cut: listing.cut,
                    absent,
                })
            };
            match listed.await {
                Ok(named) => Some((hex.to_string(), named)),
                Err(BrowseError::NotFound) => {
                    tracing::info!("repository {hex} of a shown merge request is not found");
                    None
                }
                Err(error) => {
                    read_budget::failed(&format!("the branches of repository {hex}"), &error);
                    None
                }
            }
        });
    futures::future::join_all(reads).await.into_iter().flatten().collect()
}

#[cfg(test)]
#[path = "branch_names_tests.rs"]
mod tests;
