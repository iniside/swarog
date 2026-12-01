//! The bridge's state and its reconcile: what Lore last showed of a repository's branches and
//! locks, in `lore.branch_heads` and `lore.locks`, and the transaction that diffs a fresh read
//! of Lore against it and emits one durable `loreevents` event per difference. The state is the
//! authority; the events are its diffs.

use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use bus::{AnyTx, Bus};
use loreevents::{
    BranchCreated, BranchDeleted, BranchPushed, LockChanged, BRANCH_CREATED, BRANCH_DELETED, BRANCH_PUSHED, LOCK_CHANGED,
};
use sqlx::{PgConnection, PgPool};

use crate::service::to_hex;
use crate::store::RepositoryId;

/// The deadline of each read of Lore; the repository's row stays locked while it runs.
pub(crate) const READ_DEADLINE: Duration = Duration::from_secs(10);

/// A live branch as Lore's `BranchList` shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Branch {
    pub(crate) id: Vec<u8>,
    pub(crate) name: String,
    pub(crate) head: Vec<u8>,
}

/// A held lock as Lore's lock `Query` shows it; `path` is the resource's description.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Lock {
    pub(crate) branch: Vec<u8>,
    pub(crate) hash: Vec<u8>,
    pub(crate) path: String,
    pub(crate) owner: String,
}

/// What Lore's stream said of a push: who pushed `revision` to `branch`, and its number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Hint {
    pub(crate) branch: Vec<u8>,
    pub(crate) revision: Vec<u8>,
    pub(crate) pushed_by: String,
    pub(crate) revision_number: u64,
}

/// The two reads of one repository's current state in Lore.
#[async_trait]
pub(crate) trait LoreReads: Send + Sync {
    /// Every live branch of `repository`.
    async fn branches(&self, repository: &RepositoryId) -> anyhow::Result<Vec<Branch>>;
    /// Every lock held in `repository`.
    async fn locks(&self, repository: &RepositoryId) -> anyhow::Result<Vec<Lock>>;
}

/// What a reconcile did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reconciled {
    /// The repository is not registered and granted: nothing was read or written.
    Absent,
    /// The state was brought to Lore's and this many events were emitted with it.
    Applied(usize),
}

type BranchKey = Vec<u8>;
type LockKey = (Vec<u8>, Vec<u8>);

/// Reconciles `repository` in one transaction: locks its granted row, reads Lore while holding
/// that lock, writes the new state and emits one event per difference. Reconciles and
/// unregisters of one repository serialize on the row lock, so their snapshots commit in read
/// order. Any failure, a read past [`READ_DEADLINE`] included, rolls everything back.
pub(crate) async fn reconcile(
    pool: &PgPool,
    bus: &Bus,
    reads: &dyn LoreReads,
    repository: &RepositoryId,
    hint: Option<&Hint>,
) -> anyhow::Result<Reconciled> {
    reconcile_within(pool, bus, reads, repository, hint, READ_DEADLINE).await
}

pub(crate) async fn reconcile_within(
    pool: &PgPool,
    bus: &Bus,
    reads: &dyn LoreReads,
    repository: &RepositoryId,
    hint: Option<&Hint>,
    deadline: Duration,
) -> anyhow::Result<Reconciled> {
    let mut tx = pool.begin().await?;
    let row: Option<Vec<u8>> =
        sqlx::query_scalar("SELECT id FROM lore.repositories WHERE id = $1 AND granted FOR UPDATE")
            .bind(&repository[..])
            .fetch_optional(&mut *tx)
            .await?;
    if row.is_none() {
        return Ok(Reconciled::Absent);
    }
    let branches = tokio::time::timeout(deadline, reads.branches(repository))
        .await
        .map_err(|_| anyhow::anyhow!("lore: BranchList past its deadline"))??;
    let locks = tokio::time::timeout(deadline, reads.locks(repository))
        .await
        .map_err(|_| anyhow::anyhow!("lore: lock Query past its deadline"))??;
    let mut emitted = apply_branches(&mut tx, bus, repository, branches, hint).await?;
    emitted += apply_locks(&mut tx, bus, repository, locks).await?;
    tx.commit().await?;
    Ok(Reconciled::Applied(emitted))
}

