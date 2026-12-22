//! review as a webhooks source. `start` keeps review's [`SourceDeclared`] current, and [`emit`] sends
//! each `review.*` fact's public payload ([`Fact::public`]) as a [`DispatchRequested`] in the fact's
//! transaction. The payloads are versioned here, apart from `reviewevents`: ids, never the event
//! structs. The kind is lorehub's, shared with lorehub's own source; the webhooks module requires one
//! manage action set for every source of a kind, so both declare `admin`/`owner`.
//! Branches are lorehub branch ids: review stores no names.

use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bus::{AnyTx, Bus, EventType};
use lorehubapi::{ADMIN_ACTION, AUTHZ_KIND, OWNER_ACTION, READ_ACTION};
use opsapi::Error;
use reviewevents::{Change, Closed, Commented, Merged, Opened, Reopened, Reviewed, Updated};
use serde::Serialize;
use sqlx::{PgConnection, PgPool};
use webhooksevents::{DeclaredEventType, DispatchRequested, SourceDeclared, MAX_DATA_BYTES};

pub(crate) const SOURCE: &str = "review";
/// Bumped whenever [`declaration`] changes.
pub(crate) const DECLARED_VERSION: u32 = 2;
/// The `/readyz` check that is red until a declaration commits, and while a re-declaration fails.
pub(crate) const READY_CHECK: &str = "review-webhooks-source";
pub(crate) const REDECLARE_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
pub(crate) const FIRST_BACKOFF: Duration = Duration::from_secs(1);
pub(crate) const MAX_BACKOFF: Duration = Duration::from_secs(30);

pub(crate) const OPENED: &str = "merge_request.opened";
pub(crate) const UPDATED: &str = "merge_request.updated";
pub(crate) const COMMENTED: &str = "merge_request.commented";
pub(crate) const REVIEWED: &str = "merge_request.reviewed";
pub(crate) const CLOSED: &str = "merge_request.closed";
pub(crate) const REOPENED: &str = "merge_request.reopened";
pub(crate) const MERGED: &str = "merge_request.merged";
/// The `data` version of every type above.
pub(crate) const VERSION: u32 = 1;

pub(crate) const TYPES: [(&str, &str); 7] = [
    (OPENED, "A merge request was opened."),
    (
        UPDATED,
        "The author marked a draft ready, set the reviewers or edited the title or description.",
    ),
    (
        COMMENTED,
        "A comment was added to a merge request, alone or as part of a review.",
    ),
    (
        REVIEWED,
        "A review was sent: an approval, a request for changes or comments without a verdict.",
    ),
    (CLOSED, "A merge request was closed."),
    (REOPENED, "A closed merge request was reopened."),
    (
        MERGED,
        "A merge request's source was found merged into its target branch.",
    ),
];

