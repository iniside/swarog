//! Sends partial refunds and records the provider's word on them. A refund is marked `sent` in a transaction of
//! its own under the order's lock before the provider is called, so whoever takes that lock later knows that it
//! may have gone out. From then on it is looked up by its id before it is sent again, and only `Service::look_up`
//! says that it was surely not made.

use std::future::Future;
use std::time::Duration;

use bus::Bus;
use opsapi::Error;
use sqlx::PgConnection;

use crate::card_shares::queue_card_share_on;
use crate::partial_refund_events::tell_settled_on;
use crate::partial_refunds::{parse_state, PartialRefund, PartialRefundState};
use crate::payments::{
    PartRefusal, PaymentProvider, ProviderError, ProviderRefund, RefundQuery, RefundRequest, RefundStanding,
};
use crate::refund_problems::settle_attention_on;
use crate::refunds::{backoff_secs, in_lane, Lane, MAX_JOB_ATTEMPTS};
use crate::service::{internal, Service};

/// Longer than the three provider calls one attempt makes at most.
pub(crate) const REFUND_LEASE: Duration = Duration::from_secs(120);

const PROVIDER_CALL_TIMEOUT: Duration = Duration::from_secs(30);

/// How often a refund the provider accepted and did not finish is looked up; its event usually comes first.
const CONFIRM_POLL: Duration = Duration::from_secs(300);

/// How long after its call ended a request may still reach the provider.
const LATE_SEND_GRACE: Duration = Duration::from_secs(120);

const CLAIM_SQL: &str = concat!(
    "WITH due AS ( \
       SELECT id FROM store.partial_refunds WHERE state IN ('pending', 'sent') AND next_attempt_at <= now() AND ",
    in_lane!("provider"),
    " ORDER BY next_attempt_at LIMIT 1 FOR UPDATE SKIP LOCKED \
     ) \
     UPDATE store.partial_refunds r SET attempts = r.attempts + 1, generation = r.generation + 1, \
            next_attempt_at = now() + make_interval(secs => $1), updated_at = now() \
       FROM due WHERE r.id = due.id \
     RETURNING r.id, r.order_id, r.provider, r.payment_ref, store.provider_share(r.id), r.currency, r.state, \
               r.provider_ref, r.attempts, r.generation"
);

const CLAIM_PARKED_SQL: &str = "\
UPDATE store.partial_refunds r SET generation = r.generation + 1 WHERE r.id = $1 AND r.state = 'parked' \
RETURNING r.id, r.order_id, r.provider, r.payment_ref, store.provider_share(r.id), r.currency, r.state, \
          r.provider_ref, r.attempts, r.generation";

pub(crate) const LOCK_ORDER_SQL: &str = "SELECT state FROM store.orders WHERE id = $1 FOR NO KEY UPDATE";

const WHOLE_OPEN_SQL: &str = "SELECT COALESCE(store.standing_whole_refund($1, $2) <> 'done', false)";

/// When each refund was last marked as sent, right before its request.
pub(crate) const REFUND_SENDS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.partial_refund_sends (
	refund_id    text        CONSTRAINT partial_refund_sends_pkey PRIMARY KEY REFERENCES store.partial_refunds (id),
	last_sent_at timestamptz NOT NULL
);
"#;

const MARK_SENT_SQL: &str = "\
WITH sent AS ( \
  UPDATE store.partial_refunds SET state = 'sent', updated_at = now() WHERE id = $1 RETURNING id \
) \
INSERT INTO store.partial_refund_sends (refund_id, last_sent_at) SELECT id, clock_timestamp() FROM sent \
ON CONFLICT (refund_id) DO UPDATE SET last_sent_at = EXCLUDED.last_sent_at";

const NONE_ON_ITS_WAY_SQL: &str = "\
SELECT COALESCE((SELECT last_sent_at <= now() - make_interval(secs => $2) \
                   FROM store.partial_refund_sends WHERE refund_id = $1), false)";

const FAIL_SQL: &str = "\
UPDATE store.partial_refunds SET state = 'failed', generation = generation + 1, last_error = $3, updated_at = now() \
 WHERE id = $1 AND generation = $2 AND state <> 'done'";

