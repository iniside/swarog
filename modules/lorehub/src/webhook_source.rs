//! lorehub as a webhooks source. `start` keeps lorehub's [`SourceDeclared`] current, and
//! `event_log::record` sends each `lorehub.*` fact's public payload ([`Fact::public`]) as a
//! [`DispatchRequested`] in the fact's transaction. The payloads carry ids, never handles, and are
//! versioned here, apart from `lorehubevents`.

use std::future::Future;
use std::time::Duration;

use bus::{AnyTx, Bus};
use lorehubapi::{ADMIN_ACTION, OWNER_ACTION};
use lorehubevents::{BranchCreated, BranchDeleted, BranchPushed, LockChanged, PushedRevision, RepositoryChanged};
use opsapi::Error;
use serde::Serialize;
use sqlx::PgPool;
use webhooksevents::{DeclaredEventType, DispatchRequested, SourceDeclared, MAX_DATA_BYTES};

use crate::catalog::{self, CatalogState, KIND};
use crate::reconcile::timestamp;
use crate::service::READ;

pub(crate) const SOURCE: &str = "lorehub";
/// Bumped whenever [`declaration`] changes.
pub(crate) const DECLARED_VERSION: u32 = 1;
/// The `/readyz` check that is red until a declaration commits, and while a re-declaration fails.
pub(crate) const READY_CHECK: &str = "lorehub-webhooks-source";
pub(crate) const REDECLARE_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

pub(crate) const BRANCH_PUSHED: &str = "branch.pushed";
pub(crate) const BRANCH_CREATED: &str = "branch.created";
pub(crate) const BRANCH_DELETED: &str = "branch.deleted";
pub(crate) const LOCK_CHANGED: &str = "lock.changed";
pub(crate) const REPOSITORY_CHANGED: &str = "repository.changed";
/// The `data` version of every type above.
pub(crate) const VERSION: u32 = 1;

const TYPES: [(&str, &str); 5] = [
    (
        BRANCH_PUSHED,
        "A branch's head moved, with the revisions the push put on it.",
    ),
    (
        BRANCH_CREATED,
        "A branch appeared, with the revisions above its fork point.",
    ),
    (BRANCH_DELETED, "A branch is gone."),
    (LOCK_CHANGED, "A file lock was taken or released."),
    (
        REPOSITORY_CHANGED,
        "The repository was registered, renamed or unregistered.",
    ),
];

pub(crate) fn declaration() -> SourceDeclared {
    SourceDeclared {
        source: SOURCE.into(),
        kind: KIND.into(),
        manage_actions: vec![ADMIN_ACTION.into(), OWNER_ACTION.into()],
        event_types: TYPES
            .iter()
            .map(|(name, description)| DeclaredEventType {
                name: (*name).into(),
                version: VERSION,
                description: (*description).into(),
                read_action: READ.into(),
            })
            .collect(),
        declared_version: DECLARED_VERSION,
    }
}

/// Emits [`declaration`] in a transaction of its own.
pub(crate) async fn declare(pool: &PgPool, bus: &Bus) -> anyhow::Result<()> {
    let mut tx = pool.begin().await?;
    bus.emit_tx(AnyTx::new(&mut *tx), &webhooksevents::SOURCE_DECLARED, &declaration())
        .await
        .map_err(|e| anyhow::anyhow!("lorehub: {e}"))?;
    tx.commit().await?;
    Ok(())
}

/// Runs `declare` until it lands, backing off as the authz declarations do, then again every
/// [`REDECLARE_EVERY`]; never returns.
pub(crate) async fn keep_declared<S, F, D, A>(state: &CatalogState, mut sleep: S, mut declare: D)
where
    S: FnMut(Duration) -> F,
    F: Future<Output = ()>,
    D: FnMut() -> A,
    A: Future<Output = anyhow::Result<()>>,
{
    loop {
        catalog::until_done("webhooks source", state, &mut sleep, || {
            let declared = declare();
            async move { declared.await.map_err(|e| Error::unavailable(e.to_string())) }
        })
        .await;
        sleep(REDECLARE_EVERY).await;
    }
}

/// One webhook a fact sends: its type, the repository's 32-hex id (the authz resource) and `data`.
pub(crate) struct Public {
    pub(crate) event_type: &'static str,
    pub(crate) resource: String,
    pub(crate) data: serde_json::Value,
}

impl Public {
    pub(crate) fn dispatch(self, occurred_at: String) -> DispatchRequested {
        DispatchRequested {
            source: SOURCE.into(),
            kind: KIND.into(),
            resource: self.resource,
            event_type: self.event_type.into(),
            event_version: VERSION,
            occurred_at,
            data: self.data,
        }
    }
}

/// The names a fact's webhook carries, read in the fact's transaction: the repository's and the
/// branch's, each empty when lorehub has no row of it.
pub(crate) struct Names {
    pub(crate) repository: String,
    pub(crate) branch: String,
}

/// A `lorehub.*` event sent as a webhook.
pub(crate) trait Fact {
    /// The webhook of this fact; `None` when it sends none.
    fn public(&self, names: Names) -> anyhow::Result<Option<Public>>;
}

#[derive(Serialize)]
struct Named {
    id: String,
    name: String,
}

#[derive(Serialize)]
struct Revision {
    signature: String,
    message: String,
    /// RFC 3339 UTC.
    committed_at: Option<String>,
    committed_by: Option<String>,
    created_by: Option<String>,
}

#[derive(Serialize)]
struct Pushed {
    repository: Named,
    branch: Named,
    previous_head: String,
    head: String,
    pushed_by: Option<String>,
    first_push: bool,
    on_default_branch: bool,
    revisions: Vec<Revision>,
    revisions_truncated: bool,
}

