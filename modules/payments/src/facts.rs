//! What the webhooks told: kept once per event for 90 days, and worked off by a job. One of a paid payment that nothing here
//! has taken stays until it is taken, as it is the trace of the money.
//!
//! [`Taking::take_on`] is the one place a fact reaches the savings, charges, refunds, disputes and payouts it speaks of.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bus::Bus;
use lifecycle::Ddl;
use opsapi::Error;
use sqlx::{PgConnection, PgPool};

use crate::border::{Mode, ProviderAccount, RefundState, WebhookEvent, WebhookFact};
use crate::charges::refunds;
use crate::registry::internal;
use crate::{charges, methods, payouts, savings};

/// `attempts` counts the claims, so it also tells the holder of the latest one. A fact without `done_at` waits.
const TABLE_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS payments.webhook_facts (
	provider        text        NOT NULL CHECK (provider <> ''),
	account         text        NOT NULL,
	mode            text        NOT NULL CHECK (mode IN ('test', 'live')),
	event_id        text        NOT NULL CHECK (event_id <> ''),
	fact            jsonb       NOT NULL,
	received_at     timestamptz NOT NULL DEFAULT now(),
	done_at         timestamptz,
	attempts        integer     NOT NULL DEFAULT 0,
	next_attempt_at timestamptz NOT NULL DEFAULT now(),
	waits_for       text,
	CONSTRAINT webhook_facts_pkey PRIMARY KEY (provider, account, mode, event_id)
);
"#;

pub(crate) fn with_table(ddl: Ddl) -> Ddl {
    ddl.sql(TABLE_DDL)
        .index(
            "payments.webhook_facts_due_idx",
            "CREATE INDEX webhook_facts_due_idx ON payments.webhook_facts (next_attempt_at) WHERE done_at IS NULL",
        )
        .index(
            "payments.webhook_facts_received_idx",
            "CREATE INDEX webhook_facts_received_idx ON payments.webhook_facts (received_at)",
        )
}

const KEEP_SQL: &str = "\
INSERT INTO payments.webhook_facts (provider, account, mode, event_id, fact) VALUES ($1, $2, $3, $4, $5::jsonb) \
ON CONFLICT (provider, account, mode, event_id) DO NOTHING";

/// Only facts of the providers this build knows, `$1`.
const CLAIM_SQL: &str = "\
WITH due AS ( \
  SELECT provider, account, mode, event_id FROM payments.webhook_facts \
   WHERE done_at IS NULL AND next_attempt_at <= now() AND provider = ANY($1) \
   ORDER BY next_attempt_at LIMIT 1 FOR UPDATE SKIP LOCKED \
) \
UPDATE payments.webhook_facts f SET attempts = f.attempts + 1, next_attempt_at = now() + make_interval(secs => $2) \
  FROM due \
 WHERE (f.provider, f.account, f.mode, f.event_id) = (due.provider, due.account, due.mode, due.event_id) \
RETURNING f.provider, f.account, f.mode, f.event_id, f.fact::text, f.attempts";

/// The label of a card stays with its method only, where it goes with the account.
const DONE_SQL: &str = "\
UPDATE payments.webhook_facts SET done_at = now(), waits_for = NULL, fact = fact #- '{method_updated,card}' \
 WHERE provider = $1 AND account = $2 AND mode = $3 AND event_id = $4 AND attempts = $5 AND done_at IS NULL";

const WAIT_SQL: &str = "\
UPDATE payments.webhook_facts SET next_attempt_at = now() + make_interval(secs => $6), waits_for = $7 \
 WHERE provider = $1 AND account = $2 AND mode = $3 AND event_id = $4 AND attempts = $5 AND done_at IS NULL";

const EMPTY_SQL: &str = "\
WITH old AS ( \
  SELECT ctid FROM payments.webhook_facts WHERE received_at < now() - make_interval(days => $1) \
     AND (done_at IS NOT NULL OR fact #>> '{charge,state}' IS DISTINCT FROM 'succeeded') \
   ORDER BY received_at LIMIT $2 FOR UPDATE SKIP LOCKED \
), gone AS ( \
  DELETE FROM payments.webhook_facts f USING old WHERE f.ctid = old.ctid RETURNING f.done_at \
) \
SELECT count(*), count(*) FILTER (WHERE done_at IS NULL) FROM gone";

const KEPT_DAYS: i32 = 90;

const EMPTY_BATCH: i64 = 500;

/// How long a claimed fact is left to the one who claimed it.
const LEASE: Duration = Duration::from_secs(60);

