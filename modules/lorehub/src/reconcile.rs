//! The bridge's state and its reconcile: what Lore last showed of a repository's branches and
//! locks, in `lorehub.branch_heads` and `lorehub.locks`, and the transaction that diffs a fresh read
//! of Lore against it and emits one durable `lorehubevents` event per difference, each with its
//! `lorehub.events` row (`event_log.rs`). The state is the authority; the events are its diffs.
//! `lorehub.reconciled_repositories` names each repository a reconcile committed for, so a branch
//! is created `seeded` only by the first one, whatever it listed.
//! `lorehub.first_pushes` holds the branches created with no pusher after the repository's first
//! reconcile, until the reconcile that emits their first head change with `first_push` set; a
//! branch's row goes with its `lorehub.branch_heads` row. The
//! repository row's `last_push_at` and `last_push_by` are not the reconcile's: the stream writes
//! them as it hears a push (`streams.rs`). A created or pushed event carries the revisions the
//! change put on the branch, read before the transaction ([`walk`]), and whether the branch is the
//! repository's default.

use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use bus::Bus;
use lorehubevents::{
    BranchCreated, BranchDeleted, BranchPushed, LockChanged, PushedRevision, BRANCH_CREATED, BRANCH_DELETED,
    BRANCH_PUSHED, LOCK_CHANGED, MAX_MESSAGE_BYTES, MAX_PUSHED_REVISIONS,
};
use sqlx::{PgConnection, PgPool};
use tokio::sync::Semaphore;

use crate::ancestry::{Budget, Signature, NONE};
use crate::client::Revision;
use crate::event_log::{record, Row};
use crate::metadata::Meta;
use crate::service::to_hex;
use crate::store::RepositoryId;

/// The deadline of each read of Lore. No pool connection and no row lock is held while it runs.
pub(crate) const READ_DEADLINE: Duration = Duration::from_secs(10);

/// The reconciles one process runs at once, the streams' and the sweep's together: each holds a
/// permit of one shared [`Semaphore`] of this size over its reads of Lore and its transaction.
pub(crate) const CONCURRENT_RECONCILES: usize = 4;

/// The reads of Lore one reconcile makes before it gives up on a repository whose generation
/// another reconcile keeps moving under it.
pub(crate) const TRIES: usize = 3;

/// The revisions one reconcile reads for the events it emits, over all its branches and tries.
pub(crate) const RECONCILE_REVISIONS: usize = 200;

/// The `RevisionList` calls one reconcile makes for the events it emits, over all its tries.
pub(crate) const RECONCILE_CALLS: usize = 16;

/// A live branch as Lore's `BranchList` shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Branch {
    pub(crate) id: Vec<u8>,
    pub(crate) name: String,
    pub(crate) head: Vec<u8>,
    /// The signature of the revision the branch forked from (Lore's `stack[0]`), `None` for a
    /// branch Lore names none for.
    pub(crate) fork_point: Option<Vec<u8>>,
}

/// A held lock as Lore's lock `Query` shows it; `path` is the resource's description and
/// `locked_at` the time Lore took it, in microseconds since the Unix epoch, within years 1 to
/// 9999 (`client::micros`), so it round-trips through `timestamptz` exactly and an unchanged
/// lock compares equal. A changed `locked_at` is a release and a new lock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Lock {
    pub(crate) branch: Vec<u8>,
    pub(crate) hash: Vec<u8>,
    pub(crate) path: String,
    pub(crate) owner: String,
    pub(crate) locked_at: Option<i64>,
}

/// What Lore's stream said of a push: who pushed `revision` to `branch`, and its number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Hint {
    pub(crate) branch: Vec<u8>,
    pub(crate) revision: Vec<u8>,
    pub(crate) pushed_by: String,
    pub(crate) revision_number: u64,
}

