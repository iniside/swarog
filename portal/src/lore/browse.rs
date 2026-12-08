//! The Lore calls of a signed-in session: `RepositoryList` with the login access token, every
//! call on one repository with that repository's exchanged token (D4). A repository the user may
//! not read gets no token, so loreserver is never asked about it. Every failure is one of the
//! pages D6 names.

use std::time::Instant;

use lore_wire::lore::model::v1::{Address, Branch};
use lore_wire::lore::thin_client::v1::{Revision, TreeNode};
use tonic::codegen::Bytes;

use super::content::Content;
use super::history::{Diff, Divergence, HeldLock, History, HistoryQuery, RevisionRef};
use super::{BranchQuery, ListedRepository, Listing, Lookup, Lore, LoreError, RepositoryId, Tree, TreeQuery};
use crate::auth::exchange::{repo_token, RepoError};
use crate::session::Session;
use crate::Portal;

/// Why a Lore page could not be had, as the page that answers it (D6).
#[derive(Debug, thiserror::Error)]
pub(crate) enum BrowseError {
    /// The same page for a repository the user may not read and one that does not exist.
    #[error("not found")]
    NotFound,
    /// The issuer or loreserver timed out or is down: the retry page.
    #[error("unavailable: {0}")]
    Unavailable(String),
    /// Any other failure: the error page.
    #[error("failed: {0}")]
    Failed(String),
    /// A folder or file not in the first [`crate::lore::LISTING_CAP`] entries of its parent's level,
    /// nor in the level's first [`crate::lore::SCAN_BOUND`] messages or within
    /// [`crate::lore::SCAN_TIME`]: the folder is too large to search (D12 Q24).
    #[error("past the cut")]
    PastCut,
    /// The default branch names no revision, nothing having been pushed to it: the empty-repository
    /// page, answered with no tree request.
    #[error("the repository is empty")]
    Empty,
}

/// [`BrowseError::NotFound`], with `why` in the journal: the page names no cause, the log must.
pub(crate) fn not_found(why: impl std::fmt::Display) -> BrowseError {
    tracing::warn!("Not found: {why}");
    BrowseError::NotFound
}

impl From<RepoError> for BrowseError {
    fn from(error: RepoError) -> Self {
        match error {
            RepoError::NotFound => BrowseError::NotFound,
            RepoError::Unavailable(error) => BrowseError::Unavailable(error.to_string()),
            RepoError::Failed(error) => BrowseError::Failed(error.to_string()),
        }
    }
}

impl From<LoreError> for BrowseError {
    fn from(error: LoreError) -> Self {
        match error {
            LoreError::NotFound => BrowseError::NotFound,
            LoreError::Timeout | LoreError::Unavailable(_) => BrowseError::Unavailable(error.to_string()),
            LoreError::Failed { .. } => BrowseError::Failed(error.to_string()),
        }
    }
}

/// The repositories the session's user may read, listed with the login access token.
pub(crate) async fn repositories(
    portal: &Portal,
    session: &Session,
) -> Result<Listing<ListedRepository>, BrowseError> {
    let token = session.login.lock().await.access_token.clone();
    let listing = portal.lore.repositories(&token).await?;
    tracing::info!("RepositoryList answered {} repositories", listing.entries.len());
    Ok(listing)
}

/// One repository opened for a session: its id and the session's exchanged token for it.
pub(crate) struct Repo<'a> {
    lore: &'a Lore,
    id: RepositoryId,
    token: String,
}

impl<'a> Repo<'a> {
    /// `id` with the session's token for it at `now`, cached or freshly exchanged.
    pub(crate) async fn open(
        portal: &'a Portal,
        session: &Session,
        id: RepositoryId,
        now: Instant,
    ) -> Result<Repo<'a>, BrowseError> {
        let token = repo_token(portal, session, &id.hex(), now).await?;
        Ok(Repo { lore: &portal.lore, id, token })
    }

    pub(crate) async fn branches(&self) -> Result<Listing<Branch>, BrowseError> {
        Ok(self.lore.branches(&self.id, &self.token).await?)
    }

    pub(crate) async fn branch(&self, query: BranchQuery) -> Result<Branch, BrowseError> {
        Ok(self.lore.branch(&self.id, &self.token, query).await?)
    }

    pub(crate) async fn tree(&self, query: TreeQuery) -> Result<Tree, BrowseError> {
        Ok(self.lore.tree(&self.id, &self.token, query).await?)
    }

    /// The first node of this repository `wanted` accepts in the level `query` names; see
    /// [`Lore::find`].
    pub(crate) async fn find(
        &self,
        query: TreeQuery,
        wanted: impl Fn(&TreeNode) -> bool,
    ) -> Result<Lookup, BrowseError> {
        Ok(self.lore.find(&self.id, &self.token, query, wanted).await?)
    }

    /// The content at `address`, a file node's, as D7 reads it.
    pub(crate) async fn content(&self, address: Address) -> Result<Content, BrowseError> {
        Ok(self.lore.content(&self.id, &self.token, address).await?)
    }

    pub(crate) async fn revision(&self, at: RevisionRef) -> Result<Revision, BrowseError> {
        Ok(self.lore.revision(&self.id, &self.token, at).await?)
    }

    pub(crate) async fn diff(&self, from: RevisionRef, to: RevisionRef) -> Result<Diff, BrowseError> {
        Ok(self.lore.diff(&self.id, &self.token, from, to).await?)
    }

    pub(crate) async fn history(&self, query: HistoryQuery) -> Result<History, BrowseError> {
        Ok(self.lore.history(&self.id, &self.token, query).await?)
    }

    /// How far `branch` has moved from `default`; see [`Lore::divergence`].
    pub(crate) async fn divergence(
        &self,
        branch: &Branch,
        default: &Branch,
    ) -> Result<Option<Divergence>, BrowseError> {
        Ok(self.lore.divergence(&self.id, &self.token, branch, default).await?)
    }

    /// The locks held in the repository, read only; on `branch` only when given.
    pub(crate) async fn locks(&self, branch: Option<Bytes>) -> Result<Vec<HeldLock>, BrowseError> {
        Ok(self.lore.locks(&self.id, &self.token, branch).await?)
    }
}
