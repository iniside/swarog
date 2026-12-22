//! What a repository's watchers hear: a push to its default branch and a merge request opened or made
//! ready. The transaction that records the change queues one `lorehub.watch_notices` row
//! ([`queue_tx`]) when the repository has a watcher, with no remote call. A worker started in `start`
//! claims due rows, asks authz which watchers read the repository now and emits
//! `lorehub.watch_notified` for one page of at most `MAX_WATCH_RECIPIENTS` watchers in the
//! transaction that moves the row past them, or deletes it after the last. A claim leases its row
//! under a token; a worker whose claim another one took emits nothing. An unreachable authz leaves
//! the row queued, dropped after [`MAX_AGE`], and never sent unchecked.
//!
//! The event is emitted directly, not through `event_log::record`: it is no fact about the
//! repository, so it is in neither `lorehub.events` nor a webhook.

use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::{Duration, Instant};

use accountsapi::Directory;
use authzapi::{AuthzQuery, Principal, PrincipalKind};
use bus::{AnyTx, Bus, Delivery, Error as BusError};
use futures::future::BoxFuture;
use futures::FutureExt;
use lorehubevents::{WatchNotified, MAX_WATCH_RECIPIENTS, WATCH_MERGE_REQUEST_OPENED, WATCH_PUSHED};
use opsapi::Error;
use reviewevents::Change;
use sqlx::{PgConnection, PgPool};
use tokio::task::JoinHandle;

use crate::catalog::{CatalogState, KIND};
use crate::locks::anonymous;
use crate::service::{from_hex, holds, internal, to_hex, READ};
use crate::store::RepositoryId;

/// `AfterRegistration`: a merge request opened before this module's first boot is no news.
pub(crate) const REVIEW_OPENED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "lorehub.review-opened.v1",
    start: bus::StartPosition::AfterRegistration,
};

/// As [`REVIEW_OPENED_SUB`].
pub(crate) const REVIEW_UPDATED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "lorehub.review-updated.v1",
    start: bus::StartPosition::AfterRegistration,
};

/// The `/readyz` check that is red until the worker runs and once its loop died.
pub(crate) const READY_CHECK: &str = "lorehub-watch-notices";

const POLL_INTERVAL: Duration = Duration::from_secs(5);
/// Bounds each authz and accounts call; the lease outlasts a renewal due and one call more.
const CALL_TIMEOUT: Duration = Duration::from_secs(10);
const LEASE: Duration = Duration::from_secs(60);
pub(crate) const RENEW_AFTER: Duration = Duration::from_secs(15);
const BACKOFF_BASE: Duration = Duration::from_secs(5);
const BACKOFF_MAX: Duration = Duration::from_secs(300);
const MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
const PAGES_PER_PASS: usize = 64;

/// One change to tell the watchers of `repository` about.
pub(crate) struct Notice<'a> {
    /// The id every repeat of the same change carries; `None` draws one.
    pub(crate) id: Option<&'a str>,
    pub(crate) repository: &'a RepositoryId,
    pub(crate) kind: &'static str,
    pub(crate) actor: Option<&'a str>,
    pub(crate) subject: &'a str,
    pub(crate) number: i64,
    pub(crate) title: &'a str,
    pub(crate) branch_name: &'a str,
    /// The users who hear of it another way or did it themselves.
    pub(crate) excluded: Vec<&'a str>,
}