/// Under [`LEASE`], so nobody works on after it.
const TAKE_LIMIT: Duration = Duration::from_secs(30);

/// How often the label of an unknown card is given: for about a minute.
const LABEL_ATTEMPTS: i32 = 6;

const PAUSE_MAX_SECS: f64 = 3600.0;

/// Seconds until a fact that was not taken is tried again.
fn pause_secs(attempts: i32) -> f64 {
    2f64.powi(attempts.clamp(1, 16) - 1).min(PAUSE_MAX_SECS)
}

/// Keeps what a webhook told; `false` when this event was kept before.
pub(crate) async fn keep(
    pool: &PgPool,
    provider: &str,
    account: &ProviderAccount,
    event: &WebhookEvent,
) -> Result<bool, Error> {
    let fact = serde_json::to_string(&event.fact).map_err(internal)?;
    let written = sqlx::query(KEEP_SQL)
        .bind(provider)
        .bind(&account.id)
        .bind(account.mode.word())
        .bind(&event.event_id)
        .bind(fact)
        .execute(pool)
        .await
        .map_err(internal)?;
    Ok(written.rows_affected() == 1)
}

/// A fact as it is given to be taken, with the account it is true for.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct KeptFact {
    pub provider: String,
    pub account: ProviderAccount,
    pub event_id: String,
    pub fact: WebhookFact,
    /// How often it was given, this time included.
    pub attempts: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Taken {
    /// It has had its effect or can have none; it is not given again.
    Done,
    /// What it did stays, and it is given again as after `NotYet`: the thing it speaks of has not come to its end.
    Until(String),
    /// What it speaks of is not here yet, in words for the operator. It is given again after a growing pause, at most
    /// an hour, until it is 90 days old; one of a paid payment for good.
    NotYet(String),
}

/// Applies a fact to what it speaks of.
///
/// - Everything is written on `conn` and committed together with the end of the fact. After `NotYet` or an error
///   nothing of it stays.
/// - A fact tells the state at the time of its event and events come in any order, so a state that ends nothing is
///   never written over a later one. Where the fact and the kept state disagree, a lookup decides: no provider is
///   asked here, the kept thing is made due for a lookup by a job of its own.
/// - The thing is locked before the first write: a transaction that is numbered and then waits would log its events
///   ahead of those of the lock's holder.
/// - Only a thing kept under the provider and account of the fact is meant.
#[async_trait]
pub(crate) trait TakeFact: Send + Sync {
    async fn take_on(&self, conn: &mut PgConnection, kept: &KeptFact) -> Result<Taken, Error>;
}

/// Gives every kind of fact to the part of the module that keeps what it speaks of.
pub(crate) struct Taking {
    pub(crate) bus: Arc<Bus>,
}

#[async_trait]
impl TakeFact for Taking {
    async fn take_on(&self, conn: &mut PgConnection, kept: &KeptFact) -> Result<Taken, Error> {
        match &kept.fact {
            WebhookFact::Saving { saving_ref } => {
                savings::saving_moved(conn, &kept.provider, &kept.account, saving_ref).await
            }
            WebhookFact::Charge(held) => charges::told(conn, &self.bus, &kept.provider, &kept.account, held).await,
            WebhookFact::Refund(held) => {
                let given_back = (held.state == RefundState::Made).then_some((held.amount, held.currency.as_str()));
                refunds::told(conn, &kept.provider, &kept.account, &held.payment_ref, given_back).await
            }
            WebhookFact::Dispute(held) => {
                refunds::told(conn, &kept.provider, &kept.account, &held.payment_ref, None).await
            }
            WebhookFact::Payout(held) => {
                payouts::told(conn, &self.bus, &kept.provider, &kept.account, held).await?;
                Ok(Taken::Done)
            }
            WebhookFact::MethodRemoved { method_ref } => {
                methods::gone_at_provider(conn, &self.bus, &kept.provider, &kept.account, method_ref).await
            }
            WebhookFact::CustomerRemoved { customer_ref } => {
                methods::customer_deleted(conn, &self.bus, &kept.provider, &kept.account, customer_ref).await
            }
            WebhookFact::MethodUpdated { method_ref, card } => {
                let taken =
                    methods::card_updated(conn, &self.bus, &kept.provider, &kept.account, method_ref, card).await?;
                // A card saved later comes with its label of then: only a lookup that is under way is waited for.
                Ok(if kept.attempts > LABEL_ATTEMPTS {
                    Taken::Done
                } else {
                    taken
                })
            }
        }
    }
}