async fn apply_branches(
    conn: &mut PgConnection,
    bus: &Bus,
    repository: &RepositoryId,
    branches: Vec<Branch>,
    hint: Option<&Hint>,
) -> anyhow::Result<usize> {
    let rows: Vec<(Vec<u8>, String, Vec<u8>)> =
        sqlx::query_as("SELECT branch, name, head FROM lore.branch_heads WHERE repository = $1")
            .bind(&repository[..])
            .fetch_all(&mut *conn)
            .await?;
    let mut known: BTreeMap<BranchKey, (String, Vec<u8>)> =
        rows.into_iter().map(|(branch, name, head)| (branch, (name, head))).collect();
    let seen: BTreeMap<BranchKey, Branch> = branches.into_iter().map(|branch| (branch.id.clone(), branch)).collect();
    let repo = to_hex(repository);
    let mut emitted = 0;
    for (id, branch) in &seen {
        match known.remove(id) {
            None => {
                sqlx::query("INSERT INTO lore.branch_heads (repository, branch, name, head) VALUES ($1, $2, $3, $4)")
                    .bind(&repository[..])
                    .bind(id)
                    .bind(&branch.name)
                    .bind(&branch.head)
                    .execute(&mut *conn)
                    .await?;
                let created = BranchCreated {
                    repository: repo.clone(),
                    branch: to_hex(id),
                    branch_name: branch.name.clone(),
                    head: to_hex(&branch.head),
                };
                bus.emit_tx(AnyTx::new(&mut *conn), &BRANCH_CREATED, &created)
                    .await
                    .map_err(|e| anyhow::anyhow!("lore: {e}"))?;
                emitted += 1;
            }
            Some((name, head)) => {
                if name == branch.name && head == branch.head {
                    continue;
                }
                sqlx::query("UPDATE lore.branch_heads SET name = $3, head = $4 WHERE repository = $1 AND branch = $2")
                    .bind(&repository[..])
                    .bind(id)
                    .bind(&branch.name)
                    .bind(&branch.head)
                    .execute(&mut *conn)
                    .await?;
                if head == branch.head {
                    continue;
                }
                let hint = hint.filter(|hint| hint.branch == *id && hint.revision == branch.head);
                let pushed = BranchPushed {
                    repository: repo.clone(),
                    branch: to_hex(id),
                    branch_name: branch.name.clone(),
                    previous_head: to_hex(&head),
                    head: to_hex(&branch.head),
                    pushed_by: hint.map(|hint| hint.pushed_by.clone()),
                    revision_number: hint.map(|hint| hint.revision_number),
                };
                bus.emit_tx(AnyTx::new(&mut *conn), &BRANCH_PUSHED, &pushed)
                    .await
                    .map_err(|e| anyhow::anyhow!("lore: {e}"))?;
                emitted += 1;
            }
        }
    }
    for (id, (name, head)) in known {
        sqlx::query("DELETE FROM lore.branch_heads WHERE repository = $1 AND branch = $2")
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
        bus.emit_tx(AnyTx::new(&mut *conn), &BRANCH_DELETED, &deleted)
            .await
            .map_err(|e| anyhow::anyhow!("lore: {e}"))?;
        emitted += 1;
    }
    Ok(emitted)
}

async fn apply_locks(conn: &mut PgConnection, bus: &Bus, repository: &RepositoryId, locks: Vec<Lock>) -> anyhow::Result<usize> {
    let rows: Vec<(Vec<u8>, Vec<u8>, String, String)> =
        sqlx::query_as("SELECT branch, hash, path, owner FROM lore.locks WHERE repository = $1")
            .bind(&repository[..])
            .fetch_all(&mut *conn)
            .await?;
    let mut known: BTreeMap<LockKey, Lock> = rows
        .into_iter()
        .map(|(branch, hash, path, owner)| ((branch.clone(), hash.clone()), Lock { branch, hash, path, owner }))
        .collect();
    let seen: BTreeMap<LockKey, Lock> =
        locks.into_iter().map(|lock| ((lock.branch.clone(), lock.hash.clone()), lock)).collect();
    let mut emitted = 0;
    for (key, lock) in &seen {
        if let Some(held) = known.remove(key) {
            if held == *lock {
                continue;
            }
            release(conn, bus, repository, &held).await?;
            emitted += 1;
        }
        sqlx::query("INSERT INTO lore.locks (repository, branch, hash, path, owner) VALUES ($1, $2, $3, $4, $5)")
            .bind(&repository[..])
            .bind(&lock.branch)
            .bind(&lock.hash)
            .bind(&lock.path)
            .bind(&lock.owner)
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
    sqlx::query("DELETE FROM lore.locks WHERE repository = $1 AND branch = $2 AND hash = $3")
        .bind(&repository[..])
        .bind(&held.branch)
        .bind(&held.hash)
        .execute(&mut *conn)
        .await?;
    emit_lock(conn, bus, repository, held, false).await
}

async fn emit_lock(conn: &mut PgConnection, bus: &Bus, repository: &RepositoryId, lock: &Lock, locked: bool) -> anyhow::Result<()> {
    let changed = LockChanged {
        repository: to_hex(repository),
        branch: to_hex(&lock.branch),
        path: lock.path.clone(),
        hash: to_hex(&lock.hash),
        owner: lock.owner.clone(),
        locked,
    };
    bus.emit_tx(AnyTx::new(&mut *conn), &LOCK_CHANGED, &changed)
        .await
        .map_err(|e| anyhow::anyhow!("lore: {e}"))?;
    Ok(())
}