/// The reads of one repository in Lore: its current state, and what a push put on a branch.
#[async_trait]
pub(crate) trait LoreReads: Send + Sync {
    /// Every live branch of `repository`.
    async fn branches(&self, repository: &RepositoryId) -> anyhow::Result<Vec<Branch>>;
    /// Every lock held in `repository`.
    async fn locks(&self, repository: &RepositoryId) -> anyhow::Result<Vec<Lock>>;
    /// The revisions on `head`'s first-parent line above `stop_at`, newest first, and whether the
    /// line went on past them ([`crate::ancestry::first_parent_line`]); never fails.
    async fn first_parent_line(
        &self,
        repository: &RepositoryId,
        head: Signature,
        stop_at: Signature,
        max: usize,
        budget: &mut Budget,
    ) -> (Vec<Revision>, bool);
    /// The metadata of each revision metadata blob of `hashes`, in their order, `None` for one
    /// that cannot be read; never fails.
    async fn revision_metadata(&self, repository: &RepositoryId, hashes: &[Vec<u8>]) -> Vec<Option<Meta>>;
    /// The id of `repository`'s default branch, `None` when Lore names none or knows no such
    /// repository.
    async fn default_branch_id(&self, repository: &RepositoryId) -> anyhow::Result<Option<Vec<u8>>>;
}

/// What a reconcile did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reconciled {
    /// The repository is not registered and granted: nothing was read or written.
    Absent,
    /// The state was brought to Lore's and this many events were emitted with it.
    Applied(usize),
}

/// The generation of a repository's granted row; no row is a repository gone or not granted.
const GENERATION: &str = "SELECT generation FROM lorehub.repositories WHERE id = $1 AND granted";

type BranchKey = Vec<u8>;
type LockKey = (Vec<u8>, Vec<u8>);
/// A `lorehub.locks` row: branch, hash, path, owner and `locked_at` in microseconds.
type LockRow = (Vec<u8>, Vec<u8>, String, String, Option<i64>);

/// Reconciles `repository` under a permit of `bound`: reads the generation of its granted row,
/// then Lore with no pool connection held, then in one short transaction bumps the generation
/// from the one it read to a fresh value of `lorehub.repository_generation`, writes the new state
/// and emits one event per difference. A generation that moved means another reconcile committed
/// after this one read the row, possibly from a newer read of Lore, so this one reads Lore again
/// instead of committing an older snapshot: snapshots commit in read order, across processes too.
/// After [`TRIES`] moved generations it fails, for the caller's backoff. A row gone or not granted
/// before a read or when the bump misses is [`Reconciled::Absent`], whichever try it is, so a
/// reconcile whose row an unregister deleted during its read writes nothing and never fails. Any
/// failure, a read past [`READ_DEADLINE`] included, rolls everything back. The bridge calls
/// [`reconcile_listing`], which also answers the listing; this form is the tests'.
#[cfg(test)]
pub(crate) async fn reconcile(
    bound: &Semaphore,
    pool: &PgPool,
    bus: &Bus,
    reads: &dyn LoreReads,
    repository: &RepositoryId,
    hints: &[Hint],
) -> anyhow::Result<Reconciled> {
    reconcile_within(bound, pool, bus, reads, repository, hints, READ_DEADLINE).await
}

#[cfg(test)]
pub(crate) async fn reconcile_within(
    bound: &Semaphore,
    pool: &PgPool,
    bus: &Bus,
    reads: &dyn LoreReads,
    repository: &RepositoryId,
    hints: &[Hint],
    deadline: Duration,
) -> anyhow::Result<Reconciled> {
    Ok(reconcile_listing(bound, pool, bus, reads, repository, hints, deadline)
        .await?
        .0)
}

/// Each listed branch's head, by branch id.
pub(crate) type Heads = BTreeMap<BranchKey, Vec<u8>>;