type ClaimedRow = (String, String, String, String, String, i32);

struct Claimed {
    provider: String,
    account: String,
    mode: String,
    event_id: String,
    fact: String,
    attempts: i32,
}

impl Claimed {
    fn read(&self) -> Result<KeptFact, String> {
        let mode = match self.mode.as_str() {
            "live" => Mode::Live,
            _ => Mode::Test,
        };
        Ok(KeptFact {
            provider: self.provider.clone(),
            account: ProviderAccount {
                id: self.account.clone(),
                mode,
            },
            event_id: self.event_id.clone(),
            fact: serde_json::from_str(&self.fact).map_err(|e| format!("this version cannot read it: {e}"))?,
            attempts: self.attempts,
        })
    }
}

pub(crate) struct Facts {
    pub(crate) pool: PgPool,
    pub(crate) providers: Vec<&'static str>,
    pub(crate) taking: Arc<dyn TakeFact>,
}

impl Facts {
    /// Gives the due facts to be taken, `max` at most; how many were given.
    pub(crate) async fn work_off(&self, max: usize) -> Result<usize, Error> {
        let mut given = 0;
        while given < max {
            let Some(claimed) = self.claim().await? else { break };
            given += 1;
            let answer = match claimed.read() {
                Ok(kept) => tokio::time::timeout(TAKE_LIMIT, self.take(&claimed, &kept))
                    .await
                    .unwrap_or_else(|_| Err(Error::internal("it was not taken in time"))),
                Err(why) => Err(Error::internal(why)),
            };
            let why = match answer {
                Ok(Taken::Done | Taken::Until(_)) => continue,
                Ok(Taken::NotYet(why)) => why,
                Err(e) => {
                    let (provider, event_id) = (&claimed.provider, &claimed.event_id);
                    tracing::warn!(provider, event_id, error = %e.msg, "payments: a fact of a webhook was not taken; trying again");
                    e.msg
                }
            };
            self.fenced(WAIT_SQL, &claimed)
                .bind(pause_secs(claimed.attempts))
                .bind(why)
                .execute(&self.pool)
                .await
                .map_err(internal)?;
        }
        Ok(given)
    }

    async fn claim(&self) -> Result<Option<Claimed>, Error> {
        let row: Option<ClaimedRow> = sqlx::query_as(CLAIM_SQL)
            .bind(&self.providers)
            .bind(LEASE.as_secs_f64())
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        Ok(row.map(|(provider, account, mode, event_id, fact, attempts)| Claimed {
            provider,
            account,
            mode,
            event_id,
            fact,
            attempts,
        }))
    }

    /// `sql` for the fact `claimed`, which touches it only while nobody claimed it since.
    fn fenced<'q>(
        &self,
        sql: &'static str,
        claimed: &'q Claimed,
    ) -> sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments> {
        sqlx::query(sql)
            .bind(&claimed.provider)
            .bind(&claimed.account)
            .bind(&claimed.mode)
            .bind(&claimed.event_id)
            .bind(claimed.attempts)
    }

    async fn take(&self, claimed: &Claimed, kept: &KeptFact) -> Result<Taken, Error> {
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let taken = self.taking.take_on(&mut tx, kept).await?;
        let last = match &taken {
            Taken::Done => Some(self.fenced(DONE_SQL, claimed)),
            Taken::Until(why) => Some(
                self.fenced(WAIT_SQL, claimed)
                    .bind(pause_secs(claimed.attempts))
                    .bind(why),
            ),
            Taken::NotYet(_) => None,
        };
        if let Some(last) = last {
            // Last, for the number of the transaction; without the lease the effect goes back too.
            let ended = last.execute(&mut *tx).await.map_err(internal)?;
            if ended.rows_affected() == 1 {
                tx.commit().await.map_err(internal)?;
            }
        }
        Ok(taken)
    }

    /// Deletes what is older than 90 days, also what nobody took, but no paid payment that was not taken.
    pub(crate) async fn empty_old(&self) -> Result<(), Error> {
        loop {
            let (gone, never_taken): (i64, i64) = sqlx::query_as(EMPTY_SQL)
                .bind(KEPT_DAYS)
                .bind(EMPTY_BATCH)
                .fetch_one(&self.pool)
                .await
                .map_err(internal)?;
            if never_taken > 0 {
                tracing::warn!(
                    never_taken,
                    "payments: facts of webhooks that nobody took in {KEPT_DAYS} days are deleted"
                );
            }
            if gone < EMPTY_BATCH {
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
#[path = "facts_tests.rs"]
mod tests;
