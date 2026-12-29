//! The job that asks the providers to remove what is out of use: methods, the customers of deleted accounts, and the
//! customers that starts without a page may have left there.
//!
//! Only the provider's `Ok` ends a removal, and it is `Ok` also for what is gone already, so one whose answer was lost is
//! asked for again by the same reference. Every other answer, a refusal included, is tried again after a growing pause
//! without an end. A customer that may be lost and is not found is looked for once more after six hours, as the search of a
//! provider can lag behind (`payments.lost_customer_asked`).

use std::sync::Arc;
use std::time::Duration;

use opsapi::Error;
use sqlx::PgPool;
use tokio::sync::watch;
use tokio::time::MissedTickBehavior;

use crate::border::{Mode, ProviderAccount};
use crate::registry::{internal, Registry};
use crate::savings_schema::may_have_lost_a_customer;

const TICK: Duration = Duration::from_secs(5);

const BATCH: i64 = 20;

/// Claims what is due: a claim counts the try and sets the next one, so nobody else asks meanwhile.
///
/// A customer waits until nothing of it is open at the provider: a charge without an answer is looked up by its customer.
/// **Whatever else holds one up is asked for in its part of `waiting`.** A saving that was given up holds nothing up: its page is over, and
/// the customer takes a card saved on it along.
///
/// A lost customer is looked for an hour after the start was given up: by then no request of it is on its way and the
/// provider's search mostly knows what it made.
const CLAIM_SQL: &str = concat!(
    "\
WITH waiting AS ( \
  SELECT 'method' AS kind, id, provider, account, mode, method_ref AS reference \
    FROM payments.methods WHERE state = 'removing' \
  UNION ALL \
  SELECT 'customer', c.id, c.provider, c.account, c.mode, c.customer_ref \
    FROM payments.customers c WHERE c.state = 'removing' \
     AND NOT EXISTS (SELECT 1 FROM payments.savings s \
                      WHERE s.user_id = c.user_id AND s.customer_id = c.id AND (s.state IN ('starting', 'open') OR ",
    may_have_lost_a_customer!(),
    ")) \
     AND NOT EXISTS (SELECT 1 FROM payments.methods m \
                      WHERE m.user_id = c.user_id AND m.customer_id = c.id AND m.state <> 'removed') \
     AND NOT EXISTS (SELECT 1 FROM payments.charges h \
                      WHERE h.user_id = c.user_id AND h.state IN ('waiting', 'needs_customer') \
                        AND (h.provider, h.account, h.mode) = (c.provider, c.account, c.mode)) \
  UNION ALL \
  SELECT 'lost_customer', s.id, s.provider, s.account, s.mode, s.id FROM payments.savings s \
   WHERE s.settled_at <= now() - interval '1 hour' AND ",
    may_have_lost_a_customer!(),
    "), due AS ( \
  SELECT w.id FROM waiting w LEFT JOIN payments.removal_tries t ON t.id = w.id \
   WHERE w.provider = ANY ($1) AND (t.id IS NULL OR t.next_try_at <= now()) \
   ORDER BY t.next_try_at NULLS FIRST LIMIT $2 \
), claimed AS ( \
  INSERT INTO payments.removal_tries AS t (id) SELECT id FROM due ORDER BY id \
  ON CONFLICT (id) DO UPDATE SET tries = t.tries + 1, \
     next_try_at = now() + least(interval '1 minute' * power(2, least(t.tries, 10)), interval '6 hours') \
   WHERE t.next_try_at <= now() \
  RETURNING t.id, t.last_error \
) \
SELECT w.kind, w.id, w.provider, w.account, w.mode, w.reference, claimed.last_error FROM waiting w JOIN claimed USING (id)"
);

#[derive(sqlx::FromRow)]
struct Due {
    kind: String,
    id: String,
    provider: String,
    account: String,
    mode: String,
    /// `None` for a customer the provider never named; the saving itself for a customer that may be lost.
    reference: Option<String>,
    /// Of the last try.
    last_error: Option<String>,
}

/// Whether the provider refused, by the text [`Removals::ask`] gives an error.
fn refused(why: &str) -> bool {
    why.starts_with("Refused(")
}

pub(crate) struct Removals {
    pub(crate) registry: Arc<Registry>,
}

impl Removals {
    fn pool(&self) -> &PgPool {
        &self.registry.pool
    }

    /// Asks for the removals that are due; how many.
    pub(crate) async fn remove_due(&self) -> Result<usize, Error> {
        let providers: Vec<&str> = self.registry.kinds.iter().map(|k| k.name()).collect();
        let due: Vec<Due> = sqlx::query_as(CLAIM_SQL)
            .bind(providers)
            .bind(BATCH)
            .fetch_all(self.pool())
            .await
            .map_err(internal)?;
        for removal in &due {
            let Due { kind, id, provider, .. } = removal;
            let lost = kind == "lost_customer";
            let (statement, why) = match self.ask(removal).await {
                Ok(true) if lost => (
                    "SELECT payments.lost_customer_asked($1, true) WHERE $2::text IS NULL",
                    None,
                ),
                Ok(false) if lost => (
                    "SELECT payments.lost_customer_asked($1, false) WHERE $2::text IS NULL",
                    None,
                ),
                Ok(_) => ("SELECT payments.removal_done($1) WHERE $2::text IS NULL", None),
                Err(why) => {
                    if !(lost && refused(&why)) {
                        tracing::warn!(kind, id, provider, error = %why, "payments: a removal at the provider waits on");
                    } else if !removal.last_error.as_deref().is_some_and(refused) {
                        tracing::warn!(
                            saving = id, provider, error = %why,
                            "payments: the provider refuses to look for a customer that a saving without an answer may have \
                             left there. Give the key the right to search for and delete customers, or find the customer in \
                             the provider's dashboard by the metadata payments_saving, which is the id of the saving, and \
                             delete it there. Until a search is answered, the removal is given up on the page \
                             Charges, or the saving is 90 days old, the provider's account cannot be changed here. This is not logged again"
                        );
                    }
                    (
                        "UPDATE payments.removal_tries SET last_error = $2 WHERE id = $1",
                        Some(why),
                    )
                }
            };
            sqlx::query(statement)
                .bind(&removal.id)
                .bind(why)
                .execute(self.pool())
                .await
                .map_err(internal)?;
        }
        Ok(due.len())
    }

    /// Whether it is surely gone.
    async fn ask(&self, removal: &Due) -> Result<bool, String> {
        let Some(reference) = &removal.reference else {
            return Ok(true);
        };
        let account = ProviderAccount {
            id: removal.account.clone(),
            mode: Mode::of(&removal.mode).ok_or_else(|| format!("unknown mode {:?}", removal.mode))?,
        };
        let armed = self.registry.of(&removal.provider, &account).await.map_err(|e| e.msg)?;
        let asked = match removal.kind.as_str() {
            "method" => armed.provider.remove_method(reference).await.map(|()| true),
            "lost_customer" => armed.provider.remove_lost_customer(reference).await,
            _ => armed.provider.remove_customer(reference).await.map(|()| true),
        };
        asked.map_err(|e| format!("{e:?}"))
    }
}

pub(crate) async fn run(removals: Removals, mut stop: watch::Receiver<bool>) {
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            _ = stop.changed() => return,
            _ = tick.tick() => {}
        }
        if let Err(e) = removals.remove_due().await {
            tracing::warn!(error = %e.msg, "payments: a pass over the removals failed");
        }
    }
}

#[cfg(test)]
#[path = "removals_tests.rs"]
mod tests;