/// [`reconcile_within`], also answering the heads of the read it committed; `None` with
/// [`Reconciled::Absent`]. Each try reads, after Lore's listing and with no transaction open, the
/// heads lorehub holds (only a reconcile writes them, so the generation bump that commits the try
/// proves them current) and walks each changed head's first-parent line for its event
/// ([`walk`]), all tries sharing one [`Budget`] and the walks already made.
pub(crate) async fn reconcile_listing(
    bound: &Semaphore,
    pool: &PgPool,
    bus: &Bus,
    reads: &dyn LoreReads,
    repository: &RepositoryId,
    hints: &[Hint],
    deadline: Duration,
) -> anyhow::Result<(Reconciled, Option<Heads>)> {
    let _permit = bound
        .acquire()
        .await
        .map_err(|_| anyhow::anyhow!("lorehub: the reconcile bound is closed"))?;
    let read: Option<i64> = sqlx::query_scalar(GENERATION)
        .bind(&repository[..])
        .fetch_optional(pool)
        .await?;
    let Some(mut generation) = read else {
        return Ok((Reconciled::Absent, None));
    };
    let mut budget = Budget {
        revisions: RECONCILE_REVISIONS,
        calls: RECONCILE_CALLS,
        deadline: tokio::time::Instant::now() + READ_DEADLINE,
    };
    let mut walked: BTreeMap<WalkKey, Walked> = BTreeMap::new();
    let mut default_branch: Option<Option<Vec<u8>>> = None;
    for _ in 0..TRIES {
        let branches = tokio::time::timeout(deadline, reads.branches(repository))
            .await
            .map_err(|_| anyhow::anyhow!("lorehub: BranchList past its deadline"))??;
        let locks = tokio::time::timeout(deadline, reads.locks(repository))
            .await
            .map_err(|_| anyhow::anyhow!("lorehub: lock Query past its deadline"))??;
        let known = known_heads(pool, repository).await?;
        let changed = branches
            .iter()
            .any(|branch| known.heads.get(&branch.id) != Some(&branch.head));
        if changed && default_branch.is_none() {
            default_branch = Some(read_default_branch(reads, repository, deadline).await);
        }
        if !known.seeded {
            walk(reads, repository, &branches, &known.heads, &mut walked, &mut budget).await;
        }
        let mut tx = pool.begin().await?;
        let bumped: Option<i64> = sqlx::query_scalar(
            "UPDATE lorehub.repositories SET generation = nextval('lorehub.repository_generation') \
              WHERE id = $1 AND granted AND generation = $2 RETURNING generation",
        )
        .bind(&repository[..])
        .bind(generation)
        .fetch_optional(&mut *tx)
        .await?;
        if bumped.is_none() {
            // A miss is a row gone or no longer granted, or a generation another reconcile moved.
            let moved: Option<i64> = sqlx::query_scalar(GENERATION)
                .bind(&repository[..])
                .fetch_optional(&mut *tx)
                .await?;
            tx.rollback().await?;
            match moved {
                None => return Ok((Reconciled::Absent, None)),
                Some(moved) => generation = moved,
            }
            continue;
        }
        let heads: Heads = branches
            .iter()
            .map(|branch| (branch.id.clone(), branch.head.clone()))
            .collect();
        let walks = Walks {
            known: &known.heads,
            walked: &walked,
            default_branch: default_branch.as_ref().and_then(Option::as_deref),
        };
        let mut emitted = apply_branches(&mut tx, bus, repository, branches, hints, &walks).await?;
        emitted += apply_locks(&mut tx, bus, repository, locks).await?;
        tx.commit().await?;
        return Ok((Reconciled::Applied(emitted), Some(heads)));
    }
    anyhow::bail!("lorehub: another reconcile moved the repository's generation under {TRIES} reads of Lore")
}

/// What lorehub held of a repository before a try's transaction: each branch's head, and whether no
/// reconcile committed for it yet (the try is then `seeded` and walks nothing).
struct Known {
    heads: BTreeMap<BranchKey, Vec<u8>>,
    seeded: bool,
}

async fn known_heads(pool: &PgPool, repository: &RepositoryId) -> anyhow::Result<Known> {
    let rows: Vec<(Vec<u8>, Vec<u8>)> =
        sqlx::query_as("SELECT branch, head FROM lorehub.branch_heads WHERE repository = $1")
            .bind(&repository[..])
            .fetch_all(pool)
            .await?;
    let reconciled: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM lorehub.reconciled_repositories WHERE repository = $1)")
            .bind(&repository[..])
            .fetch_one(pool)
            .await?;
    Ok(Known {
        heads: rows.into_iter().collect(),
        seeded: !reconciled,
    })
}

