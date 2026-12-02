//! `loreapi` — the lore module's PURE, transport-free contract: the wire-only [`Revisions`]
//! capability under the `lore` prefix, which reads a Lore repository's branches and history
//! from loreserver for a trusted peer. `#[rpc]` generates its transport-free surface into the
//! child `revisions_rpc` module; the edge-dependent glue lives in the sibling `lorerpc`.
//!
//! Every id is lowercase hex, as in `loreevents`: a repository and a branch are 32 characters,
//! a revision is its signature. Errors are `opsapi::Error`; a domain NotFound carries a message
//! constant below, so a caller tells it from the edge's unknown-method NotFound by its `msg`.

use async_trait::async_trait;
use opsapi::Error;
use rpc_macro::rpc;
use serde::{Deserialize, Serialize};

/// The authz kind lore declares: a repository is a resource of it, named by its 32-character id.
pub const AUTHZ_KIND: &str = "lore";

/// The action on an [`AUTHZ_KIND`] resource that allows reading the repository.
pub const READ_ACTION: &str = "read";

/// The most candidates one [`Revisions::merged_heads`] call takes; more is Invalid.
pub const MAX_CANDIDATES: usize = 100;

/// loreserver knows no live branch of that id in that repository.
pub const UNKNOWN_BRANCH: &str = "lore: unknown branch";

/// The branch is live but holds no revision yet, so it has no head.
pub const NO_HEAD: &str = "lore: the branch has no revision";

/// A live branch as loreserver answers it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchHead {
    pub name: String,
    /// The signature of the branch's newest revision.
    pub head: String,
}

/// The answer of [`Revisions::merged_heads`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergedHeads {
    /// The candidates the walk reached.
    pub merged: Vec<String>,
    /// The walk spent its revisions or loreserver calls before it reached `stop_at` or the
    /// branch's first revision; `merged` holds what it found until then. Time is not a size
    /// limit: a walk past its deadline is Unavailable.
    pub truncated: bool,
}

/// A Lore repository's branches and history, read from loreserver with lore's service token.
/// Wire-only: no `Identity`, no `#[http]`. Without a configured loreserver every method is
/// Unavailable, and so is a loreserver that cannot be reached or refuses lore's token.
#[rpc(prefix = "lore")]
#[async_trait]
pub trait Revisions: Send + Sync {
    /// The name and head of `branch` in `repository`. A malformed id is Invalid; a branch
    /// loreserver does not know or answers deleted is NotFound [`UNKNOWN_BRANCH`], one with no
    /// revision NotFound [`NO_HEAD`].
    #[retry_safe]
    async fn branch_head(&self, repository: String, branch: String) -> Result<BranchHead, Error>;

    /// Which `candidates` the history from `head` back to `stop_at` contains, as a revision or
    /// as a parent of one, merge parents included. At most [`MAX_CANDIDATES`] candidates. Every
    /// revision is 64 lowercase hex characters; an all-zero `stop_at` walks to the first revision,
    /// an all-zero `head` holds nothing. A revision loreserver does not know, or whose state does
    /// not check out, is Internal naming it, never an answer without that candidate. The walk
    /// ends once every candidate is reached, so a call whose candidates are all `head` reads no
    /// revision and answers them merged. An ancestor of `stop_at` is outside the asked range: it
    /// may be reported (reached through a merge parent) or not. A walk that runs past its deadline
    /// (a slow loreserver) is Unavailable, never a truncated answer.
    #[retry_safe]
    async fn merged_heads(
        &self,
        repository: String,
        head: String,
        stop_at: String,
        candidates: Vec<String>,
    ) -> Result<MergedHeads, Error>;
}

#[cfg(test)]
mod tests {
    use super::*;

    // Callers match on these exact values; a change is a contract break.
    #[test]
    fn contract_constants_are_pinned() {
        assert_eq!(NO_HEAD, "lore: the branch has no revision");
        assert_eq!(UNKNOWN_BRANCH, "lore: unknown branch");
        assert_eq!(MAX_CANDIDATES, 100);
        assert_eq!(AUTHZ_KIND, "lore");
        assert_eq!(READ_ACTION, "read");
    }
}
