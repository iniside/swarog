//! The fake provider's partial refunds: each is a row of its own, and a session whose parts add up to its amount
//! reads as `refunded`, as a real provider reports the charge.

use opsapi::Error;
use sqlx::PgConnection;
use storeevents::RefundReason;

use crate::fake::{
    reversal, session_method, unavailable, EventType, FakeProvider, Payload, SessionRow, PAYMENT_PREFIX,
};
use crate::payments::{
    PartRefusal, ProviderError, ProviderRefund, RefundQuery, RefundRequest, RefundStanding, SignedWebhook,
};
use crate::service::internal;

/// `refund_id` is the store's id, null for a refund made outside the store.
pub(crate) const FAKE_PARTS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.fake_partial_refunds (
	id         text        CONSTRAINT fake_partial_refunds_pkey PRIMARY KEY DEFAULT 'fpr_' || gen_random_uuid()::text,
	refund_id  text        CONSTRAINT fake_partial_refunds_refund_id_key UNIQUE,
	session_id text        NOT NULL,
	amount     bigint      NOT NULL CHECK (amount > 0),
	currency   text        NOT NULL,
	state      text        NOT NULL CHECK (state IN ('pending', 'made', 'failed')),
	failure    text,
	created_at timestamptz NOT NULL DEFAULT now(),
	updated_at timestamptz NOT NULL DEFAULT now()
);
"#;

const LOCK_SESSION_SQL: &str = concat!(
    "SELECT s.id, s.order_id, s.amount, s.currency, s.state, true, ",
    session_method!("s.id"),
    " FROM store.fake_sessions s WHERE s.id = $1 FOR UPDATE"
);

const PART_SQL: &str = "\
SELECT id, refund_id, session_id, amount, currency, state, failure FROM store.fake_partial_refunds \
 WHERE refund_id = $1 AND session_id = $2";

const PARTS_SQL: &str = "\
SELECT id, refund_id, session_id, amount, currency, state, failure FROM store.fake_partial_refunds \
 WHERE session_id = $1 \
UNION ALL \
SELECT r.reversal_ref, NULL, s.id, s.amount, s.currency, 'made', NULL \
  FROM store.fake_refunds r JOIN store.fake_sessions s ON s.id = r.session_id \
 WHERE s.id = $1 AND r.reversal_ref IS NOT NULL";

const RETURNED_SQL: &str = "\
SELECT COALESCE(sum(amount), 0)::bigint FROM store.fake_partial_refunds WHERE session_id = $1 AND state <> 'failed'";

const INSERT_SQL: &str = "\
INSERT INTO store.fake_partial_refunds (refund_id, session_id, amount, currency, state) VALUES ($1, $2, $3, $4, $5) \
RETURNING id, refund_id, session_id, amount, currency, state, failure";

const SETTLE_SQL: &str = "\
UPDATE store.fake_partial_refunds SET state = $2, failure = $3, updated_at = now() \
 WHERE refund_id = $1 AND (state = 'pending' OR (state = 'made' AND $2 = 'failed')) \
RETURNING id, refund_id, session_id, amount, currency, state, failure";

/// Reads the session as wholly refunded exactly while its parts add up to it; a chargeback stays.
const MATCH_SESSION_SQL: &str = "\
UPDATE store.fake_sessions SET state = CASE WHEN $2 THEN 'refunded' ELSE 'paid' END, updated_at = now() \
 WHERE id = $1 AND state IN ('paid', 'refunded')";

type PartRow = (String, Option<String>, String, i64, String, String, Option<String>);

/// How the fake answers a request for a partial refund.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RefundAnswers {
    #[default]
    Prompt,
    /// The refund is accepted and stays pending until `confirm_refund` or `fail_refund`.
    Slow,
    /// The refund is made and its answer is lost.
    LostAfter,
    /// The request is lost on its way: no refund is made.
    LostBefore,
}

#[derive(Default)]
pub(crate) struct Switches {
    answers: RefundAnswers,
    lookups_lost: bool,
}

fn held(row: PartRow) -> ProviderRefund {
    let (provider_ref, refund_id, session, amount, currency, state, failure) = row;
    ProviderRefund {
        refund_id,
        provider_ref,
        payment_ref: format!("{PAYMENT_PREFIX}{session}"),
        amount,
        currency,
        standing: match state.as_str() {
            "made" => RefundStanding::Made,
            "failed" => RefundStanding::Failed(failure.unwrap_or_default()),
            _ => RefundStanding::Pending,
        },
    }
}

