//! The job that asks about open savings.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::MissedTickBehavior;

use crate::savings::Savings;

const TICK: Duration = Duration::from_secs(5);

pub(crate) async fn run(savings: Arc<Savings>, mut stop: watch::Receiver<bool>) {
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            _ = stop.changed() => return,
            _ = tick.tick() => {}
        }
        if let Err(e) = savings.ask_due().await {
            tracing::warn!(error = %e.msg, "payments: a pass over the open savings failed");
        }
    }
}
