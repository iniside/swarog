//! The totals of a product on the event log. `opinions.recount_product` sends every change in its own
//! transaction (`schema`); here is the topic's history policy and the sending of totals that were changed by
//! a release that did not send them.

use opsapi::Error;
use sqlx::PgPool;

use crate::service::{internal, Service};

/// Most products whose totals one transaction sends.
const SEND_BATCH: i64 = 64;

/// `asyncevents.append_event` in SQL skips the typed emit that would record the topic's history policy.
pub(crate) async fn seed_history_contract(pool: &PgPool) -> anyhow::Result<()> {
    let contract = opinionsevents::TOTALS_CHANGED.contract();
    let (policy, days) = match contract.history {
        bus::HistoryPolicy::MinRetention { days } => ("min_retention", i32::try_from(days)?),
        bus::HistoryPolicy::KeepForever => ("keep_forever", 7),
    };
    sqlx::query("SELECT asyncevents.ensure_history_contract($1, $2, $3, $4)")
        .bind(contract.topic)
        .bind(i32::try_from(contract.version)?)
        .bind(policy)
        .bind(days)
        .execute(pool)
        .await?;
    Ok(())
}

impl Service {
    /// Sends the totals whose newest revision was not sent, only those of `products` when it is given, and
    /// answers how many it sent.
    pub(crate) async fn send_unsent_totals(&self, products: Option<&[String]>) -> Result<usize, Error> {
        let mut all = 0;
        loop {
            let sent: i64 = sqlx::query_scalar("SELECT opinions.send_unsent_totals($1, $2)")
                .bind(SEND_BATCH)
                .bind(products)
                .fetch_one(&self.pool)
                .await
                .map_err(internal)?;
            all += sent as usize;
            if sent == 0 {
                return Ok(all);
            }
        }
    }
}

#[cfg(test)]
#[path = "totals_tests.rs"]
mod tests;