/// The default branch id, `None` (logged) when Lore names none, past `deadline` or on a failed read.
async fn read_default_branch(reads: &dyn LoreReads, repository: &RepositoryId, deadline: Duration) -> Option<Vec<u8>> {
    match tokio::time::timeout(deadline, reads.default_branch_id(repository)).await {
        Ok(Ok(found)) => found.filter(|id| !id.is_empty()),
        Ok(Err(e)) => {
            tracing::warn!(repository = %to_hex(repository), "lorehub: the default branch not read: {e:#}");
            None
        }
        Err(_) => {
            tracing::warn!(repository = %to_hex(repository), "lorehub: the default branch read past its deadline");
            None
        }
    }
}

/// A branch, the head lorehub held for it before the try (`None` for a branch new to lorehub) and the
/// head Lore lists.
type WalkKey = (BranchKey, Option<Vec<u8>>, Vec<u8>);

/// The revisions a head change put on a branch, as one event carries them.
#[derive(Clone, Debug, Default)]
struct Walked {
    revisions: Vec<PushedRevision>,
    truncated: bool,
}

/// Walks each branch whose head differs from `known` and that `walked` lacks: `head`'s first-parent
/// line down to the known head, for a new branch to its fork point (the whole line without one), at
/// most [`MAX_PUSHED_REVISIONS`] each, spending `budget`; then reads the metadata of every revision it
/// walked in one batch. A head or stop that is no signature, a walk cut short and a stored metadata
/// blob not read leave what was read, truncated; a blob read with no message is not truncated.
async fn walk(
    reads: &dyn LoreReads,
    repository: &RepositoryId,
    branches: &[Branch],
    known: &BTreeMap<BranchKey, Vec<u8>>,
    walked: &mut BTreeMap<WalkKey, Walked>,
    budget: &mut Budget,
) {
    let mut fresh: Vec<(WalkKey, Vec<Revision>, bool)> = Vec::new();
    for branch in branches {
        let old = known.get(&branch.id);
        if old == Some(&branch.head) {
            continue;
        }
        let key = (branch.id.clone(), old.cloned(), branch.head.clone());
        if walked.contains_key(&key) {
            continue;
        }
        let stop_at = match old {
            Some(old) => old.as_slice(),
            None => branch.fork_point.as_deref().unwrap_or(&NONE),
        };
        let (Ok(head), Ok(stop_at)) = (Signature::try_from(&branch.head[..]), Signature::try_from(stop_at)) else {
            fresh.push((key, Vec::new(), true));
            continue;
        };
        let (line, truncated) = reads
            .first_parent_line(repository, head, stop_at, MAX_PUSHED_REVISIONS, budget)
            .await;
        fresh.push((key, line, truncated));
    }
    let hashes: Vec<Vec<u8>> = fresh
        .iter()
        .flat_map(|(_, line, _)| line.iter().map(|revision| revision.metadata.clone()))
        .collect();
    let mut metadata = if hashes.is_empty() {
        Vec::new()
    } else {
        match tokio::time::timeout_at(budget.deadline, reads.revision_metadata(repository, &hashes)).await {
            Ok(metadata) => metadata,
            Err(_) => {
                tracing::warn!(repository = %to_hex(repository), "lorehub: revision metadata read past the reconcile's deadline");
                vec![None; hashes.len()]
            }
        }
    }
    .into_iter();
    for (key, line, mut truncated) in fresh {
        let revisions = line
            .into_iter()
            .map(|revision| {
                let meta = metadata.next().flatten();
                // A stored metadata blob that did not come back is a read that failed; the zero hash
                // is empty metadata, read without asking.
                let stored = revision.metadata.iter().any(|b| *b != 0);
                if meta.is_none() && stored {
                    truncated = true;
                }
                let metadata_read = meta.is_some() || !stored;
                let meta = meta.unwrap_or_default();
                PushedRevision {
                    signature: to_hex(&revision.signature),
                    message: cut(meta.message.unwrap_or_default()),
                    committed_at: meta.timestamp.and_then(committed_at),
                    committed_by: meta.committed_by,
                    created_by: meta.created_by,
                    metadata_read,
                }
            })
            .collect();
        walked.insert(key, Walked { revisions, truncated });
    }
}

