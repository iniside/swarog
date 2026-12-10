//! The bridge's streams and sweep, run while this process leads. Each registered and granted
//! repository has one `Subscribe` stream over the client's shared channel. Its events are hints:
//! each one asks for a reconcile of its repository, and hints that arrive while one is pending or
//! running are coalesced into a single next reconcile. A stream that (re)opens reconciles its
//! repository once loreserver answered the headers, since loreserver drops the events of a
//! repository with no subscriber. The sweep, every sweep period, lists the granted repositories,
//! closes the streams of the ones gone, opens the new ones, and reconciles every repository: it is
//! the only catch for an event dropped while a stream stays open.
//!
//! A push event is kept per branch until a reconcile of the stream commits it, so two pushes on two
//! branches each name their pusher; the sweep reads a copy of those pushes, so a push the sweep
//! commits first still names its pusher.
//!
//! A push event also names the repository's last pusher: the stream keeps the user of the latest
//! push it heard, and the repository's apply loop, before its next reconcile, writes it to the row's
//! `last_push_by` with `last_push_at` = now(), on a registered and granted row; a later push
//! overwrites the kept one, so the last write wins. The listening loop never writes, so a slow
//! database never stalls the stream; the write never moves the row's generation, which only the
//! reconcile compares and bumps (`reconcile.rs`). A failed write is logged and dropped; the loops
//! go on. Only a push the stream hears is written: one made while the stream is down reaches
//! `lore.branch_pushed` through the sweep but not the row, and a first sighting (a new stream, a
//! fresh schema) leaves the row as it was.
//!
//! The sweep and every stream share one bound of [`CONCURRENT_RECONCILES`] reconciles at once; a
//! reconcile holds its permit over its reads of Lore and its transaction only, never during a
//! backoff sleep, and the listening loop and the last-push write never take one.
//!
//! A failed subscribe, stream or reconcile retries with the catalog's backoff (1 s doubling to
//! 30 s); a failed sweep is tried again after that backoff, never later than the sweep period. A
//! setup error (the token refused) ends a sweep at the first repository that meets it and is tried
//! again after the sweep period, the only time the token cache asks the mint again.

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use bus::Bus;
use lore_wire::lore::notification::{event, Event};
use sqlx::PgPool;
use tokio::sync::{Notify, Semaphore};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::catalog::{FIRST_BACKOFF, MAX_BACKOFF};
use crate::client::LoreClient;
use crate::leader::Health;
use crate::reconcile::{reconcile, Hint, CONCURRENT_RECONCILES};
use crate::service::to_hex;
use crate::store::RepositoryId;
use crate::token::is_setup_error;

/// What the streams and the sweep share: the state's pool and bus, the client to loreserver and
/// the bound on concurrent reconciles.
struct Shared {
    pool: PgPool,
    bus: Arc<Bus>,
    lore: LoreClient,
    bound: Semaphore,
    /// The first wait before a failed hinted reconcile is asked for again; it doubles up to
    /// [`MAX_BACKOFF`].
    first_retry: Duration,
}

/// One repository's pending reconcile and what its stream and reconciles did.
#[derive(Default)]
pub(crate) struct Activity {
    wake: Notify,
    /// A reconcile is asked for and has not started yet.
    pending: AtomicBool,
    /// The latest push the stream reported on each branch, by branch id, until a stream reconcile
    /// commits it.
    pushes: Mutex<BTreeMap<Vec<u8>, Hint>>,
    /// The user of the latest push heard, until the apply loop writes it as the last push.
    last_pusher: Mutex<Option<String>>,
    /// Stream events received.
    hints: AtomicUsize,
    /// Reconciles the stream asked for that ended without an error.
    reconciles: AtomicUsize,
    /// The stream has its headers and has not ended since.
    open: AtomicBool,
    /// Times the stream got its headers.
    opens: AtomicUsize,
    /// Why the stream last ended or failed to open.
    last_error: Mutex<Option<String>>,
}

impl Activity {
    /// Asks for one reconcile; one already pending absorbs it.
    fn ask(&self) {
        self.pending.store(true, Ordering::SeqCst);
        self.wake.notify_one();
    }

