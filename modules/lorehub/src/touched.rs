//! Which path patterns a merge touches, for `lorehubapi::Revisions::touched_patterns`, over loreserver's
//! `RevisionDiff`.
//!
//! The diff from the target head to the source head is what the merge changes only while the target
//! has not moved. Once both sides moved it is a 3-way diff that leaves out what the source alone
//! changed, and its header names the merge base; the header is then all that is read of it and the
//! diff from that base to the source is the answer. Revision numbers decide nothing: a rewritten
//! branch can hold a source numbered below its target.
//!
//! Patterns are matched while the stream is read, so no list of paths is kept. The stream is read to
//! its end or the call fails, and whatever lorehub cannot read in it is an error too: a short answer
//! would say that nobody needs to approve. The time spent matching is bounded by the same deadline as
//! the time spent waiting: a folder's question can take milliseconds, so the reading hands the
//! thread back at least every [`SLICE`], which is when the deadline is looked at.

use std::collections::HashSet;
use std::time::Duration;

use lore_wire::lore::thin_client::v1::revision_diff_response::Payload;
use lore_wire::lore::thin_client::v1::{Action, DiffChange, NodeType, RevisionDiffResponse};
use lorehubapi::PatternTouch;
use opsapi::Error;
use pathpatterns::{Case, Patterns};
use tokio::time::Instant;
use tonic::{Code, Streaming};

use crate::ancestry::Signature;
use crate::client::{answered, Answered, LoreClient};
use crate::store::RepositoryId;

/// Both diffs of one call together, the token included. Below the 60 s review waits for a lorehub
/// call, so the caller hears why the read failed.
pub(crate) const DIFF_DEADLINE: Duration = Duration::from_secs(45);

/// How long matching may hold the thread.
const SLICE: Duration = Duration::from_millis(10);

const _: () = assert!(lorehubapi::MAX_PATH_PATTERN_BYTES == pathpatterns::MAX_PATTERN_BYTES);

/// The patterns of one call, compiled; none, too many or one that is no pattern is Invalid.
pub(crate) fn compile(patterns: &[String]) -> Result<Patterns, Error> {
    let most = lorehubapi::MAX_PATH_PATTERNS;
    if patterns.is_empty() || patterns.len() > most {
        return Err(Error::invalid(format!("lorehub: 1 to {most} patterns")));
    }
    for (index, pattern) in patterns.iter().enumerate() {
        pathpatterns::check_syntax(pattern)
            .map_err(|e| Error::invalid(format!("lorehub: pattern {index} is refused: {e}")))?;
    }
    Patterns::compile(patterns, Case::Insensitive)
        .map_err(|e| Error::invalid(format!("lorehub: pattern {} does not compile: {}", e.index, e.source)))
}

/// What a merge of `source` into `target` touches of `patterns`, `count` of them, by `until`.
pub(crate) async fn touched(
    lore: &LoreClient,
    repository: &RepositoryId,
    (target, source): (&Signature, &Signature),
    (patterns, count): (&Patterns, usize),
    until: Instant,
) -> Result<Vec<PatternTouch>, Error> {
    let read = async {
        let mut diff = Diff::open(lore, repository, target, source, until).await?;
        if let Some(base) = diff.base.take() {
            // Dropping the 3-way stream cancels it, so its size limit is never met.
            drop(diff);
            diff = Diff::open(lore, repository, &base, source, until).await?;
            if diff.base.is_some() {
                return Err(unreadable("the diff from the merge base names a merge base of its own"));
            }
        }
        let mut touches = Touches::new(patterns, count);
        diff.read_into(&mut touches).await?;
        Ok(touches.found)
    };
    tokio::time::timeout_at(until, read)
        .await
        .unwrap_or_else(|_| Err(Error::unavailable("lorehub: RevisionDiff past its deadline")))
}

fn unreadable(what: &str) -> Error {
    Error::internal(format!("lorehub: RevisionDiff: {what}"))
}

/// A revision loreserver does not know is Internal: NotFound is how a caller sees a lorehub
/// without this method.
fn failed(e: anyhow::Error) -> Error {
    match e.downcast_ref::<Answered>() {
        Some(answer) if answer.code == Code::NotFound => Error::internal(format!("{e:#}")),
        _ => Error::unavailable(format!("{e:#}")),
    }
}

/// An open `RevisionDiff` stream whose header was read.
struct Diff {
    stream: Streaming<RevisionDiffResponse>,
    /// The merge base, when both revisions moved since it.
    base: Option<Signature>,
}

impl Diff {
    async fn open(
        lore: &LoreClient,
        repository: &RepositoryId,
        from: &Signature,
        to: &Signature,
        until: Instant,
    ) -> Result<Diff, Error> {
        let left = until.saturating_duration_since(Instant::now());
        let mut stream = lore.revision_diff(repository, from, to, left).await.map_err(failed)?;
        let Some(Payload::Header(header)) = next(&mut stream).await? else {
            return Err(unreadable("the stream does not start with its header"));
        };
        let base = match header.signature_base {
            None => None,
            Some(base) => Some(
                Signature::try_from(base.as_ref())
                    .map_err(|_| unreadable(&format!("the merge base is {} bytes", base.len())))?,
            ),
        };
        Ok(Diff { stream, base })
    }

