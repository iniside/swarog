//! The unreachable lorehub the conformance probes run beside.

use async_trait::async_trait;
use lorehubapi::{ArchiveOutcome, BranchHead, DefaultBranch, MergedHeads, Revisions, TouchedPatterns};
use opsapi::Error;

/// A lorehub that answers every call Unavailable, as an unreachable lorehub-svc does.
pub(crate) struct DownRevisions;

#[async_trait]
impl Revisions for DownRevisions {
    async fn branch_head(&self, _: String, _: String) -> Result<BranchHead, Error> {
        Err(Error::unavailable("conformance: lorehub down"))
    }

    async fn merged_heads(&self, _: String, _: String, _: String, _: Vec<String>) -> Result<MergedHeads, Error> {
        Err(Error::unavailable("conformance: lorehub down"))
    }

    async fn default_branch(&self, _: String) -> Result<Option<DefaultBranch>, Error> {
        Err(Error::unavailable("conformance: lorehub down"))
    }

    async fn public_read(&self, _: String) -> Result<bool, Error> {
        Err(Error::unavailable("conformance: lorehub down"))
    }

    async fn others_may_review(&self, _: String, _: String) -> Result<bool, Error> {
        Err(Error::unavailable("conformance: lorehub down"))
    }

    async fn touched_patterns(
        &self,
        _: String,
        _: String,
        _: String,
        _: Vec<String>,
    ) -> Result<TouchedPatterns, Error> {
        Err(Error::unavailable("conformance: lorehub down"))
    }

    async fn archive_branch(&self, _: String, _: String, _: String) -> Result<ArchiveOutcome, Error> {
        Err(Error::unavailable("conformance: lorehub down"))
    }
}
