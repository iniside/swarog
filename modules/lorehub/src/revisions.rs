//! The `lorehubapi::Revisions` capability over the bridge's loreserver client: `branch_head` reads
//! `BranchGet`; `merged_heads` walks `RevisionList` pages (`ancestry.rs`); `default_branch` reads
//! `RepositoryGet`; `public_read` asks authz whether the anonymous client reads a granted repository;
//! `archive_branch` deletes a branch of a granted repository on loreserver (`archive.rs`);
//! `touched_patterns` matches path patterns against `RevisionDiff` (`touched.rs`); `others_may_review` reads authz's
//! holders (`other_reviewers.rs`).
//! Without a configured bridge every method but `public_read` and `others_may_review` answers Unavailable.

use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use authzapi::AuthzQuery;
use lorehubapi::reasons::{MALFORMED_USER, UNKNOWN_REPOSITORY};
use lorehubapi::{
    ArchiveOutcome, ArchiveRefusal, BranchHead, DefaultBranch, MergedHeads, MergedMatch, Revisions, TouchedPatterns,
    MAX_CANDIDATES, MAX_USER_ID_BYTES, NO_HEAD, UNKNOWN_BRANCH,
};
use opsapi::Error;

use crate::ancestry::{self, Budget, Signature, NONE};
use crate::archive;
use crate::bridge::Bridge;
use crate::client::{LazyClient, LoreClient};
use crate::locks::{anonymous, reads_granted};
use crate::other_reviewers;
use crate::service::{from_hex, hex_array, to_hex};
use crate::store::{RepositoryId, Store};
use crate::touched;

/// What `public_read`, `others_may_review`, `archive_branch` (the rows only) and the gRPC user lookups' partition check read: the registry rows, authz and
/// `LOREHUB_PUBLIC_CLIENT_ID`.
pub(crate) struct PublicAccess {
    pub(crate) store: Store,
    pub(crate) query: Arc<dyn AuthzQuery>,
    pub(crate) public_client: Option<String>,
}

impl PublicAccess {
    /// Whether `repository` has a granted row; Unavailable when the rows cannot be read.
    async fn granted(&self, repository: &RepositoryId) -> Result<bool, Error> {
        let row = self
            .store
            .registration(repository)
            .await
            .map_err(|e| Error::unavailable(format!("lorehub: reading the registration: {e}")))?;
        Ok(row.is_some_and(|row| row.granted))
    }
}

/// Provided at `register`; `init` hands it the bridge and the public access.
#[derive(Default)]
pub(crate) struct LorehubRevisions {
    bridge: OnceLock<Option<Arc<Bridge>>>,
    access: OnceLock<PublicAccess>,
    client: LazyClient,
}

impl LorehubRevisions {
    /// Sets the configured bridge, `None` without one.
    pub(crate) fn wire(&self, bridge: Option<Arc<Bridge>>) -> anyhow::Result<()> {
        self.bridge
            .set(bridge)
            .map_err(|_| anyhow::anyhow!("lorehub.init ran twice"))
    }

    /// Sets what `public_read`, `others_may_review` and `archive_branch` read.
    pub(crate) fn wire_access(&self, access: PublicAccess) -> anyhow::Result<()> {
        self.access
            .set(access)
            .map_err(|_| anyhow::anyhow!("lorehub.init ran twice"))
    }

    fn access(&self) -> Result<&PublicAccess, Error> {
        self.access
            .get()
            .ok_or_else(|| Error::unavailable("lorehub: init has not run"))
    }

    fn lore(&self) -> Result<&LoreClient, Error> {
        self.client.get(self.bridge.get().and_then(Option::as_deref))
    }
}

/// The repository `hex` names, Invalid unless it is 32 lowercase hex characters.
pub(crate) fn repository_id(hex: &str) -> Result<RepositoryId, Error> {
    from_hex(hex).ok_or_else(|| Error::invalid("lorehub: a repository id is 32 lowercase hex characters"))
}

/// The branch `hex` names, Invalid unless it is 32 lowercase hex characters.
pub(crate) fn branch_id(hex: &str) -> Result<RepositoryId, Error> {
    from_hex(hex).ok_or_else(|| Error::invalid("lorehub: a branch id is 32 lowercase hex characters"))
}

/// The revision `hex` names, Invalid unless it is 64 lowercase hex characters.
pub(crate) fn revision(what: &str, hex: &str) -> Result<Signature, Error> {
    hex_array(hex).ok_or_else(|| Error::invalid(format!("lorehub: {what} is not 64 lowercase hex characters")))
}