/// Lore's commit timestamp `ms`, in milliseconds, as microseconds since the epoch; `None` (logged)
/// when that is past `i64`.
pub(crate) fn committed_at(ms: u64) -> Option<i64> {
    let at = i64::try_from(ms).ok().and_then(|ms| ms.checked_mul(1000));
    if at.is_none() {
        tracing::warn!(
            timestamp = ms,
            "lorehub: revision metadata timestamp is out of range; left out"
        );
    }
    at
}

/// `message` cut to [`MAX_MESSAGE_BYTES`]. A longer message whose last paragraph (the text after
/// its last blank line, trailing whitespace trimmed first) is at most half the limit keeps that
/// paragraph, so its trailers survive, and the body before it is cut on a char boundary to fit; any
/// other long message keeps its start, cut on a char boundary.
pub(crate) fn cut(mut message: String) -> String {
    if message.len() <= MAX_MESSAGE_BYTES {
        return message;
    }
    let trimmed = message.trim_end();
    if let Some((body_end, last)) = last_paragraph(trimmed) {
        if last.len() <= MAX_MESSAGE_BYTES / 2 {
            let body = trimmed[..body_end].trim_end();
            let room = MAX_MESSAGE_BYTES - last.len() - 2;
            let kept = &body[..floor_boundary(body, room.min(body.len()))];
            return format!("{kept}\n\n{last}");
        }
    }
    message.truncate(floor_boundary(&message, MAX_MESSAGE_BYTES));
    message
}

/// The end of the text before `text`'s last blank line and the paragraph after it, `None` when
/// it has no blank line before a non-blank one.
fn last_paragraph(text: &str) -> Option<(usize, &str)> {
    let mut start = 0;
    let mut found = None;
    for line in text.split_inclusive('\n') {
        let end = start + line.len();
        if line.trim().is_empty() {
            found = Some((start, end));
        }
        start = end;
    }
    let (blank_start, blank_end) = found?;
    let last = &text[blank_end..];
    (!last.trim().is_empty()).then_some((blank_start, last))
}

/// The largest char boundary of `text` at or below `at`.
fn floor_boundary(text: &str, mut at: usize) -> usize {
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// What a try read before its transaction, for the events it emits.
struct Walks<'a> {
    known: &'a BTreeMap<BranchKey, Vec<u8>>,
    walked: &'a BTreeMap<WalkKey, Walked>,
    default_branch: Option<&'a [u8]>,
}

impl Walks<'_> {
    /// The revisions of `branch`'s change from `old`, as the transaction sees it, to `head`: a known
    /// head other than the one the walk started from gets none, truncated. A `seeded` creation
    /// walked nothing and carries nothing.
    fn of(&self, branch: &[u8], old: Option<&Vec<u8>>, head: &[u8], seeded: bool) -> Walked {
        if seeded {
            return Walked::default();
        }
        if self.known.get(branch) != old {
            return Walked {
                revisions: Vec::new(),
                truncated: true,
            };
        }
        let key = (branch.to_vec(), old.cloned(), head.to_vec());
        self.walked.get(&key).cloned().unwrap_or(Walked {
            revisions: Vec::new(),
            truncated: true,
        })
    }

    fn on_default_branch(&self, branch: &[u8]) -> bool {
        self.default_branch == Some(branch)
    }
}

/// The push hint for `branch` at `head`: one naming another revision is not this state's.
fn hint_for<'a>(hints: &'a [Hint], branch: &[u8], head: &[u8]) -> Option<&'a Hint> {
    hints.iter().find(|hint| hint.branch == branch && hint.revision == head)
}