    async fn read_into(mut self, touches: &mut Touches<'_>) -> Result<(), Error> {
        let mut slice = std::time::Instant::now();
        while let Some(payload) = next(&mut self.stream).await? {
            match payload {
                Payload::Change(change) => touches.change(&change)?,
                // It only names a linked repository's index.
                Payload::Partition(_) => {}
                Payload::Conflict(_) => return Err(unreadable("a conflict in a diff with no merge base")),
                Payload::Header(_) => return Err(unreadable("a second header")),
            }
            if slice.elapsed() >= SLICE {
                tokio::task::yield_now().await;
                slice = std::time::Instant::now();
            }
        }
        Ok(())
    }
}

/// The next message, `None` only once loreserver ended the stream with `OK`.
async fn next(stream: &mut Streaming<RevisionDiffResponse>) -> Result<Option<Payload>, Error> {
    let message = stream
        .message()
        .await
        .map_err(|status| failed(answered("RevisionDiff", &status).into()))?;
    match message {
        None => Ok(None),
        Some(RevisionDiffResponse { payload: None }) => Err(unreadable("a message of a kind lorehub does not know")),
        Some(RevisionDiffResponse { payload }) => Ok(payload),
    }
}

/// What the changes read so far touch.
struct Touches<'a> {
    patterns: &'a Patterns,
    found: Vec<PatternTouch>,
    /// The mount paths of the links seen, deleted ones left out: an own folder may stand there now.
    mounts: HashSet<String>,
    /// Every mount path seen, deleted ones and those a link moved from included.
    links: HashSet<String>,
}

impl<'a> Touches<'a> {
    fn new(patterns: &'a Patterns, count: usize) -> Touches<'a> {
        Touches {
            patterns,
            found: vec![PatternTouch::default(); count],
            mounts: HashSet::new(),
            links: HashSet::new(),
        }
    }

    fn change(&mut self, change: &DiffChange) -> Result<(), Error> {
        // Ahead of every skip: what lorehub does not know could change more than the path it names.
        let action = Action::try_from(change.action).map_err(|_| unreadable("a change of an unknown action"))?;
        let node = NodeType::try_from(change.node_type).map_err(|_| unreadable("a change of an unknown node type"))?;
        let link = node == NodeType::Link;
        let sourceless = action == Action::Move && change.path_from.is_empty();
        if link {
            // A mount carries the linked repository's index, as what lies below it does.
            let deleted = action == Action::Delete;
            let around = if deleted { &self.links } else { &self.mounts };
            if below(around, &change.path) {
                return Ok(());
            }
        } else if change.link_repository_index != 0 {
            return Ok(());
        }
        // loreserver leaves out the delete of an old path it cannot name.
        if sourceless {
            return Err(unreadable("a move without the path it came from"));
        }
        if link {
            if action != Action::Delete {
                self.mounts.insert(change.path.clone());
            }
            // loreserver sends a re-pinned link twice: its pin change and the walk's change.
            let ends = [&change.path, &change.path_from];
            let mut new = false;
            for end in ends.into_iter().filter(|end| !end.is_empty()) {
                new |= self.links.insert(end.clone());
            }
            if !new {
                return Ok(());
            }
        }
        let folder = node == NodeType::Directory;
        if folder && action == Action::Keep {
            return Ok(());
        }
        // What an added folder holds is listed; what a renamed one or a link holds is not.
        let whole = link || (folder && action != Action::Add);
        // A copy leaves the path it was made from as it is.
        let from = (action != Action::Copy && !change.path_from.is_empty()).then_some(&change.path_from);
        let mut hit = vec![false; self.found.len()];
        for path in std::iter::once(&change.path).chain(from) {
            for index in self.patterns.matches(path) {
                self.touch(&mut hit, index, || path.clone());
            }
            if whole {
                for index in self.patterns.may_match_below(path) {
                    self.touch(&mut hit, index, || format!("{path}/"));
                }
            }
        }
        Ok(())
    }

    /// Counts one change once per pattern, however many of its paths match.
    fn touch(&mut self, hit: &mut [bool], index: usize, example: impl FnOnce() -> String) {
        if !std::mem::replace(&mut hit[index], true) {
            let found = &mut self.found[index];
            found.count = found.count.saturating_add(1);
            found.example.get_or_insert_with(example);
        }
    }
}

/// Whether `path` lies below one of `mounts`.
fn below(mounts: &HashSet<String>, path: &str) -> bool {
    path.match_indices('/').any(|(at, _)| mounts.contains(&path[..at]))
}