    fn heard(&self, event: &Event) {
        if let Some(hint) = hint_of(event) {
            *self.last_pusher.lock().unwrap_or_else(|e| e.into_inner()) = Some(hint.pushed_by.clone());
            self.lock_pushes().insert(hint.branch.clone(), hint);
        }
        self.hints.fetch_add(1, Ordering::SeqCst);
        self.ask();
    }

    fn lock_pushes(&self) -> std::sync::MutexGuard<'_, BTreeMap<Vec<u8>, Hint>> {
        self.pushes.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The pushes heard and not yet committed by a stream reconcile, left in place.
    fn pushes(&self) -> Vec<Hint> {
        self.lock_pushes().values().cloned().collect()
    }

    pub(crate) fn hints(&self) -> usize {
        self.hints.load(Ordering::SeqCst)
    }

    /// Pushes heard and not yet committed by a stream reconcile.
    #[cfg(test)]
    pub(crate) fn held_pushes(&self) -> usize {
        self.lock_pushes().len()
    }

    pub(crate) fn reconciles(&self) -> usize {
        self.reconciles.load(Ordering::SeqCst)
    }

    fn opened(&self) {
        self.open.store(true, Ordering::SeqCst);
        self.opens.fetch_add(1, Ordering::SeqCst);
    }

    fn ended(&self, error: &anyhow::Error) {
        self.open.store(false, Ordering::SeqCst);
        *self.last_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(format!("{error:#}"));
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open.load(Ordering::SeqCst)
    }

    pub(crate) fn opens(&self) -> usize {
        self.opens.load(Ordering::SeqCst)
    }

    pub(crate) fn last_error(&self) -> Option<String> {
        self.last_error.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    #[cfg(test)]
    pub(crate) fn pending(&self) -> bool {
        self.pending.load(Ordering::SeqCst)
    }
}

/// The push a stream event reports, when it reports one.
fn hint_of(event: &Event) -> Option<Hint> {
    match &event.event {
        Some(event::Event::BranchPushed(pushed)) => Some(Hint {
            branch: pushed.branch.to_vec(),
            revision: pushed.revision.to_vec(),
            pushed_by: pushed.user_id.clone(),
            revision_number: pushed.revision_number,
        }),
        _ => None,
    }
}

struct Follower {
    activity: Arc<Activity>,
    task: JoinHandle<()>,
}

/// The streams of this process's lead, by repository, as the admin page reads them.
#[derive(Default)]
pub(crate) struct StreamBoard(Mutex<BTreeMap<RepositoryId, Arc<Activity>>>);

impl StreamBoard {
    fn map(&self) -> MutexGuard<'_, BTreeMap<RepositoryId, Arc<Activity>>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn snapshot(&self) -> Vec<(RepositoryId, Arc<Activity>)> {
        self.map().iter().map(|(id, activity)| (*id, activity.clone())).collect()
    }

    #[cfg(test)]
    pub(crate) fn show(&self, repository: RepositoryId, activity: Arc<Activity>) {
        self.map().insert(repository, activity);
    }
}

/// The open streams, one per granted repository; dropping it closes them all.
pub(crate) struct Streams {
    shared: Arc<Shared>,
    followers: BTreeMap<RepositoryId, Follower>,
    /// Holds an entry per follower while the follower lives.
    board: Arc<StreamBoard>,
    /// Confines the sweep to these repositories; `None` (every granted repository) outside tests.
    scope: Option<BTreeSet<RepositoryId>>,
    /// Reconciles the sweeps started.
    swept: usize,
}

impl Streams {
    pub(crate) fn new(pool: PgPool, bus: Arc<Bus>, lore: LoreClient, board: Arc<StreamBoard>) -> Streams {
        let bound = Semaphore::new(CONCURRENT_RECONCILES);
        let shared = Arc::new(Shared { pool, bus, lore, bound, first_retry: FIRST_BACKOFF });
        Streams { shared, followers: BTreeMap::new(), board, scope: None, swept: 0 }
    }

    /// Hinted reconciles that wait `first_retry` after their first failure, so a test can order a
    /// sweep before the retry without racing the clock. Set before any stream opens.
    #[cfg(test)]
    pub(crate) fn first_retry(mut self, first_retry: Duration) -> Streams {
        Arc::get_mut(&mut self.shared).expect("set before any stream opens").first_retry = first_retry;
        self
    }