fn session_of(payment_ref: &str) -> &str {
    payment_ref.strip_prefix(PAYMENT_PREFIX).unwrap_or_default()
}

fn unclear(e: sqlx::Error) -> PartRefusal {
    PartRefusal::Unclear(e.to_string())
}

async fn returned_on(conn: &mut PgConnection, session: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(RETURNED_SQL).bind(session).fetch_one(conn).await
}

impl FakeProvider {
    pub fn answer_refunds(&self, how: RefundAnswers) {
        if let Ok(mut s) = self.switches.write() {
            s.answers = how;
        }
    }

    /// While on, every lookup of a refund fails.
    pub fn lose_lookups(&self, on: bool) {
        if let Ok(mut s) = self.switches.write() {
            s.lookups_lost = on;
        }
    }

    fn lookup_answers(&self) -> Result<(), ProviderError> {
        if self.switches.read().is_ok_and(|s| s.lookups_lost) {
            return Err(ProviderError::Unavailable("the lookup's answer was lost".into()));
        }
        Ok(())
    }

    /// Inserts one part under the session's lock; true with it when the parts now add up to the payment.
    async fn insert_part(
        &self,
        refund_id: Option<&str>,
        request: (&str, i64, &str),
        state: &str,
    ) -> Result<(SessionRow, PartRow, bool), PartRefusal> {
        let (session, amount, currency) = request;
        let mut tx = self.pool.begin().await.map_err(unclear)?;
        let row: Option<SessionRow> = sqlx::query_as(LOCK_SESSION_SQL)
            .bind(session)
            .fetch_optional(&mut *tx)
            .await
            .map_err(unclear)?;
        let Some(row) = row else {
            return Err(PartRefusal::Refused("no such payment".into()));
        };
        let known: Option<PartRow> = sqlx::query_as(PART_SQL)
            .bind(refund_id)
            .bind(session)
            .fetch_optional(&mut *tx)
            .await
            .map_err(unclear)?;
        if let Some(known) = known {
            return Ok((row, known, false));
        }
        let returned = returned_on(&mut tx, session).await.map_err(unclear)?;
        if row.4 != "paid" || row.3 != currency || amount <= 0 || amount > row.2 - returned {
            return Err(PartRefusal::Refused(format!(
                "the payment is {}, with {} {} left",
                row.4,
                row.2 - returned,
                row.3
            )));
        }
        let part: PartRow = sqlx::query_as(INSERT_SQL)
            .bind(refund_id)
            .bind(session)
            .bind(amount)
            .bind(currency)
            .bind(state)
            .fetch_one(&mut *tx)
            .await
            .map_err(unclear)?;
        let whole = returned + amount == row.2;
        if whole {
            sqlx::query(MATCH_SESSION_SQL)
                .bind(session)
                .bind(true)
                .execute(&mut *tx)
                .await
                .map_err(unclear)?;
        }
        tx.commit().await.map_err(unclear)?;
        Ok((row, part, whole))
    }

    pub(crate) async fn make_part(&self, request: &RefundRequest) -> Result<ProviderRefund, PartRefusal> {
        let answers = self.switches.read().map(|s| s.answers).unwrap_or_default();
        let lost = || PartRefusal::Unclear("the refund's answer was lost".into());
        if answers == RefundAnswers::LostBefore {
            return Err(lost());
        }
        let state = if answers == RefundAnswers::Slow {
            "pending"
        } else {
            "made"
        };
        let session = session_of(&request.payment_ref);
        let (row, part, whole) = self
            .insert_part(
                Some(&request.idempotency_key),
                (session, request.amount, &request.currency),
                state,
            )
            .await?;
        let part = held(part);
        if part.standing == RefundStanding::Made {
            self.send_part(&row, &part).await;
        }
        if whole {
            self.send_whole(&row, &part.provider_ref).await;
        }
        if answers == RefundAnswers::LostAfter {
            return Err(lost());
        }
        Ok(part)
    }

    pub(crate) async fn part_of(&self, query: &RefundQuery) -> Result<Option<ProviderRefund>, ProviderError> {
        self.lookup_answers()?;
        let row: Option<PartRow> = sqlx::query_as(PART_SQL)
            .bind(&query.refund_id)
            .bind(session_of(&query.payment_ref))
            .fetch_optional(&self.pool)
            .await
            .map_err(unavailable)?;
        Ok(row.map(held))
    }

