//! The ancestry walk behind `lorehubapi::Revisions::merged_heads`, over loreserver's `RevisionList`.
//!
//! Lore has no ancestry call: `RevisionList` anchored at a revision answers a page holding that
//! revision and its first-parent history, and may hold newer revisions too. The walk runs in two
//! phases under the same [`Budget`]: first along `head`'s `parent[0]` line down to `below`
//! (recording fast-forward candidates as their own merge revision and collecting merge edges), then
//! breadth-first over each collected `parent[1]` side-branch in oldest-merge-first order while
//! skipping commits already seen. A revision is reached only through parent links from `head`; a
//! page's other items are kept by signature and used only once a link reaches them, each state
//! hash-checked first.
//!
//! `stop_at` and its first-parent history as far as the walk's pages hold it are reached but not
//! walked: they were in the branch before, and without this a side branch forked below `stop_at`
//! would lead the walk down the old history to the first revision. The walk ends when every
//! candidate is reached, when nothing is left to walk, or when the request's [`Budget`] of revisions
//! or calls is spent, answering truncated. A walk that runs past the budget's deadline is
//! Unavailable, so the caller retries it rather than reading a slow loreserver as a size limit.
//!
//! A walk for one candidate with no `stop_at` ("does this history hold it?") goes by Lore's revision numbers
//! instead: a commit gets a number above both its parents' (`lore-revision/src/commit.rs`), so nothing numbered at
//! or below the candidate has it in its history, and the walk reads only what is newer than the candidate.
//!
//! Every state used is decoded fail-closed ([`parents`]): a state that does not check out is
//! Internal naming its revision, never a walk that misses a candidate.
//!
//! [`first_parent_line`] is the second walk, over the same pages and checks: the revisions a push
//! put on a branch, following only `parent[0]` from the new head down to the old one. It never
//! fails: whatever stops it early (a spent budget, its `max`, a slow or failing loreserver, a state
//! that does not check out) answers what it read and truncated, so a push event never waits on it.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Duration;

use opsapi::{Error, Status};
use tokio::time::Instant;

use crate::client::{LoreClient, Revision};
use crate::service::to_hex;
use crate::store::RepositoryId;

/// The revisions one request walks before it answers truncated.
pub(crate) const MAX_WALK: usize = 500;

/// The `RevisionList` calls one request makes before it answers truncated. A page holds up to 100
/// first-parent revisions, so a straight history of [`MAX_WALK`] costs 5 calls and each merged side
/// no earlier page held costs one more: 32 covers a push merging some 25 branches at once, and
/// keeps one request to 32 sequential calls rather than one per revision.
pub(crate) const MAX_CALLS: usize = 32;

/// The revisions and calls of a walk for one candidate with no `stop_at`. It reads what is newer than the
/// candidate and nothing else, and its caller decides by the answer whether something happened, so it gets room for
/// a target some 300 merges further on.
pub(crate) const MAX_HISTORY_WALK: usize = 5_000;
pub(crate) const MAX_HISTORY_CALLS: usize = 320;

/// One request's time. Each call has `READ_DEADLINE` (10 s) of its own, so [`MAX_CALLS`] alone
/// would let a slow loreserver hold the caller (review's merge-check worker) for minutes; 30 s is
/// three slow calls, after which the walk is Unavailable and finds nothing.
pub(crate) const WALK_DEADLINE: Duration = Duration::from_secs(30);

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
/// `StateData.revision_number`.
const NUMBER_AT: usize = 24;

/// What one request may spend; spending its revisions or calls answers truncated, passing its
/// deadline is Unavailable to [`merged`] and truncated to [`first_parent_line`], which takes it by
/// `&mut` and leaves in it what is left, so several walks share one.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Budget {
    /// Revisions walked.
    pub(crate) revisions: usize,
    /// `RevisionList` calls made.
    pub(crate) calls: usize,
    /// When an unanswered call is given up.
    pub(crate) deadline: Instant,
}

impl Budget {
    /// [`MAX_WALK`], [`MAX_CALLS`] and [`WALK_DEADLINE`] from now.
    pub(crate) fn per_request() -> Budget {
        Budget {
            revisions: MAX_WALK,
            calls: MAX_CALLS,
            deadline: Instant::now() + WALK_DEADLINE,
        }
    }

    /// [`MAX_HISTORY_WALK`], [`MAX_HISTORY_CALLS`] and [`WALK_DEADLINE`] from now.
    pub(crate) fn per_history() -> Budget {
        Budget {
            revisions: MAX_HISTORY_WALK,
            calls: MAX_HISTORY_CALLS,
            ..Budget::per_request()
        }
    }
}

