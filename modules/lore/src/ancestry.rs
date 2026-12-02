//! The ancestry walk behind `loreapi::Revisions::merged_heads`, over loreserver's `RevisionList`.
//!
//! Lore has no ancestry call: `RevisionList` anchored at a revision answers a page holding that
//! revision and its first-parent history, and may hold newer revisions too. The walk follows
//! parent links from the anchor's own item only, so a revision on the page but off the chain is
//! never tested. From `head` it follows `parent[0]`; a candidate is reached when it is a walked
//! revision or either parent of one. A revision with a `parent[1]` gets up to [`MERGE_HOPS`] hops
//! along `parent[1]`, each hopped revision and both its parents tested: a server fast-forward merge
//! wraps the pushed revision, so the source head sits one hop further, and either may have its
//! parents reversed. The walk ends at the first revision, at a revision that is `stop_at` or has it
//! as a parent, or after [`MAX_WALK`] revisions, answering truncated.
//!
//! Every state used is decoded fail-closed ([`parents`]): a state that does not check out is
//! Internal naming its revision, never a walk that misses a candidate.

use std::collections::HashMap;

use opsapi::Error;

use crate::client::{LoreClient, Revision};
use crate::service::to_hex;
use crate::store::RepositoryId;

/// The first-parent revisions one walk reads before it answers truncated.
pub(crate) const MAX_WALK: usize = 500;

/// The `parent[1]` hops taken from each revision that has one.
pub(crate) const MERGE_HOPS: usize = 2;

/// A revision's signature, `blake3` of its state.
pub(crate) type Signature = [u8; 32];

/// No revision: the parent of a first revision, the `parent[1]` of a revision that merged nothing.
pub(crate) const NONE: Signature = [0; 32];

/// Lore's `StateData` (`lore-revision/src/state.rs`), little-endian: its size, its magic and the
/// format versions (`StateFormat`) this decoder reads. `parent[0]` and `parent[1]` follow the
/// 32-byte header.
pub(crate) const STATE_SIZE: usize = 320;
pub(crate) const STATE_MAGIC: u32 = 0xD37A_208E;
pub(crate) const STATE_FORMATS: [u32; 2] = [1, 2];
pub(crate) const PARENTS_AT: usize = 32;

/// The parents of `signature` from its `state`, accepted only when the state is Lore's size,
/// carries its magic and a known format, and hashes to `signature`.
pub(crate) fn parents(signature: &Signature, state: &[u8]) -> Result<[Signature; 2], Error> {
    let refuse = |why: String| Error::internal(format!("lore: revision {}: {why}", to_hex(signature)));
    if state.len() != STATE_SIZE {
        return Err(refuse(format!("its state is {} bytes, not {STATE_SIZE}", state.len())));
    }
    let word = |at: usize| u32::from_le_bytes(state[at..at + 4].try_into().expect("four bytes"));
    if word(0) != STATE_MAGIC {
        return Err(refuse(format!("its state magic is {:#010x}, not Lore's", word(0))));
    }
    if !STATE_FORMATS.contains(&word(4)) {
        return Err(refuse(format!("its state format {} is not one this walk reads", word(4))));
    }
    if blake3::hash(state).as_bytes() != signature {
        return Err(refuse("its state does not hash to its signature".into()));
    }
    let mut parents = [NONE; 2];
    for (i, parent) in parents.iter_mut().enumerate() {
        let at = PARENTS_AT + 32 * i;
        parent.copy_from_slice(&state[at..at + 32]);
    }
    Ok(parents)
}

/// Which `candidates` the history from `head` holds, by index, and whether the walk stopped at
/// [`MAX_WALK`]. `stop_at` [`NONE`] walks to the first revision; `head` [`NONE`] holds nothing.
pub(crate) async fn merged(
    lore: &LoreClient,
    repository: &RepositoryId,
    head: Signature,
    stop_at: Signature,
    candidates: &[Signature],
) -> Result<(Vec<bool>, bool), Error> {
    let mut reached = vec![false; candidates.len()];
    if head == NONE {
        return Ok((reached, false));
    }
    let mut pages = Pages { lore, repository, states: HashMap::new() };
    let mut current = head;
    for _ in 0..MAX_WALK {
        let [first, merged] = pages.parents(&current, true).await?;
        mark(&mut reached, candidates, [current, first, merged]);
        let stops = stop_at != NONE && (current == stop_at || first == stop_at || merged == stop_at);
        // The other side of a merge, unless it is the stop: what `stop_at` holds was tested before.
        if merged != NONE && merged != stop_at && current != stop_at {
            let mut hop = merged;
            for _ in 0..MERGE_HOPS {
                let [hop_first, hop_merged] = pages.parents(&hop, false).await?;
                mark(&mut reached, candidates, [hop, hop_first, hop_merged]);
                if hop_merged == NONE {
                    break;
                }
                hop = hop_merged;
            }
        }
        if stops || first == NONE {
            return Ok((reached, false));
        }
        current = first;
    }
    Ok((reached, true))
}

/// Marks the candidates among `revisions`; [`NONE`] is never one.
fn mark(reached: &mut [bool], candidates: &[Signature], revisions: [Signature; 3]) {
    for (reached, candidate) in reached.iter_mut().zip(candidates) {
        if *candidate != NONE && revisions.contains(candidate) {
            *reached = true;
        }
    }
}

/// The states the walk has read, by signature.
struct Pages<'a> {
    lore: &'a LoreClient,
    repository: &'a RepositoryId,
    states: HashMap<Signature, Vec<u8>>,
}

impl Pages<'_> {
    /// The parents of `signature`, read from a page anchored at it unless an earlier page held
    /// it. A first-parent page (`keep`) is kept whole, since the walk goes on down it; a hop's
    /// page keeps only its anchor, bounding what one walk holds.
    async fn parents(&mut self, signature: &Signature, keep: bool) -> Result<[Signature; 2], Error> {
        if !self.states.contains_key(signature) {
            let page = self
                .lore
                .revision_list(self.repository, signature)
                .await
                .map_err(|e| Error::unavailable(format!("{e:#}")))?
                .ok_or_else(|| Error::internal(format!("lore: loreserver knows no revision {}", to_hex(signature))))?;
            for Revision { signature: listed, state } in page {
                let Ok(listed) = Signature::try_from(listed.as_slice()) else { continue };
                if keep || listed == *signature {
                    self.states.entry(listed).or_insert(state);
                }
            }
        }
        let state = self.states.get(signature).ok_or_else(|| {
            Error::internal(format!(
                "lore: loreserver's RevisionList page anchored at {} lacks that revision",
                to_hex(signature)
            ))
        })?;
        parents(signature, state)
    }
}
