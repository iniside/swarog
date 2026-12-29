//! The job of the webhooks: works off their facts and does what the pretended provider would do by itself.

use std::time::Duration;

use opsapi::Error;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::facts::Facts;
use crate::fake_sender::FakeSender;

const TICK: Duration = Duration::from_secs(5);

const EMPTY_EVERY: Duration = Duration::from_secs(3600);

const BATCH: u8 = 64;

const STOP_GRACE: Duration = Duration::from_secs(5);

pub(crate) struct Worker {
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}

fn logged<T>(what: &str, done: Result<T, Error>) {
    if let Err(e) = done {
        tracing::warn!(what, error = %e.msg, "payments: a pass of the job of the webhooks failed");
    }
}

async fn run(facts: Facts, sender: FakeSender, mut stop: watch::Receiver<bool>) {
    let mut tick = tokio::time::interval(TICK);
    let mut empty = tokio::time::interval(EMPTY_EVERY);
    loop {
        tokio::select! {
            _ = tick.tick() => {
                logged("send", sender.send(BATCH.into()).await);
                logged("work off", facts.work_off(BATCH.into()).await);
            }
            _ = empty.tick() => {
                logged("empty", facts.empty_old().await);
                logged("forget", sender.forget_old().await);
            }
            _ = stop.changed() => return,
        }
    }
}

impl Worker {
    pub(crate) fn spawn(facts: Facts, sender: FakeSender) -> Worker {
        let (stop, stopped) = watch::channel(false);
        let task = tokio::spawn(run(facts, sender, stopped));
        Worker { stop, task }
    }

    pub(crate) async fn stop(self) {
        let _ = self.stop.send(true);
        let abort = self.task.abort_handle();
        if tokio::time::timeout(STOP_GRACE, self.task).await.is_err() {
            abort.abort();
        }
    }
}