    /// A sweep that sees only `repositories`, so a test's sweep leaves other tests' rows alone.
    #[cfg(test)]
    pub(crate) fn scoped(mut self, repositories: impl IntoIterator<Item = RepositoryId>) -> Streams {
        self.scope = Some(repositories.into_iter().collect());
        self
    }

    /// The activity of `repository`'s stream, while it has one.
    #[cfg(test)]
    pub(crate) fn activity(&self, repository: &RepositoryId) -> Option<Arc<Activity>> {
        self.followers.get(repository).map(|follower| follower.activity.clone())
    }

    /// Reconciles the sweeps started.
    #[cfg(test)]
    pub(crate) fn swept(&self) -> usize {
        self.swept
    }

    /// Sweeps every `sweep` period, records each complete sweep in `health`, and tries a failed
    /// one again after the backoff, never later than the period.
    pub(crate) async fn run(&mut self, sweep: Duration, health: &Health) -> Infallible {
        let mut retry = FIRST_BACKOFF;
        loop {
            match self.sweep().await {
                Ok(()) => {
                    health.swept();
                    retry = FIRST_BACKOFF;
                    tokio::time::sleep(sweep).await;
                }
                Err(e) => {
                    let wait = if is_setup_error(&e) { sweep } else { retry.min(sweep) };
                    tracing::warn!(error = %format!("{e:#}"), retry_in = ?wait, "lore bridge: the sweep failed");
                    tokio::time::sleep(wait).await;
                    retry = (retry * 2).min(MAX_BACKOFF);
                }
            }
        }
    }

    /// One sweep: closes the streams of repositories no longer granted, opens one for each new
    /// granted repository, and reconciles every granted repository with the pushes its stream
    /// heard. Complete when every reconcile succeeded; a failed one is logged and the others still
    /// run, except a setup error, which every other repository would meet too: it ends the sweep
    /// and is returned, for the one warning of the pass.
    pub(crate) async fn sweep(&mut self) -> anyhow::Result<()> {
        let listed = self.granted().await?;
        let board = self.board.clone();
        self.followers.retain(|repository, follower| {
            if follower.task.is_finished() {
                tracing::error!(repository = %to_hex(repository), "lore bridge: a repository's stream task ended; reopening it");
                board.map().remove(repository);
                return false;
            }
            if listed.contains(repository) {
                return true;
            }
            board.map().remove(repository);
            tracing::info!(
                repository = %to_hex(repository),
                hints = follower.activity.hints(),
                reconciles = follower.activity.reconciles(),
                "lore bridge: the repository is gone; closing its stream"
            );
            follower.task.abort();
            false
        });
        for repository in &listed {
            self.open(*repository);
        }
        let shared = &self.shared;
        let mut failed = 0;
        for repository in &listed {
            let pushes = self.followers.get(repository).map(|follower| follower.activity.pushes()).unwrap_or_default();
            self.swept += 1;
            if let Err(e) = reconcile(&shared.bound, &shared.pool, &shared.bus, &shared.lore, repository, &pushes).await {
                if is_setup_error(&e) {
                    return Err(e);
                }
                failed += 1;
                tracing::warn!(
                    repository = %to_hex(repository),
                    error = %format!("{e:#}"),
                    "lore bridge: the sweep's reconcile failed"
                );
            }
        }
        if failed > 0 {
            anyhow::bail!("lore bridge: {failed} of {} repositories failed to reconcile", listed.len());
        }
        Ok(())
    }

    /// Opens `repository`'s stream unless it has one.
    pub(crate) fn open(&mut self, repository: RepositoryId) {
        let shared = &self.shared;
        self.followers.entry(repository).or_insert_with(|| {
            let activity = Arc::new(Activity::default());
            let task = tokio::spawn(follow(shared.clone(), repository, activity.clone()));
            self.board.map().insert(repository, activity.clone());
            Follower { activity, task }
        });
    }

    /// The registered and granted repositories, within the scope.
    async fn granted(&self) -> anyhow::Result<BTreeSet<RepositoryId>> {
        let rows: Vec<Vec<u8>> = sqlx::query_scalar("SELECT id FROM lore.repositories WHERE granted")
            .fetch_all(&self.shared.pool)
            .await?;
        Ok(rows
            .into_iter()
            .filter_map(|id| RepositoryId::try_from(id).ok())
            .filter(|id| self.scope.as_ref().is_none_or(|scope| scope.contains(id)))
            .collect())
    }
}