async fn apply_branches(
    conn: &mut PgConnection,
    bus: &Bus,
    repository: &RepositoryId,
    branches: Vec<Branch>,
    hints: &[Hint],
    walks: &Walks<'_>,
) -> anyhow::Result<usize> {
    let rows: Vec<(Vec<u8>, String, Vec<u8>)> =
        sqlx::query_as("SELECT branch, name, head FROM lorehub.branch_heads WHERE repository = $1")
            .bind(&repository[..])
            .fetch_all(&mut *conn)
            .await?;
    // Seeded: this is the repository's first committed reconcile, so every branch it lists is one
    // the bridge never saw created; a reconcile that listed no branch still counts as the first.
    let seeded = sqlx::query(
        "INSERT INTO lorehub.reconciled_repositories (repository) VALUES ($1) ON CONFLICT (repository) DO NOTHING",
    )
    .bind(&repository[..])
    .execute(&mut *conn)
    .await?
    .rows_affected()
        == 1;
    let mut known: BTreeMap<BranchKey, (String, Vec<u8>)> = rows
        .into_iter()
        .map(|(branch, name, head)| (branch, (name, head)))
        .collect();
    let seen: BTreeMap<BranchKey, Branch> = branches.into_iter().map(|branch| (branch.id.clone(), branch)).collect();
    let repo = to_hex(repository);
    let mut emitted = 0;
    for (id, branch) in &seen {
        match known.remove(id) {
            None => {
                sqlx::query(
                    "INSERT INTO lorehub.branch_heads (repository, branch, name, head) VALUES ($1, $2, $3, $4)",
                )
                .bind(&repository[..])
                .bind(id)
                .bind(&branch.name)
                .bind(&branch.head)
                .execute(&mut *conn)
                .await?;
                let hint = hint_for(hints, id, &branch.head);
                let walked = walks.of(id, None, &branch.head, seeded);
                let created = BranchCreated {
                    repository: repo.clone(),
                    branch: to_hex(id),
                    branch_name: branch.name.clone(),
                    head: to_hex(&branch.head),
                    pushed_by: hint.map(|hint| hint.pushed_by.clone()),
                    seeded,
                    revisions: walked.revisions,
                    revisions_truncated: walked.truncated,
                    on_default_branch: walks.on_default_branch(id),
                };
                if !seeded && created.pushed_by.is_none() {
                    sqlx::query("INSERT INTO lorehub.first_pushes (repository, branch) VALUES ($1, $2)")
                        .bind(&repository[..])
                        .bind(id)
                        .execute(&mut *conn)
                        .await?;
                }
                let row = Row {
                    repository,
                    branch: Some(&id[..]),
                    actor: created.pushed_by.as_deref(),
                };
                record(conn, bus, &BRANCH_CREATED, &created, row).await?;
                emitted += 1;
            }
            Some((name, head)) => {
                if name == branch.name && head == branch.head {
                    continue;
                }
                sqlx::query(
                    "UPDATE lorehub.branch_heads SET name = $3, head = $4 WHERE repository = $1 AND branch = $2",
                )
                .bind(&repository[..])
                .bind(id)
                .bind(&branch.name)
                .bind(&branch.head)
                .execute(&mut *conn)
                .await?;
                if head == branch.head {
                    continue;
                }
                let hint = hint_for(hints, id, &branch.head);
                let walked = walks.of(id, Some(&head), &branch.head, false);
                let first_push = sqlx::query("DELETE FROM lorehub.first_pushes WHERE repository = $1 AND branch = $2")
                    .bind(&repository[..])
                    .bind(id)
                    .execute(&mut *conn)
                    .await?
                    .rows_affected()
                    == 1;
                let pushed = BranchPushed {
                    repository: repo.clone(),
                    branch: to_hex(id),
                    branch_name: branch.name.clone(),
                    previous_head: to_hex(&head),
                    head: to_hex(&branch.head),
                    pushed_by: hint.map(|hint| hint.pushed_by.clone()),
                    revision_number: hint.map(|hint| hint.revision_number),
                    first_push,
                    revisions: walked.revisions,
                    revisions_truncated: walked.truncated,
                    on_default_branch: walks.on_default_branch(id),
                };
                let row = Row {
                    repository,
                    branch: Some(&id[..]),
                    actor: pushed.pushed_by.as_deref(),
                };
                record(conn, bus, &BRANCH_PUSHED, &pushed, row).await?;
                crate::watch_notices::queue_push_tx(conn, repository, &pushed).await?;
                emitted += 1;
            }
        }
    }
    for (id, (name, head)) in known {
        sqlx::query("DELETE FROM lorehub.branch_heads WHERE repository = $1 AND branch = $2")
            .bind(&repository[..])
            .bind(&id)
            .execute(&mut *conn)
            .await?;
        let deleted = BranchDeleted {
            repository: repo.clone(),
            branch: to_hex(&id),
            branch_name: name,
            last_head: to_hex(&head),
        };
        let row = Row {
            repository,
            branch: Some(&id[..]),
            actor: None,
        };
        record(conn, bus, &BRANCH_DELETED, &deleted, row).await?;
        emitted += 1;
    }
    Ok(emitted)
}