#[async_trait]
impl Revisions for LorehubRevisions {
    async fn branch_head(&self, repository: String, branch: String) -> Result<BranchHead, Error> {
        let repository = repository_id(&repository)?;
        let branch = branch_id(&branch)?;
        let found = match self.lore()?.branch_get(&repository, &branch).await {
            Ok(Some(found)) => found,
            Ok(None) => return Err(Error::not_found(UNKNOWN_BRANCH)),
            Err(e) => return Err(Error::unavailable(format!("{e:#}"))),
        };
        // loreserver answers a branch no revision was pushed to with an all-zero `latest`; any other
        // `latest` that is not a signature, an empty one included, is not one loreserver answers.
        match Signature::try_from(found.head.as_slice()) {
            Ok(NONE) => Err(Error::not_found(NO_HEAD)),
            Ok(head) => Ok(BranchHead {
                name: found.name,
                head: to_hex(&head),
            }),
            Err(_) => Err(Error::internal(format!(
                "lorehub: loreserver answered a {}-byte head for branch {}",
                found.head.len(),
                to_hex(&branch)
            ))),
        }
    }

    async fn merged_heads(
        &self,
        repository: String,
        head: String,
        stop_at: String,
        candidates: Vec<String>,
    ) -> Result<MergedHeads, Error> {
        let repository = repository_id(&repository)?;
        let head = revision("head", &head)?;
        let stop_at = revision("stop_at", &stop_at)?;
        if candidates.len() > MAX_CANDIDATES {
            return Err(Error::invalid(format!("lorehub: at most {MAX_CANDIDATES} candidates")));
        }
        let wanted = candidates
            .iter()
            .map(|candidate| revision("a candidate", candidate))
            .collect::<Result<Vec<_>, _>>()?;
        let budget = if stop_at == NONE && wanted.len() == 1 {
            Budget::per_history()
        } else {
            Budget::per_request()
        };
        let (reached, truncated) = ancestry::merged(self.lore()?, &repository, head, stop_at, &wanted, budget).await?;
        let mut merged = Vec::new();
        let mut matches = Vec::new();
        for (candidate, merge_revision) in candidates.into_iter().zip(reached) {
            if let Some(merge_revision) = merge_revision {
                matches.push(MergedMatch {
                    source_head: candidate.clone(),
                    merge_revision: to_hex(&merge_revision),
                });
                merged.push(candidate);
            }
        }
        Ok(MergedHeads {
            merged,
            matches,
            truncated,
        })
    }

    async fn default_branch(&self, repository: String) -> Result<Option<DefaultBranch>, Error> {
        let repository = repository_id(&repository)?;
        let (id, name) = match self.lore()?.default_branch(&repository).await {
            Ok(Some(found)) => found,
            Ok(None) => return Ok(None),
            Err(e) => return Err(Error::unavailable(format!("{e:#}"))),
        };
        if id.is_empty() || id.iter().all(|byte| *byte == 0) {
            return Ok(None);
        }
        match <[u8; 16]>::try_from(id.as_slice()) {
            Ok(branch) => Ok(Some(DefaultBranch {
                branch: to_hex(&branch),
                name,
            })),
            Err(_) => Err(Error::internal(format!(
                "lorehub: loreserver answered a {}-byte default branch id for repository {}",
                id.len(),
                to_hex(&repository)
            ))),
        }
    }

    async fn public_read(&self, repository: String) -> Result<bool, Error> {
        let id = repository_id(&repository)?;
        let access = self.access()?;
        let caller = anonymous(access.public_client.as_ref());
        reads_granted(&access.store, &*access.query, caller, &id, repository).await
    }

    async fn others_may_review(&self, repository: String, user: String) -> Result<bool, Error> {
        let id = repository_id(&repository)?;
        if user.is_empty() || user.len() > MAX_USER_ID_BYTES {
            return Err(Error::invalid(MALFORMED_USER));
        }
        let access = self.access()?;
        if !access.granted(&id).await? {
            return Err(Error::not_found(UNKNOWN_REPOSITORY));
        }
        other_reviewers::others_may_review(&*access.query, &repository, &user).await
    }

    async fn touched_patterns(
        &self,
        repository: String,
        target_head: String,
        source_head: String,
        patterns: Vec<String>,
    ) -> Result<TouchedPatterns, Error> {
        let repository = repository_id(&repository)?;
        let target = revision("target_head", &target_head)?;
        let source = revision("source_head", &source_head)?;
        if target == NONE || source == NONE {
            return Err(Error::invalid("lorehub: a head is all zero, no revision"));
        }
        let until = tokio::time::Instant::now() + touched::DIFF_DEADLINE;
        let compiled = touched::compile(&patterns)?;
        let asked = (&compiled, patterns.len());
        let patterns = touched::touched(self.lore()?, &repository, (&target, &source), asked, until).await?;
        Ok(TouchedPatterns { patterns })
    }

    async fn archive_branch(
        &self,
        repository: String,
        branch: String,
        expected_head: String,
    ) -> Result<ArchiveOutcome, Error> {
        let repository = repository_id(&repository)?;
        let branch = branch_id(&branch)?;
        let expected = revision("expected_head", &expected_head)?;
        if expected == NONE {
            return Err(Error::invalid("lorehub: expected_head is all zero, no revision"));
        }
        let lore = self.lore()?;
        // An unregistered repository has no holders left to ask for the archive.
        if !self.access()?.granted(&repository).await? {
            return Ok(ArchiveOutcome::Refused(ArchiveRefusal::UnknownBranch));
        }
        archive::archive(lore, &repository, &branch, expected).await
    }
}