/// Queues `notice` when its repository is granted and watched; a notice already queued stays as it is.
pub(crate) async fn queue_tx(conn: &mut PgConnection, notice: &Notice<'_>) -> Result<(), sqlx::Error> {
    let excluded: Vec<String> = notice.excluded.iter().map(|id| id.to_lowercase()).collect();
    sqlx::query(
        "INSERT INTO lorehub.watch_notices \
         (id, repository, kind, actor, subject, number, title, branch_name, excluded) \
         SELECT coalesce($1, gen_random_uuid()::text), r.id, $3, $4, $5, $6, $7, $8, $9 \
           FROM lorehub.repositories r \
          WHERE r.id = $2 AND r.granted \
            AND EXISTS (SELECT 1 FROM lorehub.repository_watches w WHERE w.repository = r.id) \
            FOR KEY SHARE OF r \
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(notice.id)
    .bind(&notice.repository[..])
    .bind(notice.kind)
    .bind(notice.actor)
    .bind(notice.subject)
    .bind(notice.number)
    .bind(notice.title)
    .bind(notice.branch_name)
    .bind(excluded)
    .execute(conn)
    .await?;
    Ok(())
}

/// Queues the notice of a push to the default branch; any other push gives none.
pub(crate) async fn queue_push_tx(
    conn: &mut PgConnection,
    repository: &RepositoryId,
    pushed: &lorehubevents::BranchPushed,
) -> Result<(), sqlx::Error> {
    if !pushed.on_default_branch {
        return Ok(());
    }
    let notice = Notice {
        id: None,
        repository,
        kind: WATCH_PUSHED,
        actor: pushed.pushed_by.as_deref(),
        subject: &pushed.head,
        number: 0,
        title: "",
        branch_name: &pushed.branch_name,
        excluded: pushed.pushed_by.iter().map(String::as_str).collect(),
    };
    queue_tx(conn, &notice).await
}

/// Queues the notice of a merge request that is ready for review, under its own id, so one merge
/// request is one notice whatever is delivered again.
async fn queue_merge_request(
    mut delivery: Delivery<'_>,
    repository: &str,
    (id, number, title): (&str, i64, &str),
    actor: &str,
    excluded: Vec<&str>,
) -> Result<(), BusError> {
    // review took the id from a lorehub repository, so a malformed one names none.
    let Some(repository) = from_hex(repository) else {
        return Ok(());
    };
    let notice = Notice {
        id: Some(id),
        repository: &repository,
        kind: WATCH_MERGE_REQUEST_OPENED,
        actor: Some(actor),
        subject: id,
        number,
        title,
        branch_name: "",
        excluded,
    };
    let conn = delivery.tx.downcast::<PgConnection>()?;
    queue_tx(conn, &notice).await.map_err(BusError::transport)
}

/// A draft tells nobody; the author and the named reviewers hear of it from review.
pub(crate) fn on_review_opened(delivery: Delivery<'_>, e: reviewevents::Opened) -> BoxFuture<'_, Result<(), BusError>> {
    Box::pin(async move {
        if e.draft != 0 {
            return Ok(());
        }
        let mut excluded = vec![e.author_id.as_str()];
        excluded.extend(e.reviewer_ids.iter().map(String::as_str));
        let request = (e.merge_request_id.as_str(), e.number, e.title.as_str());
        queue_merge_request(delivery, &e.repository, request, &e.author_id, excluded).await
    })
}

/// Only a draft made ready is news to a watcher.
pub(crate) fn on_review_updated(
    delivery: Delivery<'_>,
    e: reviewevents::Updated,
) -> BoxFuture<'_, Result<(), BusError>> {
    Box::pin(async move {
        if e.change != Change::Ready {
            return Ok(());
        }
        let mut excluded = vec![e.author_id.as_str(), e.actor_id.as_str()];
        excluded.extend(e.reviewer_ids.iter().map(String::as_str));
        let request = (e.merge_request_id.as_str(), e.number, e.title.as_str());
        queue_merge_request(delivery, &e.repository, request, &e.actor_id, excluded).await
    })
}

/// A queued notice as a worker claimed it.
#[derive(sqlx::FromRow)]
pub(crate) struct Claimed {
    pub(crate) id: String,
    repository: Vec<u8>,
    repository_name: String,
    kind: String,
    actor: Option<String>,
    subject: String,
    number: i64,
    title: String,
    branch_name: String,
    excluded: Vec<String>,
    /// The last watcher an earlier page covered; empty on the first.
    after_user: String,
    claim: String,
    attempts: i32,
}

/// What one claimed page came to.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// Every watcher was covered; the row is gone.
    Done,
    /// This page was sent; the row is due again for the next.
    More,
    /// authz failed; the row is due again after a backoff.
    Retry,
    /// Another claim took the row, or it is gone with its repository; nothing was sent.
    Lost,
}

/// One page's result: who hears of it, and the last watcher it covered when more may follow.
pub(crate) struct Page {
    pub(crate) recipients: Vec<String>,
    pub(crate) next: Option<String>,
}

pub(crate) struct Notices {
    pub(crate) pool: PgPool,
    pub(crate) bus: Arc<Bus>,
    pub(crate) query: Arc<dyn AuthzQuery>,
    pub(crate) users: Arc<dyn Directory>,
    pub(crate) public_client: Option<String>,
    /// How long a page asks authz before it renews its lease: [`RENEW_AFTER`], shorter in tests.
    pub(crate) renew_after: Duration,
}

impl Notices {
    /// Drops the notices older than [`MAX_AGE`], then sends due pages until none is due or
    /// [`PAGES_PER_PASS`] ran; answers each page's notice and outcome.
    pub(crate) async fn run_pass(&self) -> Result<Vec<(String, Outcome)>, Error> {
        let stale: Vec<(String, Vec<u8>, i32)> = sqlx::query_as(
            "DELETE FROM lorehub.watch_notices WHERE queued_at < now() - make_interval(secs => $1) \
             RETURNING id, repository, attempts",
        )
        .bind(MAX_AGE.as_secs_f64())
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        for (notice, repository, attempts) in stale {
            tracing::warn!(%notice, repository = %to_hex(&repository), attempts, "lorehub: a watch notice unsent for 24 hours was dropped");
        }
        let mut outcomes = Vec::new();
        for _ in 0..PAGES_PER_PASS {
            let Some(claimed) = self.claim().await? else {
                break;
            };
            let outcome = self.send_page(&claimed).await?;
            outcomes.push((claimed.id, outcome));
        }
        Ok(outcomes)
    }

