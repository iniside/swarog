//! The job of the webhooks: works off their facts and does what the pretended provider would do by itself.

use std::time::Duration;

use opsapi::Error;
use tokio::sync::watch;

use crate::facts::Facts;
use crate::fake_sender::FakeSender;

const TICK: Duration = Duration::from_secs(5);

const EMPTY_EVERY: Duration = Duration::from_secs(3600);

const BATCH: u8 = 64;

fn logged<T>(what: &str, done: Result<T, Error>) {
    if let Err(e) = done {
        tracing::warn!(what, error = %e.msg, "payments: a pass of the job of the webhooks failed");
    }
}

pub(crate) async fn run(facts: Facts, sender: FakeSender, mut stop: watch::Receiver<bool>) {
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