pub(crate) fn declaration() -> SourceDeclared {
    SourceDeclared {
        source: SOURCE.into(),
        kind: AUTHZ_KIND.into(),
        manage_actions: vec![ADMIN_ACTION.into(), OWNER_ACTION.into()],
        event_types: TYPES
            .iter()
            .map(|(name, description)| DeclaredEventType {
                name: (*name).into(),
                version: VERSION,
                description: (*description).into(),
                read_action: READ_ACTION.into(),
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
        .map_err(|e| anyhow::anyhow!("review: {e}"))?;
    tx.commit().await?;
    Ok(())
}

/// `Ok` once a declaration has landed; until then, and while a re-declaration fails, the reason.
pub(crate) struct State(Mutex<Result<(), String>>);

impl State {
    pub(crate) fn new() -> State {
        State(Mutex::new(Err("review webhooks source not declared yet".into())))
    }

    pub(crate) fn get(&self) -> Result<(), String> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn set(&self, verdict: Result<(), String>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = verdict;
    }
}

pub(crate) fn readiness_check(state: Arc<State>) -> httpmw::ReadyCheck {
    httpmw::ReadyCheck::new(READY_CHECK, move || {
        let state = state.clone();
        async move { state.get() }
    })
}

/// Runs `declare` until it lands, backing off between tries, then again every [`REDECLARE_EVERY`];
/// never returns, so it runs on a task of its own that `stop` aborts.
pub(crate) async fn keep_declared<S, F, D, A>(state: &State, mut sleep: S, mut declare: D)
where
    S: FnMut(Duration) -> F,
    F: Future<Output = ()>,
    D: FnMut() -> A,
    A: Future<Output = anyhow::Result<()>>,
{
    loop {
        let mut backoff = FIRST_BACKOFF;
        loop {
            match declare().await {
                Ok(()) => {
                    state.set(Ok(()));
                    tracing::info!("review: webhooks source declared");
                    break;
                }
                Err(e) => {
                    let e = Error::unavailable(e.to_string());
                    tracing::warn!(error = %e, retry_in = ?backoff, "review: declaring the webhooks source failed");
                    state.set(Err(format!("review webhooks source not declared: {e}")));
                }
            }
            sleep(backoff).await;
            backoff = (backoff * 2).min(MAX_BACKOFF);
        }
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
            kind: AUTHZ_KIND.into(),
            resource: self.resource,
            event_type: self.event_type.into(),
            event_version: VERSION,
            occurred_at,
            data: self.data,
        }
    }
}

/// A `review.*` event sent as a webhook.
pub(crate) trait Fact {
    /// The webhook of this fact; `None` when its payload cannot fit [`MAX_DATA_BYTES`].
    fn public(&self) -> anyhow::Result<Option<Public>>;
}

/// Emits `event` on `topic` and requests its webhook, both on `conn`, so they commit or roll back
/// together. The webhook is stamped with the transaction's time.
pub(crate) async fn emit<T: Serialize + Fact>(
    bus: &Bus,
    conn: &mut PgConnection,
    topic: &EventType<T>,
    event: &T,
) -> anyhow::Result<()> {
    bus.emit_tx(AnyTx::new(&mut *conn), topic, event)
        .await
        .map_err(|e| anyhow::anyhow!("review: {e}"))?;
    let Some(public) = event.public()? else {
        return Ok(());
    };
    let at: String = sqlx::query_scalar(r#"SELECT to_char(now() AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"')"#)
        .fetch_one(&mut *conn)
        .await
        .map_err(|e| anyhow::anyhow!("review: webhook time: {e}"))?;
    bus.emit_tx(
        AnyTx::new(&mut *conn),
        &webhooksevents::DISPATCH_REQUESTED,
        &public.dispatch(at),
    )
    .await
    .map_err(|e| anyhow::anyhow!("review: {e}"))
}

/// `payload` as JSON within [`MAX_DATA_BYTES`]: while it is over, cuts the text `text` names (and
/// sets its truncated flag) by the excess; `None` when it does not fit with that text empty.
fn fitted<T: Serialize>(
    mut payload: T,
    text: impl Fn(&mut T) -> Option<(&mut String, &mut bool)>,
) -> anyhow::Result<Option<serde_json::Value>> {
    loop {
        let data = serde_json::to_value(&payload)?;
        let size = serde_json::to_vec(&data)?.len();
        if size <= MAX_DATA_BYTES {
            return Ok(Some(data));
        }
        let Some((text, truncated)) = text(&mut payload).filter(|(text, _)| !text.is_empty()) else {
            tracing::warn!("review: a webhook payload exceeds the webhooks data limit; not sent");
            return Ok(None);
        };
        // Each cut byte of text is at least one byte of JSON, so this converges.
        let mut keep = text.len().saturating_sub(size - MAX_DATA_BYTES);
        while !text.is_char_boundary(keep) {
            keep -= 1;
        }
        text.truncate(keep);
        *truncated = true;
    }
}

fn public<T: Serialize>(
    event_type: &'static str,
    resource: &str,
    payload: T,
    text: impl Fn(&mut T) -> Option<(&mut String, &mut bool)>,
) -> anyhow::Result<Option<Public>> {
    Ok(fitted(payload, text)?.map(|data| Public {
        event_type,
        resource: resource.into(),
        data,
    }))
}

#[derive(Serialize)]
struct Opening {
    repository: String,
    merge_request_id: String,
    number: i64,
    title: String,
    source_branch: String,
    target_branch: String,
    author_id: String,
    draft: bool,
    reviewer_ids: Vec<String>,
    description: String,
    description_truncated: bool,
}

/// What an `updated` webhook changed, on the wire as `"ready"`, `"reviewers"` or `"edited"`. Review's
/// own enum, mapped from [`Change`] by an exhaustive match: a serde change in `reviewevents` cannot
/// alter the payload without a [`VERSION`] bump here, and a new `Change` does not compile until
/// it is mapped.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Changed {
    Ready,
    Reviewers,
    Edited,
}

impl From<Change> for Changed {
    fn from(change: Change) -> Self {
        match change {
            Change::Ready => Changed::Ready,
            Change::Reviewers => Changed::Reviewers,
            Change::Edited => Changed::Edited,
        }
    }
}

#[derive(Serialize)]
struct Updating {
    repository: String,
    merge_request_id: String,
    number: i64,
    title: String,
    change: Changed,
    actor_id: String,
    actor_handle: String,
    draft: bool,
    reviewer_ids: Vec<String>,
    added_reviewer_ids: Vec<String>,
    description: String,
    description_truncated: bool,
}

#[derive(Serialize)]
struct Commenting {
    repository: String,
    merge_request_id: String,
    number: i64,
    title: String,
    comment_id: String,
    thread_root: String,
    actor_id: String,
    actor_handle: String,
    body: String,
    body_truncated: bool,
    file: String,
    line: i64,
    side: String,
    revision: String,
    review_id: String,
}

#[derive(Serialize)]
struct Reviewing {
    repository: String,
    merge_request_id: String,
    number: i64,
    title: String,
    verdict: String,
    actor_id: String,
    actor_handle: String,
    body: String,
    body_truncated: bool,
    comment_id: String,
    review_id: String,
}

/// `closed` and `reopened`: the actor only.
#[derive(Serialize)]
struct Acting {
    repository: String,
    merge_request_id: String,
    number: i64,
    title: String,
    actor_id: String,
    actor_handle: String,
}

#[derive(Serialize)]
struct Merging {
    repository: String,
    merge_request_id: String,
    number: i64,
    title: String,
    source_branch: String,
    target_branch: String,
    source_head: String,
    target_head: String,
    merged_by_id: Option<String>,
    merged_by_handle: String,
    into_default_branch: bool,
    merge_revision: String,
}

impl Fact for Opened {
    fn public(&self) -> anyhow::Result<Option<Public>> {
        let payload = Opening {
            repository: self.repository.clone(),
            merge_request_id: self.merge_request_id.clone(),
            number: self.number,
            title: self.title.clone(),
            source_branch: self.source_branch.clone(),
            target_branch: self.target_branch.clone(),
            author_id: self.author_id.clone(),
            draft: self.draft != 0,
            reviewer_ids: self.reviewer_ids.clone(),
            description: self.description.clone(),
            description_truncated: false,
        };
        public(OPENED, &self.repository, payload, |p| {
            Some((&mut p.description, &mut p.description_truncated))
        })
    }
}

impl Fact for Updated {
    fn public(&self) -> anyhow::Result<Option<Public>> {
        let payload = Updating {
            repository: self.repository.clone(),
            merge_request_id: self.merge_request_id.clone(),
            number: self.number,
            title: self.title.clone(),
            change: self.change.into(),
            actor_id: self.actor_id.clone(),
            actor_handle: self.actor_handle.clone(),
            draft: self.draft != 0,
            reviewer_ids: self.reviewer_ids.clone(),
            added_reviewer_ids: self.added_reviewer_ids.clone(),
            description: self.description.clone(),
            description_truncated: false,
        };
        public(UPDATED, &self.repository, payload, |p| {
            Some((&mut p.description, &mut p.description_truncated))
        })
    }
}

impl Fact for Commented {
    fn public(&self) -> anyhow::Result<Option<Public>> {
        let payload = Commenting {
            repository: self.repository.clone(),
            merge_request_id: self.merge_request_id.clone(),
            number: self.number,
            title: self.title.clone(),
            comment_id: self.comment_id.clone(),
            thread_root: self.thread_root.clone(),
            actor_id: self.actor_id.clone(),
            actor_handle: self.actor_handle.clone(),
            body: self.body.clone(),
            body_truncated: false,
            file: self.file.clone(),
            line: self.line,
            side: self.side.clone(),
            revision: self.revision.clone(),
            review_id: self.review_id.clone(),
        };
        public(COMMENTED, &self.repository, payload, |p| {
            Some((&mut p.body, &mut p.body_truncated))
        })
    }
}

impl Fact for Reviewed {
    fn public(&self) -> anyhow::Result<Option<Public>> {
        let payload = Reviewing {
            repository: self.repository.clone(),
            merge_request_id: self.merge_request_id.clone(),
            number: self.number,
            title: self.title.clone(),
            verdict: self.verdict.clone(),
            actor_id: self.actor_id.clone(),
            actor_handle: self.actor_handle.clone(),
            body: self.body.clone(),
            body_truncated: false,
            comment_id: self.comment_id.clone(),
            review_id: self.review_id.clone(),
        };
        public(REVIEWED, &self.repository, payload, |p| {
            Some((&mut p.body, &mut p.body_truncated))
        })
    }
}

fn acting(
    repository: &str,
    merge_request_id: &str,
    number: i64,
    title: &str,
    actor_id: &str,
    actor_handle: &str,
) -> Acting {
    Acting {
        repository: repository.into(),
        merge_request_id: merge_request_id.into(),
        number,
        title: title.into(),
        actor_id: actor_id.into(),
        actor_handle: actor_handle.into(),
    }
}

impl Fact for Closed {
    fn public(&self) -> anyhow::Result<Option<Public>> {
        let payload = acting(
            &self.repository,
            &self.merge_request_id,
            self.number,
            &self.title,
            &self.actor_id,
            &self.actor_handle,
        );
        public(CLOSED, &self.repository, payload, |_| None)
    }
}

impl Fact for Reopened {
    fn public(&self) -> anyhow::Result<Option<Public>> {
        let payload = acting(
            &self.repository,
            &self.merge_request_id,
            self.number,
            &self.title,
            &self.actor_id,
            &self.actor_handle,
        );
        public(REOPENED, &self.repository, payload, |_| None)
    }
}

impl Fact for Merged {
    fn public(&self) -> anyhow::Result<Option<Public>> {
        let payload = Merging {
            repository: self.repository.clone(),
            merge_request_id: self.merge_request_id.clone(),
            number: self.number,
            title: self.title.clone(),
            source_branch: self.source_branch.clone(),
            target_branch: self.target_branch.clone(),
            source_head: self.source_head.clone(),
            target_head: self.target_head.clone(),
            merged_by_id: self.merged_by_id.clone(),
            merged_by_handle: self.merged_by_handle.clone(),
            into_default_branch: self.into_default_branch,
            merge_revision: self.merge_revision.clone(),
        };
        public(MERGED, &self.repository, payload, |_| None)
    }
}
