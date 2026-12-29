//! The job that asks about open savings and once an hour tidies up.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::MissedTickBehavior;

use crate::savings::Savings;

const TICK: Duration = Duration::from_secs(5);

const TIDY_EVERY: Duration = Duration::from_secs(3600);

pub(crate) async fn run(savings: Arc<Savings>, mut stop: watch::Receiver<bool>) {
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut tidy = tokio::time::interval(TIDY_EVERY);
    loop {
        tokio::select! {
            biased;
            _ = stop.changed() => return,
            _ = tidy.tick() => {
                if let Err(e) = savings.tidy().await {
                    tracing::warn!(error = %e.msg, "payments: expired cards and old savings wait for the next hour");
                }
                continue;
            }
            _ = tick.tick() => {}
        }
        if let Err(e) = savings.ask_due().await {
            tracing::warn!(error = %e.msg, "payments: a pass over the open savings failed");
        }
    }
}