async fn apply_locks(
    conn: &mut PgConnection,
    bus: &Bus,
    repository: &RepositoryId,
    locks: Vec<Lock>,
) -> anyhow::Result<usize> {
    let rows: Vec<LockRow> = sqlx::query_as(
        "SELECT branch, hash, path, owner, (extract(epoch FROM locked_at) * 1000000)::bigint
           FROM lorehub.locks WHERE repository = $1",
    )
    .bind(&repository[..])
    .fetch_all(&mut *conn)
    .await?;
    let mut known: BTreeMap<LockKey, Lock> = rows
        .into_iter()
        .map(|(branch, hash, path, owner, locked_at)| {
            (
                (branch.clone(), hash.clone()),
                Lock {
                    branch,
                    hash,
                    path,
                    owner,
                    locked_at,
                },
            )
        })
        .collect();
    let seen: BTreeMap<LockKey, Lock> = locks
        .into_iter()
        .map(|lock| ((lock.branch.clone(), lock.hash.clone()), lock))
        .collect();
    let mut emitted = 0;
    for (key, lock) in &seen {
        if let Some(held) = known.remove(key) {
            if held == *lock {
                continue;
            }
            release(conn, bus, repository, &held).await?;
            emitted += 1;
        }
        sqlx::query(
            "INSERT INTO lorehub.locks (repository, branch, hash, path, owner, locked_at)
             VALUES ($1, $2, $3, $4, $5, $6::timestamptz)",
        )
        .bind(&repository[..])
        .bind(&lock.branch)
        .bind(&lock.hash)
        .bind(&lock.path)
        .bind(&lock.owner)
        .bind(lock.locked_at.map(timestamp))
        .execute(&mut *conn)
        .await?;
        emit_lock(conn, bus, repository, lock, true).await?;
        emitted += 1;
    }
    for held in known.values() {
        release(conn, bus, repository, held).await?;
        emitted += 1;
    }
    Ok(emitted)
}

async fn release(conn: &mut PgConnection, bus: &Bus, repository: &RepositoryId, held: &Lock) -> anyhow::Result<()> {
    sqlx::query("DELETE FROM lorehub.locks WHERE repository = $1 AND branch = $2 AND hash = $3")
        .bind(&repository[..])
        .bind(&held.branch)
        .bind(&held.hash)
        .execute(&mut *conn)
        .await?;
    emit_lock(conn, bus, repository, held, false).await
}

async fn emit_lock(
    conn: &mut PgConnection,
    bus: &Bus,
    repository: &RepositoryId,
    lock: &Lock,
    locked: bool,
) -> anyhow::Result<()> {
    let changed = LockChanged {
        repository: to_hex(repository),
        branch: to_hex(&lock.branch),
        path: lock.path.clone(),
        hash: to_hex(&lock.hash),
        owner: lock.owner.clone(),
        locked,
    };
    let row = Row {
        repository,
        branch: Some(&lock.branch[..]),
        actor: Some(&lock.owner),
    };
    record(conn, bus, &LOCK_CHANGED, &changed, row).await
}

/// `micros` since the Unix epoch as a `timestamptz` literal in UTC with six fraction digits,
/// exact where a float conversion would round. `micros` lies within years 1 to 9999.
pub(crate) fn timestamp(micros: i64) -> String {
    let (seconds, fraction) = (micros.div_euclid(1_000_000), micros.rem_euclid(1_000_000));
    let (days, second) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    // Days to the civil date (H. Hinnant, `civil_from_days`), in eras of 400 years from 0000-03-01.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let (hour, minute, sec) = (second / 3_600, second % 3_600 / 60, second % 60);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{sec:02}.{fraction:06}+00")
}