/// The parents of `signature` from its `state`, accepted only when the state is Lore's size,
/// carries its magic and a known format, and hashes to `signature`.
pub(crate) fn parents(signature: &Signature, state: &[u8]) -> Result<[Signature; 2], Error> {
    let refuse = |why: String| Error::internal(format!("lorehub: revision {}: {why}", to_hex(signature)));
    if state.len() != STATE_SIZE {
        return Err(refuse(format!("its state is {} bytes, not {STATE_SIZE}", state.len())));
    }
    let word = |at: usize| u32::from_le_bytes(state[at..at + 4].try_into().expect("four bytes"));
    if word(0) != STATE_MAGIC {
        return Err(refuse(format!("its state magic is {:#010x}, not Lore's", word(0))));
    }
    if !STATE_FORMATS.contains(&word(4)) {
        return Err(refuse(format!(
            "its state format {} is not one this walk reads",
            word(4)
        )));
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

/// Which `candidates` the history from `head` holds, by index (holding the merge commit on `head`'s
/// first-parent line, or the candidate itself when on that line), and whether `budget`'s revisions
/// or calls ran out first; past its deadline the walk is Unavailable. `stop_at` [`NONE`] walks to
/// the first revision; `head` [`NONE`] holds nothing.
pub(crate) async fn merged(
    lore: &LoreClient,
    repository: &RepositoryId,
    head: Signature,
    stop_at: Signature,
    candidates: &[Signature],
    budget: Budget,
) -> Result<(Vec<Option<Signature>>, bool), Error> {
    let mut reached = vec![None; candidates.len()];
    if head == NONE {
        return Ok((reached, false));
    }
    let mut pages = Pages::new(lore, repository, budget);
    let mut below = HashSet::new();
    if stop_at != NONE {
        below.insert(stop_at);
        // `head`'s page first: it usually holds `stop_at` too, which then costs no call.
        if head != stop_at && (pages.parents(&head).await?.is_none() || !pages.history(stop_at, &mut below).await?) {
            mark(&mut reached, candidates, head, head);
            return Ok((reached, true));
        }
    }
    // The number at or below which a revision cannot have the candidate in its history.
    let mut floor = None;
    if let (NONE, [candidate]) = (stop_at, candidates) {
        // `head`'s page first: it may hold the candidate too.
        if *candidate != NONE && *candidate != head {
            if pages.parents(&head).await?.is_none() {
                return Ok((reached, true));
            }
            floor = match pages.parents(candidate).await {
                Ok(Some(_)) => pages.numbers.get(candidate).copied(),
                Ok(None) => return Ok((reached, true)),
                // A candidate that does not read has no number: the whole history is walked for it.
                Err(e) if e.status == Status::Internal => None,
                Err(e) => return Err(e),
            };
        }
    }
    let mut seen = HashMap::from([(head, None)]);
    let mut merges = Vec::new();
    let mut walked = 0usize;
    let mut current = head;
    loop {
        mark(&mut reached, candidates, current, current);
        if reached.iter().all(Option::is_some) {
            return Ok((reached, false));
        }
        if below.contains(&current) {
            break;
        }
        if walked == pages.budget.revisions {
            return Ok((reached, true));
        }
        walked += 1;
        let Some([first, second]) = pages.parents(&current).await? else {
            return Ok((reached, true));
        };
        if pages.at_or_below(&current, floor) {
            break;
        }
        if second != NONE {
            merges.push((current, second));
        }
        if first == NONE || seen.contains_key(&first) {
            break;
        }
        seen.insert(first, None);
        current = first;
    }
    for (merge_commit, branch_head) in merges.into_iter().rev() {
        if seen.contains_key(&branch_head) {
            continue;
        }
        seen.insert(branch_head, Some(merge_commit));
        let mut queue = VecDeque::from([branch_head]);
        while let Some(revision) = queue.pop_front() {
            mark(&mut reached, candidates, revision, merge_commit);
            if reached.iter().all(Option::is_some) {
                return Ok((reached, false));
            }
            if below.contains(&revision) {
                continue;
            }
            if walked == pages.budget.revisions {
                return Ok((reached, true));
            }
            walked += 1;
            let Some(parents) = pages.parents(&revision).await? else {
                return Ok((reached, true));
            };
            if pages.at_or_below(&revision, floor) {
                continue;
            }
            for parent in parents {
                if parent != NONE && !seen.contains_key(&parent) {
                    seen.insert(parent, Some(merge_commit));
                    queue.push_back(parent);
                }
            }
        }
    }
    Ok((reached, false))
}

/// The revisions on `head`'s first-parent line, newest first: `head`, its `parent[0]`, that
/// revision's `parent[0]` and so on, ending before `stop_at` or after the first revision; a
/// `parent[1]` is never followed, and a page's other items are used only once such a link reaches
/// them. `true` beside them when the line went on past what was read: `max` revisions read,
/// `budget`'s revisions or calls spent, its deadline passed, or a read or a state that failed
/// (logged). A `stop_at` other than [`NONE`] that the line never meets is `true` too, even at the
/// first revision: the line then is not the revisions above `stop_at` (a rewind or a force-push
/// moved it off the line). What the walk spent is taken off `budget`.
pub(crate) async fn first_parent_line(
    lore: &LoreClient,
    repository: &RepositoryId,
    head: Signature,
    stop_at: Signature,
    max: usize,
    budget: &mut Budget,
) -> (Vec<Revision>, bool) {
    let mut line = Vec::new();
    let mut pages = Pages::new(lore, repository, *budget);
    pages.keep = true;
    let mut next = head;
    let truncated = loop {
        if next == stop_at {
            break false;
        }
        if next == NONE {
            break stop_at != NONE;
        }
        if line.len() == max || line.len() == pages.budget.revisions {
            break true;
        }
        match pages.parents(&next).await {
            Ok(Some([first, _])) => {
                line.push(
                    pages
                        .revisions
                        .remove(&next)
                        .expect("a revision whose parents checked out is kept"),
                );
                next = first;
            }
            Ok(None) => break true,
            Err(e) => {
                tracing::warn!(repository = %to_hex(repository), "lorehub: a first-parent line stops short: {}", e.msg);
                break true;
            }
        }
    };
    budget.revisions -= line.len();
    budget.calls -= pages.calls;
    (line, truncated)
}

/// Marks `revision` if it is a candidate; [`NONE`] is never one.
fn mark(reached: &mut [Option<Signature>], candidates: &[Signature], revision: Signature, merge_revision: Signature) {
    for (reached, candidate) in reached.iter_mut().zip(candidates) {
        if *candidate != NONE && *candidate == revision && reached.is_none() {
            *reached = Some(merge_revision);
        }
    }
}

/// The states one request has read, by signature, and the budget it reads them under.
struct Pages<'a> {
    lore: &'a LoreClient,
    repository: &'a RepositoryId,
    budget: Budget,
    calls: usize,
    /// Page items not yet used, unchecked.
    states: HashMap<Signature, Revision>,
    /// The parents of each state that checked out.
    verified: HashMap<Signature, [Signature; 2]>,
    /// The revision number of each state that checked out.
    numbers: HashMap<Signature, u64>,
    /// Each revision whose state checked out, until a walk takes it; kept only when `keep`.
    revisions: HashMap<Signature, Revision>,
    /// Whether the walk takes the revisions it checks; `merged` keeps none.
    keep: bool,
}

impl<'a> Pages<'a> {
    fn new(lore: &'a LoreClient, repository: &'a RepositoryId, budget: Budget) -> Pages<'a> {
        Pages {
            lore,
            repository,
            budget,
            calls: 0,
            states: HashMap::new(),
            verified: HashMap::new(),
            numbers: HashMap::new(),
            revisions: HashMap::new(),
            keep: false,
        }
    }

    /// The parents of `signature`, read from a page anchored at it unless an earlier page held it;
    /// `None` once the budget's calls are spent; Unavailable once its deadline passes.
    async fn parents(&mut self, signature: &Signature) -> Result<Option<[Signature; 2]>, Error> {
        if let Some(parents) = self.verified.get(signature) {
            return Ok(Some(*parents));
        }
        if !self.states.contains_key(signature) {
            if self.calls == self.budget.calls {
                return Ok(None);
            }
            self.calls += 1;
            let read = self.lore.revision_list(self.repository, signature);
            let Ok(page) = tokio::time::timeout_at(self.budget.deadline, read).await else {
                return Err(Error::unavailable("lorehub: the ancestry walk ran past its deadline"));
            };
            let page = page.map_err(|e| Error::unavailable(format!("{e:#}")))?.ok_or_else(|| {
                Error::internal(format!("lorehub: loreserver knows no revision {}", to_hex(signature)))
            })?;
            for revision in page {
                let Ok(listed) = Signature::try_from(revision.signature.as_slice()) else {
                    continue;
                };
                if !self.verified.contains_key(&listed) {
                    self.states.entry(listed).or_insert(revision);
                }
            }
        }
        let revision = self.states.remove(signature).ok_or_else(|| {
            Error::internal(format!(
                "lorehub: loreserver's RevisionList page anchored at {} lacks that revision",
                to_hex(signature)
            ))
        })?;
        let parents = parents(signature, &revision.state)?;
        self.verified.insert(*signature, parents);
        let number = revision.state[NUMBER_AT..NUMBER_AT + 8]
            .try_into()
            .expect("eight bytes");
        self.numbers.insert(*signature, u64::from_le_bytes(number));
        if self.keep {
            self.revisions.insert(*signature, revision);
        }
        Ok(Some(parents))
    }

    /// Whether the read `revision` is numbered at or below `floor`; never without one.
    fn at_or_below(&self, revision: &Signature, floor: Option<u64>) -> bool {
        floor.is_some_and(|floor| self.numbers.get(revision).is_some_and(|number| *number <= floor))
    }

    /// Adds `stop_at` and its first-parent history to `below`, as far as the pages read so far
    /// (and `stop_at`'s own, if none held it) hold it; `false` once the budget's calls are spent.
    async fn history(&mut self, stop_at: Signature, below: &mut HashSet<Signature>) -> Result<bool, Error> {
        let Some([mut first, _]) = self.parents(&stop_at).await? else {
            return Ok(false);
        };
        while first != NONE
            && below.insert(first)
            && (self.verified.contains_key(&first) || self.states.contains_key(&first))
        {
            let Some([next, _]) = self.parents(&first).await? else {
                return Ok(false);
            };
            first = next;
        }
        Ok(true)
    }
}