#[derive(Serialize)]
struct Created {
    repository: Named,
    branch: Named,
    head: String,
    pushed_by: Option<String>,
    on_default_branch: bool,
    revisions: Vec<Revision>,
    revisions_truncated: bool,
}

#[derive(Serialize)]
struct Deleted {
    repository: Named,
    branch: Named,
    last_head: String,
}

#[derive(Serialize)]
struct Locked {
    repository: Named,
    /// `name` is empty when lorehub no longer has the branch.
    branch: Named,
    path: String,
    owner: String,
    locked: bool,
}

#[derive(Serialize)]
struct Changed {
    repository: Named,
    change: String,
    by: String,
}

fn revisions(revisions: &[PushedRevision]) -> Vec<Revision> {
    revisions
        .iter()
        .map(|r| Revision {
            signature: r.signature.clone(),
            message: r.message.clone(),
            committed_at: r.committed_at.map(rfc3339),
            committed_by: r.committed_by.clone(),
            created_by: r.created_by.clone(),
        })
        .collect()
}

/// `micros` since the Unix epoch as RFC 3339 UTC, from [`timestamp`]'s literal.
pub(crate) fn rfc3339(micros: i64) -> String {
    let literal = timestamp(micros);
    format!("{}Z", literal.trim_end_matches("+00").replacen(' ', "T", 1))
}

/// `payload` as JSON within [`MAX_DATA_BYTES`], dropping the oldest revisions of `line` and setting
/// its truncated flag until it fits; `None` when it does not fit without any.
fn fitted<T: Serialize>(
    mut payload: T,
    line: impl Fn(&mut T) -> Option<(&mut Vec<Revision>, &mut bool)>,
) -> anyhow::Result<Option<serde_json::Value>> {
    loop {
        let data = serde_json::to_value(&payload)?;
        if serde_json::to_vec(&data)?.len() <= MAX_DATA_BYTES {
            return Ok(Some(data));
        }
        let cut = match line(&mut payload) {
            Some((revisions, truncated)) => revisions.pop().map(|_| *truncated = true),
            None => None,
        };
        if cut.is_none() {
            tracing::warn!("lorehub: a webhook payload exceeds the webhooks data limit; not sent");
            return Ok(None);
        }
    }
}

fn public<T: Serialize>(
    event_type: &'static str,
    resource: &str,
    payload: T,
    line: impl Fn(&mut T) -> Option<(&mut Vec<Revision>, &mut bool)>,
) -> anyhow::Result<Option<Public>> {
    Ok(fitted(payload, line)?.map(|data| Public {
        event_type,
        resource: resource.into(),
        data,
    }))
}

fn whole<T>(_: &mut T) -> Option<(&mut Vec<Revision>, &mut bool)> {
    None
}

fn named(id: &str, name: String) -> Named {
    Named { id: id.into(), name }
}

impl Fact for BranchPushed {
    fn public(&self, names: Names) -> anyhow::Result<Option<Public>> {
        let payload = Pushed {
            repository: named(&self.repository, names.repository),
            branch: named(&self.branch, self.branch_name.clone()),
            previous_head: self.previous_head.clone(),
            head: self.head.clone(),
            pushed_by: self.pushed_by.clone(),
            first_push: self.first_push,
            on_default_branch: self.on_default_branch,
            revisions: revisions(&self.revisions),
            revisions_truncated: self.revisions_truncated,
        };
        public(BRANCH_PUSHED, &self.repository, payload, |p| {
            Some((&mut p.revisions, &mut p.revisions_truncated))
        })
    }
}

impl Fact for BranchCreated {
    /// A seeded creation is lorehub's first sighting of a branch that may be old, no new fact: it
    /// sends none.
    fn public(&self, names: Names) -> anyhow::Result<Option<Public>> {
        if self.seeded {
            return Ok(None);
        }
        let payload = Created {
            repository: named(&self.repository, names.repository),
            branch: named(&self.branch, self.branch_name.clone()),
            head: self.head.clone(),
            pushed_by: self.pushed_by.clone(),
            on_default_branch: self.on_default_branch,
            revisions: revisions(&self.revisions),
            revisions_truncated: self.revisions_truncated,
        };
        public(BRANCH_CREATED, &self.repository, payload, |p| {
            Some((&mut p.revisions, &mut p.revisions_truncated))
        })
    }
}

impl Fact for BranchDeleted {
    fn public(&self, names: Names) -> anyhow::Result<Option<Public>> {
        let payload = Deleted {
            repository: named(&self.repository, names.repository),
            branch: named(&self.branch, self.branch_name.clone()),
            last_head: self.last_head.clone(),
        };
        public(BRANCH_DELETED, &self.repository, payload, whole)
    }
}

impl Fact for LockChanged {
    fn public(&self, names: Names) -> anyhow::Result<Option<Public>> {
        let payload = Locked {
            repository: named(&self.repository, names.repository),
            branch: named(&self.branch, names.branch),
            path: self.path.clone(),
            owner: self.owner.clone(),
            locked: self.locked,
        };
        public(LOCK_CHANGED, &self.repository, payload, whole)
    }
}

impl Fact for RepositoryChanged {
    /// Names the repository as the event does: an unregistered one has no row left.
    fn public(&self, _: Names) -> anyhow::Result<Option<Public>> {
        let payload = Changed {
            repository: named(&self.repository, self.name.clone()),
            change: self.change.clone(),
            by: self.by.clone(),
        };
        public(REPOSITORY_CHANGED, &self.repository, payload, whole)
    }
}
