//! Budgeted reads: a read a page decorates with, or falls back from, runs under a time budget (most under
//! [`COUNT_BUDGET`]), and one that fails or misses it marks the page partial ([`request_id::left_out`]), so the
//! shell's stale banner shows and the page leaves the data out, never shows a wrong value. A definite answer (none,
//! empty, not found) is an answer, not a miss: the read gives it as `Ok` and the page is not marked.
//!
//! [`COUNT_BUDGET`]: crate::browse_pages::COUNT_BUDGET

use std::fmt::Display;
use std::future::Future;
use std::time::Duration;

use crate::request_id;

/// What `read` answers within `budget`; none when it fails ([`failed`]) or runs late ([`late`]), which marks the
/// page partial. `what` names the data in the log line ("the locks loreserver holds").
pub(crate) async fn within<T, E: Display>(
    budget: Duration,
    what: &str,
    read: impl Future<Output = Result<T, E>>,
) -> Option<T> {
    match tokio::time::timeout(budget, read).await {
        Ok(Ok(answer)) => Some(answer),
        Ok(Err(error)) => {
            failed(what, &error);
            None
        }
        Err(_) => {
            late(what, budget);
            None
        }
    }
}

/// What `read` answers by `deadline`, a deadline several reads share; none when it fails ([`failed`]) or runs past
/// it, which marks the page partial.
pub(crate) async fn by<T, E: Display>(
    deadline: tokio::time::Instant,
    what: &str,
    read: impl Future<Output = Result<T, E>>,
) -> Option<T> {
    match tokio::time::timeout_at(deadline, read).await {
        Ok(Ok(answer)) => Some(answer),
        Ok(Err(error)) => {
            failed(what, &error);
            None
        }
        Err(_) => {
            tracing::warn!("{what} was not read by the page's deadline");
            request_id::left_out();
            None
        }
    }
}

/// What `read` gives within `budget`, for a read that reports its own failure (through [`failed`]); none when it
/// runs late, which marks the page partial ([`late`]).
pub(crate) async fn in_time<T>(budget: Duration, what: &str, read: impl Future<Output = T>) -> Option<T> {
    match tokio::time::timeout(budget, read).await {
        Ok(answer) => Some(answer),
        Err(_) => {
            late(what, budget);
            None
        }
    }
}

/// A read of `what` failed with `error`: logged, and the page marked partial.
pub(crate) fn failed(what: &str, error: &dyn Display) {
    tracing::warn!("{what} could not be read: {error}");
    request_id::left_out();
}

/// `what` is left out of the page because one of the reads it needs failed or missed its budget (reads gathered
/// under one deadline, each logging its own failure): logged, and the page marked partial.
pub(crate) fn missed(what: &str) {
    tracing::warn!("{what} left out: a read it needs failed or ran late");
    request_id::left_out();
}

/// A read of `what` missed `budget`: logged, and the page marked partial.
pub(crate) fn late(what: &str, budget: Duration) {
    tracing::warn!("{what} was not read within {budget:?}");
    request_id::left_out();
}
