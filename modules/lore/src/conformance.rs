//! Minimal factual probes consumed by `tools/conformance`: each answers "does the lore op itself
//! reject this id at this many bytes (or this many candidates)?".
//!
//! Every probe runs the `loreapi::Revisions` op on a `LoreRevisions` that has no loreserver
//! configured. Only the field under test varies and every other input is valid, so within the
//! cap the op passes its checks and answers Unavailable from the missing loreserver; past it
//! `Invalid` can come only from that field's own check. Deleting the check sends the long value
//! on to the loreserver call too, and the case goes red.

use std::future::Future;

use loreapi::Revisions;
use opsapi::Error;

use crate::revisions::LoreRevisions;

/// A repository or branch id: 16 bytes in lowercase hex.
#[doc(hidden)]
pub const ID_HEX_BYTES: usize = 32;
/// A revision signature: 32 bytes in lowercase hex.
#[doc(hidden)]
pub const REVISION_HEX_BYTES: usize = 64;
/// The most candidates one `merged_heads` call takes.
#[doc(hidden)]
pub const MAX_CANDIDATES: usize = loreapi::MAX_CANDIDATES;

/// `len` hex digits.
fn hex(len: usize) -> String {
    "a".repeat(len)
}

fn id() -> String {
    hex(ID_HEX_BYTES)
}

fn revision() -> String {
    hex(REVISION_HEX_BYTES)
}

#[doc(hidden)]
pub fn conformance_branch_head_repository_rejected(len: usize) -> bool {
    rejected(|r| async move { r.branch_head(hex(len), id()).await })
}

#[doc(hidden)]
pub fn conformance_branch_head_branch_rejected(len: usize) -> bool {
    rejected(|r| async move { r.branch_head(id(), hex(len)).await })
}

#[doc(hidden)]
pub fn conformance_merged_heads_repository_rejected(len: usize) -> bool {
    rejected(|r| async move { r.merged_heads(hex(len), revision(), revision(), vec![revision()]).await })
}

#[doc(hidden)]
pub fn conformance_merged_heads_head_rejected(len: usize) -> bool {
    rejected(|r| async move { r.merged_heads(id(), hex(len), revision(), vec![revision()]).await })
}

#[doc(hidden)]
pub fn conformance_merged_heads_stop_at_rejected(len: usize) -> bool {
    rejected(|r| async move { r.merged_heads(id(), revision(), hex(len), vec![revision()]).await })
}

/// One candidate of `len` digits.
#[doc(hidden)]
pub fn conformance_merged_heads_candidate_rejected(len: usize) -> bool {
    rejected(|r| async move { r.merged_heads(id(), revision(), revision(), vec![hex(len)]).await })
}

/// `count` valid candidates.
#[doc(hidden)]
pub fn conformance_merged_heads_candidate_count_rejected(count: usize) -> bool {
    rejected(|r| async move { r.merged_heads(id(), revision(), revision(), vec![revision(); count]).await })
}

/// Runs `op` on a service with no loreserver; true iff it answers `Invalid`.
fn rejected<T, F, Fut>(op: F) -> bool
where
    F: FnOnce(LoreRevisions) -> Fut,
    Fut: Future<Output = Result<T, Error>>,
{
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    matches!(rt.block_on(op(LoreRevisions::default())), Err(e) if e.status == opsapi::Status::Invalid)
}

#[cfg(test)]
#[path = "conformance_tests.rs"]
mod tests;