impl Drop for Streams {
    fn drop(&mut self) {
        let mut board = self.board.map();
        for (repository, follower) in &self.followers {
            follower.task.abort();
            if board.get(repository).is_some_and(|shown| Arc::ptr_eq(shown, &follower.activity)) {
                board.remove(repository);
            }
        }
    }
}

/// One repository's stream and the reconciles it asks for, until aborted.
async fn follow(shared: Arc<Shared>, repository: RepositoryId, activity: Arc<Activity>) {
    let (never, _) = tokio::join!(listen(&shared, &repository, &activity), apply(&shared, &repository, &activity));
    match never {}
}

/// Keeps `repository`'s stream open, asking for a reconcile once each (re)open has its headers and
/// on each event.
async fn listen(shared: &Shared, repository: &RepositoryId, activity: &Activity) -> Infallible {
    let mut retry = FIRST_BACKOFF;
    loop {
        let opened = Instant::now();
        let ended = match shared.lore.subscribe(repository).await {
            Ok(mut stream) => {
                activity.opened();
                activity.ask();
                loop {
                    match stream.message().await {
                        Ok(Some(event)) => activity.heard(&event),
                        Ok(None) => break anyhow::anyhow!("lore: the Subscribe stream ended"),
                        Err(status) => break anyhow::anyhow!("lore: Subscribe: {:?}: {}", status.code(), status.message()),
                    }
                }
            }
            Err(e) => e,
        };
        activity.ended(&ended);
        if opened.elapsed() >= MAX_BACKOFF {
            retry = FIRST_BACKOFF;
        }
        tracing::warn!(
            repository = %to_hex(repository),
            error = %format!("{ended:#}"),
            retry_in = ?retry,
            "lore bridge: reopening the repository's stream"
        );
        tokio::time::sleep(retry).await;
        retry = (retry * 2).min(MAX_BACKOFF);
    }
}

/// Writes `by`'s push as `repository`'s last push, dated now (after the stream's reconcile that was
/// running when the stream heard it), on a registered and granted row; the last write wins. A failure is
/// logged, never returned: the loops go on.
async fn write_last_push(pool: &PgPool, repository: &RepositoryId, by: &str) {
    let written = sqlx::query(
        "UPDATE lore.repositories SET last_push_at = now(), last_push_by = $2 WHERE id = $1 AND granted",
    )
    .bind(&repository[..])
    .bind(by)
    .execute(pool)
    .await;
    if let Err(e) = written {
        tracing::warn!(
            repository = %to_hex(repository),
            error = %format!("{e:#}"),
            "lore bridge: writing the repository's last push failed"
        );
    }
}

/// Runs the reconciles `repository`'s stream asks for, one at a time, each after writing the last
/// push heard since the one before; a failed reconcile is asked for again after the backoff.
async fn apply(shared: &Shared, repository: &RepositoryId, activity: &Activity) -> Infallible {
    let mut retry = shared.first_retry;
    loop {
        activity.wake.notified().await;
        activity.pending.store(false, Ordering::SeqCst);
        let pusher = activity.last_pusher.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(by) = pusher {
            write_last_push(&shared.pool, repository, &by).await;
        }
        let taken = std::mem::take(&mut *activity.lock_pushes());
        let pushes: Vec<Hint> = taken.values().cloned().collect();
        match reconcile(&shared.bound, &shared.pool, &shared.bus, &shared.lore, repository, &pushes).await {
            Ok(_) => {
                retry = shared.first_retry;
                activity.reconciles.fetch_add(1, Ordering::SeqCst);
            }
            Err(e) => {
                tracing::warn!(
                    repository = %to_hex(repository),
                    error = %format!("{e:#}"),
                    retry_in = ?retry,
                    "lore bridge: a hinted reconcile failed"
                );
                {
                    // A push heard since the take is newer than the taken one of its branch.
                    let mut kept = activity.lock_pushes();
                    for (branch, hint) in taken {
                        kept.entry(branch).or_insert(hint);
                    }
                }
                tokio::time::sleep(retry).await;
                retry = (retry * 2).min(MAX_BACKOFF);
                activity.ask();
            }
        }
    }
}
