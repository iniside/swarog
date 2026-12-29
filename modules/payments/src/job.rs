//! A job of the module: a loop that runs until it is told to stop. One that ends by itself, a panic included, is
//! logged and leaves the process not ready.

use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures::FutureExt;
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// Under the 5 s `core/app` leaves a module to stop, so the abort still comes.
const STOP_GRACE: Duration = Duration::from_secs(3);

pub(crate) struct Job {
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl Job {
    pub(crate) fn spawn<F>(
        name: &'static str,
        died: Arc<AtomicBool>,
        run: impl FnOnce(watch::Receiver<bool>) -> F,
    ) -> Job
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let (stop, stopped) = watch::channel(false);
        let running = AssertUnwindSafe(run(stopped.clone())).catch_unwind();
        let task = tokio::spawn(async move {
            let ended = running.await;
            if !*stopped.borrow() {
                tracing::error!(job = name, panicked = ended.is_err(), "payments: a job ended by itself");
                died.store(true, Ordering::SeqCst);
            }
        });
        Job { stop, task }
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

#[cfg(test)]
#[path = "job_tests.rs"]
mod tests;