const RETRY_SQL: &str = "\
UPDATE store.partial_refunds SET last_error = $3, next_attempt_at = now() + make_interval(secs => $4), \
       updated_at = now() \
 WHERE id = $1 AND generation = $2 AND state IN ('pending', 'sent')";

const PARK_SQL: &str = "\
UPDATE store.partial_refunds SET state = 'parked', last_error = $3, updated_at = now() \
 WHERE id = $1 AND generation = $2 AND state = 'sent'";

const STANDING_ROW_SQL: &str = "\
SELECT state, provider_ref IS NOT NULL, payment_ref, store.provider_share(id), currency \
  FROM store.partial_refunds WHERE id = $1 FOR UPDATE";

const RECORD_STANDING_SQL: &str = "\
UPDATE store.partial_refunds SET state = $2, provider_ref = $3, last_error = $4, generation = generation + 1, \
       attempts = CASE WHEN $2 = 'sent' THEN 0 ELSE attempts END, \
       next_attempt_at = CASE WHEN $2 = 'sent' THEN now() + make_interval(secs => $5) ELSE next_attempt_at END, \
       updated_at = now() \
 WHERE id = $1";

const TAKE_BACK_SQL: &str = "\
UPDATE store.partial_refunds SET state = 'parked', generation = generation + 1, updated_at = now(), \
       last_error = 'the provider holds this refund, which had failed' \
 WHERE id = ANY($1) AND state = 'failed'";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ClaimedRefund {
    pub(crate) id: String,
    pub(crate) order_id: String,
    provider: String,
    payment_ref: String,
    /// The provider's share; zero when the gift card gives all of it back.
    amount: i64,
    currency: String,
    pub(crate) state: PartialRefundState,
    provider_ref: Option<String>,
    attempts: i32,
    generation: i32,
}

type ClaimTuple = (
    String,
    String,
    String,
    String,
    i64,
    String,
    String,
    Option<String>,
    i32,
    i32,
);

impl ClaimedRefund {
    fn request(&self) -> RefundRequest {
        RefundRequest {
            order_id: self.order_id.clone(),
            payment_ref: self.payment_ref.clone(),
            amount: self.amount,
            currency: self.currency.clone(),
            idempotency_key: self.id.clone(),
        }
    }
}

fn claimed(row: ClaimTuple) -> Result<ClaimedRefund, Error> {
    let (id, order_id, provider, payment_ref, amount, currency, state, provider_ref, attempts, generation) = row;
    Ok(ClaimedRefund {
        id,
        order_id,
        provider,
        payment_ref,
        amount,
        currency,
        state: parse_state(&state)?,
        provider_ref,
        attempts,
        generation,
    })
}

/// What one attempt learned. `NotMade` and `NotSent` say that no money moved or will move; `Unclear` says nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RefundAnswer {
    Held(ProviderRefund),
    NotMade(String),
    NotSent(String),
    Unclear(String),
    /// It may not be sent again and its last request may still arrive; ends with `LATE_SEND_GRACE`.
    Waiting(String),
    /// Nothing is left to record: the row moved under another hand, was failed as it may no longer be sent, or was made by
    /// the gift card alone.
    Settled,
}

