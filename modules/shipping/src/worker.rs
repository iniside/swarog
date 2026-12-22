//! A background task that runs one pass every few seconds until it is stopped.

use std::future::Future;
use std::time::Duration;

use opsapi::Error;
use tokio::sync::watch;
use tokio::task::JoinHandle;

const TICK: Duration = Duration::from_secs(5);
const STOP_GRACE: Duration = Duration::from_secs(5);

pub(crate) struct Worker {
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl Worker {
    /// `what` names a pass in the log when it fails; the next one runs all the same.
    pub(crate) fn spawn<F, Fut>(what: &'static str, pass: F) -> Worker
    where
        F: Fn() -> Fut + Send + 'static,
        Fut: Future<Output = Result<usize, Error>> + Send,
    {
        let (stop, mut stopped) = watch::channel(false);
        let task = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(TICK);
            loop {
                tokio::select! {
                    _ = ticker.tick() => {}
                    changed = stopped.changed() => {
                        if changed.is_err() || *stopped.borrow() {
                            return;
                        }
                    }
                }
                if let Err(e) = pass().await {
                    tracing::warn!(error = %e.msg, "shipping: a {what} pass failed");
                }
            }
        });
        Worker { stop, task }
    }

    /// Lets the pass that runs end within the grace, then aborts it.
    pub(crate) async fn stop(self) {
        let _ = self.stop.send(true);
        let abort = self.task.abort_handle();
        if tokio::time::timeout(STOP_GRACE, self.task).await.is_err() {
            abort.abort();
        }
    }
}