    /// Claims the next due notice under a new token: it is not due again for [`LEASE`].
    pub(crate) async fn claim(&self) -> Result<Option<Claimed>, Error> {
        sqlx::query_as(
            "UPDATE lorehub.watch_notices n SET not_before = now() + make_interval(secs => $1), \
                    attempts = n.attempts + 1, claim = gen_random_uuid() \
               FROM lorehub.repositories r \
              WHERE r.id = n.repository \
                AND n.id = (SELECT id FROM lorehub.watch_notices WHERE not_before <= now() \
                             ORDER BY not_before, id LIMIT 1 FOR UPDATE SKIP LOCKED) \
             RETURNING n.id, n.repository, r.name AS repository_name, n.kind, n.actor, n.subject, n.number, \
                       n.title, n.branch_name, n.excluded, n.after_user, n.claim::text, n.attempts",
        )
        .bind(LEASE.as_secs_f64())
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)
    }

    pub(crate) async fn send_page(&self, claimed: &Claimed) -> Result<Outcome, Error> {
        let Some(page) = self.page(claimed).await? else {
            return Ok(Outcome::Lost);
        };
        let page = match page {
            Ok(page) => page,
            Err(e) => return self.retry(claimed, e).await,
        };
        let actor_handle = match claimed.actor.as_deref() {
            Some(actor) if !page.recipients.is_empty() => self.handle_of(actor).await,
            _ => String::new(),
        };
        let mut tx = self.pool.begin().await.map_err(internal)?;
        if !self.settle_tx(&mut tx, claimed, &page, actor_handle).await? {
            return Ok(Outcome::Lost);
        }
        tx.commit().await.map_err(internal)?;
        Ok(if page.next.is_some() {
            Outcome::More
        } else {
            Outcome::Done
        })
    }

    /// The claim's next watchers and which of them read the repository now: all of them on one answer
    /// when the anonymous client does. `None` once another claim took the row; the inner error is authz's.
    async fn page(&self, claimed: &Claimed) -> Result<Option<Result<Page, Error>>, Error> {
        let watchers: Vec<String> = sqlx::query_scalar(
            "SELECT user_id FROM lorehub.repository_watches \
              WHERE repository = $1 AND user_id > $2 AND lower(user_id) <> ALL($3) \
              ORDER BY user_id LIMIT $4",
        )
        .bind(&claimed.repository)
        .bind(&claimed.after_user)
        .bind(&claimed.excluded)
        .bind(MAX_WATCH_RECIPIENTS as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        let next = watchers
            .last()
            .filter(|_| watchers.len() == MAX_WATCH_RECIPIENTS)
            .cloned();
        let repository = to_hex(&claimed.repository);
        if watchers.is_empty() {
            return Ok(Some(Ok(Page {
                recipients: watchers,
                next,
            })));
        }
        if let Some(client) = anonymous(self.public_client.as_ref()) {
            match self.reads(client, &repository).await {
                Ok(true) => {
                    return Ok(Some(Ok(Page {
                        recipients: watchers,
                        next,
                    })))
                }
                Ok(false) => {}
                Err(e) => return Ok(Some(Err(e))),
            }
        }
        let mut renewed = Instant::now();
        let mut recipients = Vec::new();
        for id in watchers {
            let watcher = Principal {
                kind: PrincipalKind::User,
                id: id.clone(),
            };
            match self.reads(watcher, &repository).await {
                Ok(true) => recipients.push(id),
                Ok(false) => {}
                Err(e) => return Ok(Some(Err(e))),
            }
            if renewed.elapsed() >= self.renew_after {
                if !self.delay(claimed, LEASE).await? {
                    return Ok(None);
                }
                renewed = Instant::now();
            }
        }
        Ok(Some(Ok(Page { recipients, next })))
    }

    async fn reads(&self, principal: Principal, repository: &str) -> Result<bool, Error> {
        let asked = self
            .query
            .actions(principal, KIND.to_string(), Some(repository.to_string()));
        match tokio::time::timeout(CALL_TIMEOUT, asked).await {
            Ok(held) => Ok(holds(&held?, READ)),
            Err(_) => Err(Error::unavailable("authz: actions timed out")),
        }
    }

    /// Moves the row past `page`, or deletes it after the last one, and emits the page's event; false,
    /// writing nothing, once another claim took the row or it is gone.
    pub(crate) async fn settle_tx(
        &self,
        conn: &mut PgConnection,
        claimed: &Claimed,
        page: &Page,
        actor_handle: String,
    ) -> Result<bool, Error> {
        let settled = match &page.next {
            Some(last) => sqlx::query(
                "UPDATE lorehub.watch_notices SET after_user = $3, not_before = now(), attempts = 0, claim = NULL \
                 WHERE id = $1 AND claim = $2::uuid",
            )
            .bind(&claimed.id)
            .bind(&claimed.claim)
            .bind(last),
            None => sqlx::query("DELETE FROM lorehub.watch_notices WHERE id = $1 AND claim = $2::uuid")
                .bind(&claimed.id)
                .bind(&claimed.claim),
        };
        let rows = settled.execute(&mut *conn).await.map_err(internal)?.rows_affected();
        if rows != 1 {
            return Ok(false);
        }
        if page.recipients.is_empty() {
            return Ok(true);
        }
        let event = WatchNotified {
            notice_id: claimed.id.clone(),
            kind: claimed.kind.clone(),
            repository: to_hex(&claimed.repository),
            repository_name: claimed.repository_name.clone(),
            actor_handle,
            subject: claimed.subject.clone(),
            number: claimed.number,
            title: claimed.title.clone(),
            branch_name: claimed.branch_name.clone(),
            recipient_ids: page.recipients.clone(),
        };
        self.bus
            .emit_tx(AnyTx::new(&mut *conn), &lorehubevents::WATCH_NOTIFIED, &event)
            .await
            .map_err(internal)?;
        Ok(true)
    }

    async fn retry(&self, claimed: &Claimed, e: Error) -> Result<Outcome, Error> {
        let delay = backoff(claimed.attempts);
        tracing::warn!(
            notice = %claimed.id,
            repository = %to_hex(&claimed.repository),
            attempts = claimed.attempts,
            retry_in_secs = delay.as_secs(),
            error = %e.msg,
            "lorehub: authz did not say who reads a watched repository"
        );
        Ok(if self.delay(claimed, delay).await? {
            Outcome::Retry
        } else {
            Outcome::Lost
        })
    }

    /// Makes the claimed row due after `delay` (a renewed lease or a backoff); false once another claim
    /// took it or it is gone.
    async fn delay(&self, claimed: &Claimed, delay: Duration) -> Result<bool, Error> {
        let delayed = sqlx::query(
            "UPDATE lorehub.watch_notices SET not_before = now() + make_interval(secs => $3) \
             WHERE id = $1 AND claim = $2::uuid",
        )
        .bind(&claimed.id)
        .bind(&claimed.claim)
        .bind(delay.as_secs_f64())
        .execute(&self.pool)
        .await
        .map_err(internal)?;
        Ok(delayed.rows_affected() == 1)
    }

    /// `actor`'s handle, empty when accounts does not know it or cannot answer: a notice names no actor
    /// rather than waiting on accounts.
    async fn handle_of(&self, actor: &str) -> String {
        let asked = self.users.users_by_id(vec![actor.to_string()]);
        match tokio::time::timeout(CALL_TIMEOUT, asked).await {
            Ok(Ok(found)) => found
                .into_iter()
                .find(|user| user.user_id.eq_ignore_ascii_case(actor))
                .map(|user| user.handle)
                .unwrap_or_default(),
            Ok(Err(e)) => {
                tracing::warn!(%actor, error = %e.msg, "lorehub: a watch notice's actor lookup failed; it names none");
                String::new()
            }
            Err(_) => {
                tracing::warn!(%actor, "lorehub: a watch notice's actor lookup timed out; it names none");
                String::new()
            }
        }
    }
}