    pub(crate) async fn parts_of(&self, payment_ref: &str) -> Result<Vec<ProviderRefund>, ProviderError> {
        self.lookup_answers()?;
        let rows: Vec<PartRow> = sqlx::query_as(PARTS_SQL)
            .bind(session_of(payment_ref))
            .fetch_all(&self.pool)
            .await
            .map_err(unavailable)?;
        Ok(rows.into_iter().map(held).collect())
    }

    /// Simulates a refund made in the provider's dashboard; sends the charge's event when nothing is left.
    pub async fn refund_outside(&self, payment_ref: &str, amount: i64, currency: &str) -> Result<(), Error> {
        let (row, part, whole) = self
            .insert_part(None, (session_of(payment_ref), amount, currency), "made")
            .await
            .map_err(|e| match e {
                PartRefusal::Refused(m) => Error::conflict(m),
                PartRefusal::Unclear(m) => Error::unavailable(m),
            })?;
        if whole {
            self.send_whole(&row, &part.0).await;
        }
        Ok(())
    }

    /// Makes a pending refund and sends its event.
    pub async fn confirm_refund(&self, refund_id: &str) -> Result<SignedWebhook, Error> {
        self.settle_part(refund_id, None).await
    }

    /// Fails a pending refund, or one already made, and sends its event.
    pub async fn fail_refund(&self, refund_id: &str, why: &str) -> Result<SignedWebhook, Error> {
        self.settle_part(refund_id, Some(why)).await
    }

    async fn settle_part(&self, refund_id: &str, failure: Option<&str>) -> Result<SignedWebhook, Error> {
        let session: Option<String> =
            sqlx::query_scalar("SELECT session_id FROM store.fake_partial_refunds WHERE refund_id = $1")
                .bind(refund_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(internal)?;
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let row: Option<SessionRow> = sqlx::query_as(LOCK_SESSION_SQL)
            .bind(session)
            .fetch_optional(&mut *tx)
            .await
            .map_err(internal)?;
        let part: Option<PartRow> = sqlx::query_as(SETTLE_SQL)
            .bind(refund_id)
            .bind(if failure.is_some() { "failed" } else { "made" })
            .bind(failure)
            .fetch_optional(&mut *tx)
            .await
            .map_err(internal)?;
        let (Some(row), Some(part)) = (row, part) else {
            return Err(Error::conflict("no such refund to settle"));
        };
        let returned = returned_on(&mut tx, &row.0).await.map_err(internal)?;
        sqlx::query(MATCH_SESSION_SQL)
            .bind(&row.0)
            .bind(returned == row.2)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        self.send_part(&row, &held(part))
            .await
            .ok_or_else(|| Error::unavailable("the fake provider has no webhook secret"))
    }

    async fn send_part(&self, row: &SessionRow, part: &ProviderRefund) -> Option<SignedWebhook> {
        let (kind, name, failure) = match &part.standing {
            RefundStanding::Failed(why) => (EventType::RefundFailed, "refund_failed", Some(why.clone())),
            _ => (EventType::RefundMade, "refund_made", None),
        };
        self.dispatch(&Payload {
            event_id: format!("evt_{name}_{}", part.provider_ref),
            kind,
            order_id: row.1.clone(),
            payment_ref: part.payment_ref.clone(),
            amount: part.amount,
            currency: part.currency.clone(),
            reversal_ref: Some(part.provider_ref.clone()),
            refund_id: part.refund_id.clone(),
            failure,
            method: None,
        })
        .await
    }

    /// The charge's own event, sent by the part that used up the payment.
    async fn send_whole(&self, row: &SessionRow, provider_ref: &str) -> Option<SignedWebhook> {
        let whole = reversal(row, RefundReason::Refund);
        self.dispatch(&Payload {
            event_id: format!("evt_refunded_{provider_ref}"),
            kind: EventType::Refunded,
            order_id: whole.order_id,
            payment_ref: whole.payment_ref,
            amount: row.2,
            currency: row.3.clone(),
            reversal_ref: Some(whole.reversal_ref),
            refund_id: None,
            failure: None,
            method: None,
        })
        .await
    }
}