/// What a lookup says of a refund that was ever sent.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Lookup {
    Held(ProviderRefund),
    /// The provider holds none and no request can still be on its way.
    NotMade,
    /// The provider holds none now; the last request may still arrive.
    NotYet,
    Unknown(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sending {
    First,
    Again,
    /// Sent before and not to be sent again, for this reason.
    Barred(&'static str),
    Stopped,
}

/// Runs one provider lookup within its time; every failure is only an unknown answer.
pub(crate) async fn looked_up<T>(call: impl Future<Output = Result<T, ProviderError>>) -> Result<T, String> {
    match tokio::time::timeout(PROVIDER_CALL_TIMEOUT, call).await {
        Ok(answer) => answer.map_err(|e| e.to_string()),
        Err(_) => Err("the payment provider did not answer in time".into()),
    }
}

/// The state the provider's word moves a refund to, `None` when it changes nothing. A refund taken as never made
/// that the provider holds after all is parked: its money counts as spent again and an operator sees it.
fn next_state(now: PartialRefundState, accepted: bool, said: &RefundStanding) -> Option<PartialRefundState> {
    use PartialRefundState::{Done, Failed, Parked, Pending, Sent};
    match (now, said) {
        (Pending | Sent | Parked, RefundStanding::Made) => Some(Done),
        (Pending | Sent | Parked, RefundStanding::Pending) => Some(Sent),
        (Pending | Sent | Parked | Done, RefundStanding::Failed(_)) => Some(Failed),
        (Failed, RefundStanding::Made | RefundStanding::Pending) if !accepted => Some(Parked),
        _ => None,
    }
}

fn state_name(state: PartialRefundState) -> &'static str {
    match state {
        PartialRefundState::Pending => "pending",
        PartialRefundState::Sent => "sent",
        PartialRefundState::Done => "done",
        PartialRefundState::Failed => "failed",
        PartialRefundState::Parked => "parked",
    }
}

pub(crate) async fn lock_order_on(conn: &mut PgConnection, order_id: &str) -> Result<String, Error> {
    sqlx::query_scalar(LOCK_ORDER_SQL)
        .bind(order_id)
        .fetch_one(conn)
        .await
        .map_err(internal)
}

async fn fail_on(bus: &Bus, conn: &mut PgConnection, refund: &ClaimedRefund, why: &str) -> Result<(), Error> {
    let failed = sqlx::query(FAIL_SQL)
        .bind(&refund.id)
        .bind(refund.generation)
        .bind(why)
        .execute(&mut *conn)
        .await
        .map_err(internal)?
        .rows_affected();
    if failed == 1 {
        tell_settled_on(bus, conn, std::slice::from_ref(&refund.id)).await?;
    }
    settle_attention_on(conn, &refund.order_id).await
}

/// Marks the refund as sent. When its order may no longer be refunded, one that was never sent is failed and one
/// that was is barred. A refund already marked must have been looked up and not found. The caller commits before it
/// calls the provider.
pub(crate) async fn start_sending_on(
    bus: &Bus,
    conn: &mut PgConnection,
    refund: &ClaimedRefund,
) -> Result<Sending, Error> {
    // Each check is a statement of its own after the lock, so it sees what the lock's last holder committed.
    let order_state = lock_order_on(conn, &refund.order_id).await?;
    let state: Option<String> =
        sqlx::query_scalar("SELECT state FROM store.partial_refunds WHERE id = $1 AND generation = $2 FOR UPDATE")
            .bind(&refund.id)
            .bind(refund.generation)
            .fetch_optional(&mut *conn)
            .await
            .map_err(internal)?;
    let sending = match state.as_deref() {
        Some("pending") => Sending::First,
        Some("sent") => Sending::Again,
        _ => return Ok(Sending::Stopped),
    };
    let whole: bool = sqlx::query_scalar(WHOLE_OPEN_SQL)
        .bind(&refund.provider)
        .bind(&refund.payment_ref)
        .fetch_one(&mut *conn)
        .await
        .map_err(internal)?;
    let refused = match order_state.as_str() {
        "paid" | "fulfilled" if whole => Some("a refund of the whole payment was requested"),
        "paid" | "fulfilled" => None,
        "chargeback" => Some("the payment was charged back"),
        _ => Some("the order is no longer paid"),
    };
    if let Some(why) = refused {
        if sending == Sending::Again {
            return Ok(Sending::Barred(why));
        }
        fail_on(bus, conn, refund, &format!("{why}; this refund was not made")).await?;
        return Ok(Sending::Stopped);
    }
    sqlx::query(MARK_SENT_SQL)
        .bind(&refund.id)
        .execute(conn)
        .await
        .map_err(internal)?;
    Ok(sending)
}

/// Records how the provider says one of the store's refunds stands. It takes the order's lock.
pub(crate) async fn record_standing_on(
    bus: &Bus,
    conn: &mut PgConnection,
    order_id: &str,
    refund_id: &str,
    held: &ProviderRefund,
) -> Result<(), Error> {
    lock_order_on(conn, order_id).await?;
    let (state, accepted, payment_ref, amount, currency): (String, bool, String, i64, String) =
        sqlx::query_as(STANDING_ROW_SQL)
            .bind(refund_id)
            .fetch_one(&mut *conn)
            .await
            .map_err(internal)?;
    let now = parse_state(&state)?;
    let Some(mut next) = next_state(now, accepted, &held.standing) else {
        return Ok(());
    };
    let same = held.payment_ref == payment_ref && held.amount == amount && held.currency == currency;
    let error = if !same {
        next = PartialRefundState::Parked;
        Some(format!(
            "the provider holds this refund as {} {} of {}",
            held.amount, held.currency, held.payment_ref
        ))
    } else if now == PartialRefundState::Failed {
        Some("the provider holds this refund, which was taken as not made".to_owned())
    } else {
        match &held.standing {
            RefundStanding::Failed(why) => Some(format!("the provider could not make the refund: {why}")),
            RefundStanding::Pending => Some("the provider has not confirmed the refund yet".to_owned()),
            RefundStanding::Made => None,
        }
    };
    if matches!(next, PartialRefundState::Failed | PartialRefundState::Parked) {
        tracing::warn!(order_id, refund_id, state = state_name(next), error = ?error, "store: a partial refund needs an operator");
    }
    sqlx::query(RECORD_STANDING_SQL)
        .bind(refund_id)
        .bind(state_name(next))
        .bind(&held.provider_ref)
        .bind(error)
        .bind(CONFIRM_POLL.as_secs_f64())
        .execute(&mut *conn)
        .await
        .map_err(internal)?;
    if next == PartialRefundState::Done {
        queue_card_share_on(conn, refund_id).await?;
    }
    if matches!(next, PartialRefundState::Done | PartialRefundState::Failed) {
        tell_settled_on(bus, conn, &[refund_id.to_owned()]).await?;
    }
    settle_attention_on(conn, order_id).await
}

/// Parks refunds that had failed before the provider was asked and that it says stand after all: their money counts
/// as spent again and an operator sees them. Only a lookup may say so, an event can be older than the failure. The
/// caller holds the order's lock and settles its attention.
pub(crate) async fn take_back_on(conn: &mut PgConnection, refund_ids: &[String]) -> Result<(), Error> {
    if refund_ids.is_empty() {
        return Ok(());
    }
    sqlx::query(TAKE_BACK_SQL)
        .bind(refund_ids)
        .execute(conn)
        .await
        .map_err(internal)?;
    Ok(())
}

impl Service {
    /// Sends and looks up due partial refunds of the lane, one claimed row at a time, until none is due or `max` ran.
    pub(crate) async fn drain_partial_refunds_of(&self, lane: Lane, max: usize) -> Result<usize, Error> {
        let mut ran = 0;
        while ran < max {
            let Some(refund) = self.claim_partial_refund_of(lane).await? else {
                break;
            };
            let answer = self.attempt_partial_refund(&refund).await?;
            self.record_partial_refund(&refund, answer).await?;
            ran += 1;
        }
        Ok(ran)
    }

    pub(crate) async fn claim_partial_refund_of(&self, lane: Lane) -> Result<Option<ClaimedRefund>, Error> {
        let row: Option<ClaimTuple> = sqlx::query_as(CLAIM_SQL)
            .bind(REFUND_LEASE.as_secs_f64())
            .bind(lane.word())
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        row.map(claimed).transpose()
    }

    pub(crate) async fn start_sending(&self, refund: &ClaimedRefund) -> Result<Sending, Error> {
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let sending = start_sending_on(&self.bus, &mut tx, refund).await?;
        tx.commit().await.map_err(internal)?;
        Ok(sending)
    }

    /// Looks a refund that was ever sent up at the provider. It alone turns "the provider holds none" into "surely
    /// not made", which frees the part.
    async fn look_up(&self, provider: &dyn PaymentProvider, refund: &ClaimedRefund) -> Result<Lookup, Error> {
        if provider.refunds_at_once() {
            // It has its answer to a key at once and for good, so asking again is the lookup.
            let again = tokio::time::timeout(PROVIDER_CALL_TIMEOUT, provider.refund_part(&refund.request())).await;
            return Ok(match again {
                Ok(Ok(held)) => Lookup::Held(held),
                Ok(Err(PartRefusal::Refused(_))) => Lookup::NotMade,
                Ok(Err(PartRefusal::Unclear(m))) => Lookup::Unknown(m),
                Err(_) => Lookup::Unknown("the payment provider did not answer in time".into()),
            });
        }
        // Read before the provider is asked: a request may land between an early lookup and a late judgement.
        let none_on_its_way: bool = sqlx::query_scalar(NONE_ON_ITS_WAY_SQL)
            .bind(&refund.id)
            .bind((PROVIDER_CALL_TIMEOUT + LATE_SEND_GRACE).as_secs_f64())
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        let query = RefundQuery {
            refund_id: refund.id.clone(),
            payment_ref: refund.payment_ref.clone(),
        };
        Ok(match looked_up(provider.find_refund(&query)).await {
            Ok(Some(held)) => Lookup::Held(held),
            Ok(None) if refund.provider_ref.is_some() => {
                Lookup::Unknown("the provider no longer finds a refund it had accepted".to_owned())
            }
            Ok(None) if none_on_its_way => Lookup::NotMade,
            Ok(None) => Lookup::NotYet,
            Err(m) => Lookup::Unknown(m),
        })
    }

    pub(crate) async fn attempt_partial_refund(&self, refund: &ClaimedRefund) -> Result<RefundAnswer, Error> {
        if refund.amount == 0 {
            self.make_by_card(refund).await?;
            return Ok(RefundAnswer::Settled);
        }
        let sent = refund.state == PartialRefundState::Sent;
        let Some(provider) = self.holder(&refund.provider) else {
            let m = format!("payment provider {:?} is not registered", refund.provider);
            return Ok(if sent {
                RefundAnswer::Unclear(m)
            } else {
                RefundAnswer::NotSent(m)
            });
        };
        let mut not_made = false;
        if sent {
            match self.look_up(provider.as_ref(), refund).await? {
                Lookup::Held(held) => return Ok(RefundAnswer::Held(held)),
                Lookup::Unknown(m) => return Ok(RefundAnswer::Unclear(m)),
                Lookup::NotMade => not_made = true,
                Lookup::NotYet => {}
            }
        }
        let sending = self.start_sending(refund).await?;
        match sending {
            Sending::First | Sending::Again => {}
            Sending::Barred(why) if not_made => {
                return Ok(RefundAnswer::NotMade(format!("{why}; this refund was not made")));
            }
            Sending::Barred(why) => {
                return Ok(RefundAnswer::Waiting(format!(
                    "{why}; this refund is not sent again, its last request may still arrive"
                )));
            }
            Sending::Stopped => return Ok(RefundAnswer::Settled),
        }
        let call = tokio::time::timeout(PROVIDER_CALL_TIMEOUT, provider.refund_part(&refund.request())).await;
        Ok(match call {
            Err(_) => RefundAnswer::Unclear("the payment provider did not answer in time".into()),
            Ok(Ok(held)) => RefundAnswer::Held(held),
            Ok(Err(PartRefusal::Unclear(m))) => RefundAnswer::Unclear(m),
            // The refused request was the only one.
            Ok(Err(PartRefusal::Refused(m))) if sending == Sending::First => RefundAnswer::NotMade(m),
            // The refusal is of this request only; the one before it may have landed since, or still land.
            Ok(Err(PartRefusal::Refused(m))) => match self.look_up(provider.as_ref(), refund).await? {
                Lookup::Held(held) => RefundAnswer::Held(held),
                Lookup::NotMade => RefundAnswer::NotMade(m),
                Lookup::NotYet => RefundAnswer::Unclear(m),
                Lookup::Unknown(unknown) => RefundAnswer::Unclear(unknown),
            },
        })
    }

    pub(crate) async fn record_partial_refund(
        &self,
        refund: &ClaimedRefund,
        answer: RefundAnswer,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let last = refund.attempts >= MAX_JOB_ATTEMPTS;
        match answer {
            RefundAnswer::Settled => return Ok(()),
            RefundAnswer::Held(held) => {
                record_standing_on(&self.bus, &mut tx, &refund.order_id, &refund.id, &held).await?
            }
            RefundAnswer::NotMade(m) => {
                lock_order_on(&mut tx, &refund.order_id).await?;
                fail_on(&self.bus, &mut tx, refund, &m).await?;
            }
            RefundAnswer::NotSent(m) if last => {
                lock_order_on(&mut tx, &refund.order_id).await?;
                fail_on(&self.bus, &mut tx, refund, &m).await?;
            }
            RefundAnswer::Unclear(m) if last => {
                lock_order_on(&mut tx, &refund.order_id).await?;
                sqlx::query(PARK_SQL)
                    .bind(&refund.id)
                    .bind(refund.generation)
                    .bind(&m)
                    .execute(&mut *tx)
                    .await
                    .map_err(internal)?;
                settle_attention_on(&mut tx, &refund.order_id).await?;
            }
            RefundAnswer::NotSent(m) | RefundAnswer::Unclear(m) | RefundAnswer::Waiting(m) => {
                sqlx::query(RETRY_SQL)
                    .bind(&refund.id)
                    .bind(refund.generation)
                    .bind(&m)
                    .bind(backoff_secs(refund.attempts))
                    .execute(&mut *tx)
                    .await
                    .map_err(internal)?;
            }
        }
        tx.commit().await.map_err(internal)
    }

    /// Looks a parked refund up again and records what the provider says. It never sends: a refund the provider
    /// surely does not hold, once no request can still be on its way, is failed and frees its part.
    pub(crate) async fn look_up_parked_refund(&self, refund_id: &str) -> Result<PartialRefund, Error> {
        let row: Option<ClaimTuple> = sqlx::query_as(CLAIM_PARKED_SQL)
            .bind(refund_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        let Some(refund) = row.map(claimed).transpose()? else {
            return Err(Error::conflict("only a parked refund is looked up again"));
        };
        let found = match self.holder(&refund.provider) {
            Some(provider) => self.look_up(provider.as_ref(), &refund).await?,
            None => Lookup::Unknown(format!("payment provider {:?} is not registered", refund.provider)),
        };
        let mut tx = self.pool.begin().await.map_err(internal)?;
        lock_order_on(&mut tx, &refund.order_id).await?;
        let unknown = match found {
            Lookup::Held(held) => {
                record_standing_on(&self.bus, &mut tx, &refund.order_id, &refund.id, &held).await?;
                None
            }
            Lookup::NotMade => {
                fail_on(&self.bus, &mut tx, &refund, "the provider holds no such refund").await?;
                None
            }
            Lookup::NotYet => {
                Some("the provider does not hold this refund yet; look again in a few minutes".to_owned())
            }
            Lookup::Unknown(m) => Some(m),
        };
        if let Some(m) = unknown {
            sqlx::query("UPDATE store.partial_refunds SET last_error = $3 WHERE id = $1 AND generation = $2")
                .bind(&refund.id)
                .bind(refund.generation)
                .bind(&m)
                .execute(&mut *tx)
                .await
                .map_err(internal)?;
        }
        let state: String = sqlx::query_scalar("SELECT state FROM store.partial_refunds WHERE id = $1")
            .bind(&refund.id)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(PartialRefund {
            id: refund.id,
            state: parse_state(&state)?,
        })
    }

    /// The order of the store's own refund behind a provider's event; `None` for a refund the store did not ask for.
    pub(crate) async fn order_of_refund(&self, provider: &str, held: &ProviderRefund) -> Result<Option<String>, Error> {
        let Some(refund_id) = &held.refund_id else {
            return Ok(None);
        };
        sqlx::query_scalar("SELECT order_id FROM store.partial_refunds WHERE id = $1 AND provider = $2")
            .bind(refund_id)
            .bind(provider)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)
    }
}