pub(crate) fn backoff(attempts: i32) -> Duration {
    let doublings = attempts.saturating_sub(1).clamp(0, 16) as u32;
    BACKOFF_BASE.saturating_mul(1 << doublings).min(BACKOFF_MAX)
}

async fn run_loop(notices: Arc<Notices>) {
    let mut ticker = tokio::time::interval(POLL_INTERVAL);
    loop {
        ticker.tick().await;
        if let Err(e) = notices.run_pass().await {
            tracing::error!(error = %e.msg, "lorehub: a watch notice pass failed");
        }
    }
}

/// Runs the worker on its own task, `state` green while it does. Aborting the task is a safe stop: a
/// page in flight rolls back and is due again when its lease ends.
pub(crate) fn spawn(notices: Arc<Notices>, state: Arc<CatalogState>) -> JoinHandle<()> {
    supervise(run_loop(notices), state)
}

/// `work`, which never ends, on its own task; `state` turns red when it panics or returns.
pub(crate) fn supervise<F>(work: F, state: Arc<CatalogState>) -> JoinHandle<()>
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    state.set(Ok(()));
    tokio::spawn(async move {
        let _ = AssertUnwindSafe(work).catch_unwind().await;
        tracing::error!("lorehub: the watch notice loop died");
        state.set(Err("lorehub watch notice loop died".into()));
    })
}
