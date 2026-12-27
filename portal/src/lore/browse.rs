//! The Lore calls of a page: the signed-in user's repositories from `lorehub.list` through the gateway
//! with the login access token, the public ones from `lorehub.publicList` with the API key alone,
//! every call on one repository with a token of that repository alone (D4): the
//! session's exchanged one, else the anonymous client's. A repository neither may read
//! gets no token, so loreserver is never asked about it. Every failure is one of the pages D6 names.

use std::collections::HashMap;
use std::time::Instant;

use lore_wire::lore::model::v1::{Address, Branch};
use lore_wire::lore::thin_client::v1::{ContentDiffHeader, Revision, TreeNode};
use lore_wire::urc::lock::{Lock, Resource};
use tonic::codegen::Bytes;

use super::content::Content;
use super::history::{Diff, Divergence, History, HistoryQuery, MergeDiff, RevisionRef};
use super::transfer::Opened;
use super::{BranchQuery, ListedRepository, Listing, Lookup, Lore, LoreError, RepositoryId, Tree, TreeQuery};
use crate::auth::exchange::{repo_token, RepoError};
use crate::auth::public;
use crate::gateway::OpError;
use crate::languages::{Bar, Languages};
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

impl From<OpError> for BrowseError {
    fn from(error: OpError) -> Self {
        match error {
            OpError::NotFound => BrowseError::NotFound,
            OpError::Unavailable(_) => BrowseError::Unavailable(error.to_string()),
            _ => BrowseError::Failed(error.to_string()),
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

/// The repositories a page lists, and whether each row's `public` is loreserver's answer.
pub(crate) struct Repositories {
    pub(crate) listing: Listing<ListedRepository>,
    /// The public list was read and holds every public row of `listing`: read whole, or the listing
    /// is that list alone (no session). Otherwise a row marked private may be public, and a page
    /// draws no visibility it cannot know.
    pub(crate) visibility_known: bool,
}

/// The repositories the session's user may read (none without a session), listed by `lorehub.list`
/// with the login access token, merged with the public ones `lorehub.publicList` lists. A signed-in
/// user whose public part fails gets their own list alone, so a broken anonymous client cannot break
/// signed-in browsing; a visitor without a session gets the failure.
pub(crate) async fn repositories(portal: &Portal, session: Option<&Session>) -> Result<Repositories, BrowseError> {
    let mut listing = match session {
        Some(session) => {
            let token = session.login.lock().await.access_token.clone();
            portal.gateway.repositories(&token).await?
        }
        None => Listing::default(),
    };
    let visibility_known = match public_repositories(portal).await {
        Ok(Some(public)) => {
            let known = !public.cut || session.is_none();
            merge(&mut listing, public);
            known
        }
        Ok(None) => false,
        Err(error) if session.is_some() => {
            crate::read_budget::failed("the public repositories of a signed-in user's list", &error);
            false
        }
        Err(error) => return Err(error),
    };
    tracing::info!("the repository list holds {} repositories", listing.entries.len());
    Ok(Repositories {
        listing,
        visibility_known,
    })
}

/// The repositories `lorehub.publicList` lists; `None` without an anonymous client.
async fn public_repositories(portal: &Portal) -> Result<Option<Listing<ListedRepository>>, BrowseError> {
    if portal.config.public_client.is_none() {
        return Ok(None);
    }
    Ok(Some(portal.gateway.public_repositories().await?))
}

/// `public` merged into `listing`, one row per id: a repository in both keeps its row in `listing`,
/// its unset description, its empty default branch and topics and its missing registration time, last push and locks taken from `public`'s; one only in `public` is
/// appended while `listing` holds fewer than [`crate::lore::LISTING_CAP`]; each row of `public` is
/// marked public. Either listing's cut cuts the merge, but the walk reads `public` to its end, so a
/// row of `listing` that `public` names past the cut is still marked public.
pub(crate) fn merge(listing: &mut Listing<ListedRepository>, public: Listing<ListedRepository>) {
    listing.cut |= public.cut;
    let mut at: HashMap<RepositoryId, usize> = listing.entries.iter().enumerate().map(|(i, r)| (r.id, i)).collect();
    for mut entry in public.entries {
        if let Some(&i) = at.get(&entry.id) {
            let row = &mut listing.entries[i];
            row.public = true;
            if row.description.is_none() {
                row.description = entry.description;
            }
            if row.topics.is_empty() {
                row.topics = entry.topics;
            }
            row.registered_at = row.registered_at.take().or(entry.registered_at);
            if row.default_branch.is_empty() {
                row.default_branch = entry.default_branch;
            }
            if row.last_push_at.is_none() {
                row.last_push_at = entry.last_push_at;
                row.last_push_handle = entry.last_push_handle;
            }
            row.locks = row.locks.or(entry.locks);
            continue;
        }
        entry.public = true;
        let (id, i) = (entry.id, listing.entries.len());
        if listing.keep(entry) {
            at.insert(id, i);
        }
    }
}

/// One repository opened for a session: its id and the session's exchanged token for it.
pub(crate) struct Repo<'a> {
    lore: &'a Lore,
    id: RepositoryId,
    token: String,
    /// `token` is the anonymous client's.
    public_token: bool,
}

impl<'a> Repo<'a> {
    /// The repository's page, `/r/<id>`.
    pub(crate) fn href(&self) -> String {
        format!("/r/{}", self.id.hex())
    }

    /// `id` with a token for it at `now`: the session's, cached or freshly exchanged; the anonymous
    /// client's when the exchange is not found or there is no session.
    pub(crate) async fn open(
        portal: &'a Portal,
        session: Option<&Session>,
        id: RepositoryId,
        now: Instant,
    ) -> Result<Repo<'a>, BrowseError> {
        let hex = id.hex();
        let (token, public_token) = match session {
            Some(session) => match repo_token(portal, session, &hex, now).await {
                Err(RepoError::NotFound) => (public::repo_token(portal, &hex, now).await?, true),
                exchanged => (exchanged?, false),
            },
            None => (public::repo_token(portal, &hex, now).await?, true),
        };
        Ok(Repo {
            lore: &portal.lore,
            id,
            token,
            public_token,
        })
    }

    /// Whether the repository was opened with the anonymous client's token: no session, or one
    /// with no grant there.
    pub(crate) fn opened_publicly(&self) -> bool {
        self.public_token
    }

    /// The repository's own record: its description and default branch.
    pub(crate) async fn record(&self) -> Result<ListedRepository, BrowseError> {
        Ok(self.lore.repository(&self.id, &self.token).await?)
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

    /// The languages bar of `revision`, from `languages`' cache or, when `scan` allows one, a scan of its whole tree
    /// on this token. Call it only after this repository's own read of `revision` succeeded: a cached bar is answered
    /// without one.
    pub(crate) async fn languages(&self, languages: &Languages, revision: &Bytes, scan: bool) -> Option<Bar> {
        let limits = languages.limits;
        let walk = || {
            self.lore
                .walk_tree(&self.id, &self.token, revision.clone(), limits.entries, limits.time)
        };
        languages.bar(self.id, revision, scan, walk).await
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

    /// The content at `address`, a file node's, opened to be streamed: loreserver checked this repository's token.
    pub(crate) async fn open_content(&self, address: Address) -> Result<Opened, BrowseError> {
        Ok(self.lore.open(&self.id, &self.token, address).await?)
    }

    pub(crate) async fn revision(&self, at: RevisionRef) -> Result<Revision, BrowseError> {
        Ok(self.lore.revision(&self.id, &self.token, at).await?)
    }

    pub(crate) async fn diff(&self, from: RevisionRef, to: RevisionRef) -> Result<Diff, BrowseError> {
        Ok(self.lore.diff(&self.id, &self.token, from, to).await?)
    }

    /// See [`Lore::merge_base`].
    pub(crate) async fn merge_base(&self, target: Bytes, source: Bytes) -> Result<Option<Bytes>, BrowseError> {
        Ok(self.lore.merge_base(&self.id, &self.token, target, source).await?)
    }

    /// See [`Lore::merge_diff`].
    pub(crate) async fn merge_diff(&self, target: Bytes, source: Bytes) -> Result<MergeDiff, BrowseError> {
        Ok(self.lore.merge_diff(&self.id, &self.token, target, source).await?)
    }

    /// The header of the content diff of `from` and `to` over `base`; see [`Lore::content_diff`].
    pub(crate) async fn content_diff(
        &self,
        from: Address,
        to: Address,
        base: Option<Address>,
    ) -> Result<ContentDiffHeader, BrowseError> {
        Ok(self.lore.content_diff(&self.id, &self.token, from, to, base).await?)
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
}

/// The lock calls ([`super::locks`]) on the session's token for the repository.
impl Repo<'_> {
    /// The id of the branch named `name`, from `BranchGet` by name rather than the capped listing,
    /// so a branch past [`super::LISTING_CAP`] resolves too; a name not there is not found.
    pub(crate) async fn branch_id(&self, name: &str) -> Result<Bytes, BrowseError> {
        Ok(self.branch(BranchQuery::Name(name.to_string())).await?.id)
    }

    /// The locks on the branch with id `branch`, of the path `description` alone when given; see
    /// [`Lore::locks`].
    pub(crate) async fn query(&self, branch: Bytes, description: Option<&str>) -> Result<Vec<Lock>, BrowseError> {
        Ok(self
            .lore
            .locks(&self.id, &self.token, Some(branch), description)
            .await?)
    }

    /// Every lock of the repository, on any branch.
    pub(crate) async fn query_repo(&self) -> Result<Vec<Lock>, BrowseError> {
        Ok(self.lore.locks(&self.id, &self.token, None, None).await?)
    }

    /// Takes the lock of `path` on the branch with id `branch`; see [`Lore::lock`].
    pub(crate) async fn lock(&self, branch: Bytes, path: &str) -> Result<Vec<Lock>, BrowseError> {
        Ok(self.lore.lock(&self.id, &self.token, branch, path).await?)
    }

    /// Releases the lock of `path` on the branch with id `branch`; see [`Lore::release`].
    pub(crate) async fn release(&self, branch: Bytes, path: &str) -> Result<Vec<Resource>, BrowseError> {
        Ok(self.lore.release(&self.id, &self.token, branch, path).await?)
    }
}
