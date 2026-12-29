//! The value of a gift card going back to it. The refund of an order paid wholly by card is a payment job as any other, at the
//! internal provider here. Beside a payment outside, the card's part has a row of its own in `card_returns`, made in the
//! transaction that ends the provider's part and worked on until `giftcards` answers for good.

use std::sync::Arc;
use std::time::SystemTime;

use async_trait::async_trait;
use giftcardsapi::{GiveBackAnswer, Holds};
use opsapi::Error;
use sqlx::PgConnection;

use crate::order_cards::BY_CARD;
use crate::partial_refund_worker::lock_order_on;
use crate::payments::{
    CheckoutOrder, PartRefusal, PaymentProvider, PaymentStatus, ProviderError, ProviderRefund, ProviderSession,
    RefundRequest, RefundStanding, StatusQuery, VerifiedEvent,
};
use crate::recurring_charges::answer;
use crate::refund_problems::{settle_attention_on, MAX_SETTLE_NOTE_BYTES};
use crate::refunds::{backoff_secs, JOB_LEASE, MAX_JOB_ATTEMPTS};
use crate::service::{internal, Service};

/// The part of a return of everything the card paid. With the hold it is the key at `giftcards`, so a repeat returns nothing
/// twice, whichever way it comes.
const WHOLE: &str = "whole";

/// What goes back to the card of an order, `order_card_id` being the key of the hold. `part` is 'whole', or the id of the
/// partial refund the card's share belongs to; with the hold it is the key of the return. `asked_by` and `note` are of the
/// operator who gave it back beside a dispute. `waiting` is a share whose refund the provider
/// has not made yet, or that failed before. `pending` waits for `giftcards`, `unclear` had no answer often enough to be
/// shown and is still asked, `returned` and `refused` are ends. Nothing is to be asked while `next_attempt_at` is null. The
/// words have no closed list, as a constraint of a table that is there cannot be widened.
pub(crate) const CARD_RETURNS_TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.card_returns (
	order_card_id   text        NOT NULL REFERENCES store.order_cards (id),
	part            text        NOT NULL,
	order_id        text        NOT NULL REFERENCES store.orders (id),
	amount          bigint      NOT NULL CHECK (amount > 0),
	currency        text        NOT NULL,
	state           text        NOT NULL DEFAULT 'pending',
	asked_by        text,
	note            text        CHECK (octet_length(note) BETWEEN 1 AND 500),
	attempts        integer     NOT NULL DEFAULT 0,
	generation      integer     NOT NULL DEFAULT 0,
	next_attempt_at timestamptz,
	last_error      text,
	ended_at        timestamptz,
	created_at      timestamptz NOT NULL DEFAULT now(),
	updated_at      timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT card_returns_pkey PRIMARY KEY (order_card_id, part)
);
"#;

pub(crate) const CARD_RETURNS_FUNCTIONS_DDL: &str = r#"
-- Queues the return of all that the card paid beside a payment outside and did not get back yet: 'queued', 'standing' when
-- nothing more is to go, 'no_card' without such a card. A card that giftcards never spent has nowhere to take it, so its return ends refused at once.
-- The caller holds the order and settles its attention.
CREATE OR REPLACE FUNCTION store.queue_card_return(p_order text, p_operator text, p_note text) RETURNS text
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_card store.order_cards;
	v_left bigint;
BEGIN
	SELECT c.* INTO v_card FROM store.order_cards c JOIN store.orders o ON o.id = c.order_id
	 WHERE c.order_id = p_order AND c.state NOT IN ('asking', 'releasing', 'released')
	   AND o.paid_provider IS NOT NULL AND o.paid_provider <> 'giftcards';
	IF NOT FOUND THEN
		RETURN 'no_card';
	END IF;
	v_left := store.card_left(p_order);
	IF v_left = 0 THEN
		RETURN 'standing';
	END IF;
	INSERT INTO store.card_returns (order_card_id, part, order_id, amount, currency, state, asked_by, note, next_attempt_at,
	                                last_error, ended_at)
	VALUES (v_card.id, 'whole', p_order, v_left, v_card.currency,
	        CASE WHEN v_card.state = 'refused' THEN 'refused' ELSE 'pending' END, p_operator, p_note,
	        CASE WHEN v_card.state <> 'refused' THEN now() END,
	        CASE WHEN v_card.state = 'refused' THEN v_card.last_error END,
	        CASE WHEN v_card.state = 'refused' THEN now() END)
	ON CONFLICT DO NOTHING;
	RETURN CASE WHEN FOUND THEN 'queued' ELSE 'standing' END;
END
$fn$;

-- The operator gives the card's part of a disputed order back. The bank decides only about the provider's part.
CREATE OR REPLACE FUNCTION store.return_card_of_dispute(p_order text, p_operator text, p_note text) RETURNS text
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_state  text;
	v_queued text;
BEGIN
	SELECT o.state INTO v_state FROM store.orders o WHERE o.id = p_order FOR NO KEY UPDATE;
	IF NOT FOUND THEN
		RETURN 'no_order';
	END IF;
	IF v_state <> 'chargeback' THEN
		RETURN 'not_disputed';
	END IF;
	v_queued := store.queue_card_return(p_order, p_operator, p_note);
	PERFORM store.settle_refund_attention(p_order);
	RETURN v_queued;
END
$fn$;
"#;

pub(crate) const DUE_INDEX: &str = "store.card_returns_due_idx";
pub(crate) const DUE_INDEX_DDL: &str =
    "CREATE INDEX card_returns_due_idx ON store.card_returns (next_attempt_at) WHERE next_attempt_at IS NOT NULL";

pub(crate) const ORDER_INDEX: &str = "store.card_returns_order_idx";
pub(crate) const ORDER_INDEX_DDL: &str = "CREATE INDEX card_returns_order_idx ON store.card_returns (order_id)";

/// Refunded by an older store, which queues no return for the card.
const LEFT_BEHIND_SQL: &str = "\
SELECT a.order_id FROM store.order_attention a \
 WHERE a.reason = 'refund_failed' \
   AND EXISTS (SELECT 1 FROM store.order_cards c WHERE c.order_id = a.order_id AND c.state <> 'released') \
   AND EXISTS (SELECT 1 FROM store.open_refund_problems(a.order_id) p WHERE p.kind = 'card_kept') \
 LIMIT $1";

/// Looked at again under the order's lock: the operator may have settled it meanwhile.
const QUEUE_LEFT_BEHIND_SQL: &str = "\
SELECT store.queue_card_return($1, NULL, NULL) \
 WHERE EXISTS (SELECT 1 FROM store.open_refund_problems($1) p WHERE p.kind = 'card_kept')";

const REFUSED_SQL: &str = "\
SELECT EXISTS (SELECT 1 FROM store.card_returns WHERE order_id = $1 AND part = $2 AND state = 'refused')";

const CLAIM_SQL: &str = "\
WITH due AS ( \
  SELECT order_card_id, part FROM store.card_returns WHERE next_attempt_at <= now() \
   ORDER BY next_attempt_at LIMIT 1 FOR UPDATE SKIP LOCKED \
) \
UPDATE store.card_returns r SET attempts = r.attempts + 1, generation = r.generation + 1, updated_at = now(), \
       next_attempt_at = now() + make_interval(secs => $1) \
  FROM due WHERE r.order_card_id = due.order_card_id AND r.part = due.part \
RETURNING r.order_card_id, r.part, r.order_id, r.amount, r.attempts, r.generation";

/// Without `$6`, the seconds until the next try, the return ends.
const RECORD_SQL: &str = "\
UPDATE store.card_returns SET state = $4, last_error = $5, next_attempt_at = now() + make_interval(secs => $6), \
       ended_at = CASE WHEN $6::float8 IS NULL THEN now() END, updated_at = now() \
 WHERE order_card_id = $1 AND part = $2 AND generation = $3";

#[derive(sqlx::FromRow)]
struct DueReturn {
    order_card_id: String,
    part: String,
    order_id: String,
    amount: i64,
    attempts: i32,
    generation: i32,
}

/// Asks for a return of what the hold spent. `Err` inside is why the card will never get it; an outer one is no answer.
async fn give_back(holds: &dyn Holds, hold: &str, part: &str, amount: i64) -> Result<Result<(), String>, Error> {
    let told = answer(holds.give_back(hold.to_owned(), part.to_owned(), amount)).await?;
    Ok(Err(match told {
        GiveBackAnswer::Returned => return Ok(Ok(())),
        GiveBackAnswer::OtherContents => "giftcards made this return with another amount".to_owned(),
        GiveBackAnswer::TooMuch { left } => {
            format!("only {left}, in minor units, of what the card paid is not given back yet")
        }
        GiveBackAnswer::CardClosed => "the card is closed for good; the customer has to get it another way".to_owned(),
        GiveBackAnswer::Released => "giftcards says that the hold was released: the card paid nothing".to_owned(),
        GiveBackAnswer::NoSuchHold => "giftcards does not know the hold".to_owned(),
    }))
}

/// Answers from `giftcards` for an order paid wholly by card. The reference of such a payment is the key of the hold.
struct ByCard(Arc<dyn Holds>);

fn no_page() -> ProviderError {
    ProviderError::Rejected("a gift card has no checkout".into())
}

#[async_trait]
impl PaymentProvider for ByCard {
    fn name(&self) -> &str {
        BY_CARD
    }

    async fn create_checkout(&self, _: &CheckoutOrder, _: SystemTime) -> Result<ProviderSession, ProviderError> {
        Err(no_page())
    }

    async fn expire_checkout(&self, _: &str) -> Result<(), ProviderError> {
        Err(no_page())
    }

    fn verify_webhook(&self, _: &[(String, String)], _: &[u8]) -> Result<Option<VerifiedEvent>, ProviderError> {
        Err(ProviderError::Rejected("gift cards send no webhooks".into()))
    }

    fn refunds_at_once(&self) -> bool {
        true
    }

    /// The key is always the same: a job that is queued again has a new id, and its first return may have landed.
    async fn refund(&self, request: &RefundRequest) -> Result<String, ProviderError> {
        let hold = &request.payment_ref;
        match give_back(self.0.as_ref(), hold, WHOLE, request.amount).await {
            Ok(Ok(())) => Ok(format!("{hold}:{WHOLE}")),
            Ok(Err(why)) => Err(ProviderError::Rejected(why)),
            Err(e) => Err(ProviderError::Unavailable(e.msg)),
        }
    }

    async fn refund_part(&self, request: &RefundRequest) -> Result<ProviderRefund, PartRefusal> {
        let (hold, part) = (&request.payment_ref, &request.idempotency_key);
        match give_back(self.0.as_ref(), hold, part, request.amount).await {
            Ok(Ok(())) => Ok(ProviderRefund {
                refund_id: Some(part.clone()),
                provider_ref: format!("{hold}:{part}"),
                payment_ref: hold.clone(),
                amount: request.amount,
                currency: request.currency.clone(),
                standing: RefundStanding::Made,
            }),
            Ok(Err(why)) => Err(PartRefusal::Refused(why)),
            Err(e) => Err(PartRefusal::Unclear(e.msg)),
        }
    }

    async fn status(&self, _: &StatusQuery) -> Result<PaymentStatus, ProviderError> {
        Err(ProviderError::Unavailable(
            "gift cards do not tell how a payment stands".into(),
        ))
    }

    async fn session_status(&self, _: &str, _: &str) -> Result<PaymentStatus, ProviderError> {
        Err(no_page())
    }
}

/// What came of the operator's word that the card of a disputed order gets its part back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DisputedCard {
    Queued,
    /// Ended at once: `giftcards` never took this part off the card, so it has nowhere to go back to.
    Refused,
    /// All of it was queued before, by an operator or by refunds.
    Standing,
    /// No gift card paid a part of the order.
    NoCard,
    NotDisputed,
}

/// Queues the return of the card's part of a refunded order; nothing for an order without one or paid wholly by it. The caller
/// holds the order's lock and settles its attention.
pub(crate) async fn queue_card_return_on(conn: &mut PgConnection, order_id: &str) -> Result<(), Error> {
    sqlx::query("SELECT store.queue_card_return($1, NULL, NULL)")
        .bind(order_id)
        .execute(conn)
        .await
        .map_err(internal)?;
    Ok(())
}

impl Service {
    /// Called once, before the first request.
    pub(crate) fn connect_gift_cards(&self, holds: Arc<dyn Holds>) -> Result<(), Error> {
        let provider = Arc::new(ByCard(holds.clone()));
        self.providers.write().map_err(internal)?.answer_inside(provider);
        let _ = self.holds.set(holds);
        Ok(())
    }

    /// Gives the card's part of a disputed order back, once.
    pub(crate) async fn return_card_of_dispute(
        &self,
        order_id: &str,
        operator: &str,
        note: &str,
    ) -> Result<DisputedCard, Error> {
        if note.is_empty() || note.len() > MAX_SETTLE_NOTE_BYTES {
            return Err(Error::invalid(format!(
                "the note must be 1..={MAX_SETTLE_NOTE_BYTES} bytes"
            )));
        }
        let mut outcome: String = sqlx::query_scalar("SELECT store.return_card_of_dispute($1, $2, $3)")
            .bind(order_id)
            .bind(operator)
            .bind(note)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        if outcome == "queued" {
            let refused: bool = sqlx::query_scalar(REFUSED_SQL)
                .bind(order_id)
                .bind(WHOLE)
                .fetch_one(&self.pool)
                .await
                .map_err(internal)?;
            if refused {
                outcome = "refused".to_owned();
            }
        }
        Ok(match outcome.as_str() {
            "queued" => DisputedCard::Queued,
            "refused" => DisputedCard::Refused,
            "standing" => DisputedCard::Standing,
            "no_card" => DisputedCard::NoCard,
            "not_disputed" => DisputedCard::NotDisputed,
            "no_order" => return Err(Error::not_found("no such order")),
            other => return Err(internal(format!("unknown outcome {other:?} of a return to a card"))),
        })
    }

    /// Works on the due returns beside a payment outside.
    pub(crate) async fn drain_card_returns(&self, max: usize) -> Result<(), Error> {
        let left_behind: Vec<String> = sqlx::query_scalar(LEFT_BEHIND_SQL)
            .bind(max as i64)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        for order_id in left_behind {
            let mut tx = self.pool.begin().await.map_err(internal)?;
            lock_order_on(&mut tx, &order_id).await?;
            sqlx::query(QUEUE_LEFT_BEHIND_SQL)
                .bind(&order_id)
                .execute(&mut *tx)
                .await
                .map_err(internal)?;
            settle_attention_on(&mut tx, &order_id).await?;
            tx.commit().await.map_err(internal)?;
        }
        for _ in 0..max {
            let due: Option<DueReturn> = sqlx::query_as(CLAIM_SQL)
                .bind(JOB_LEASE.as_secs_f64())
                .fetch_optional(&self.pool)
                .await
                .map_err(internal)?;
            let Some(due) = due else { break };
            let told = match self.holds() {
                Ok(holds) => give_back(holds.as_ref(), &due.order_card_id, &due.part, due.amount).await,
                Err(e) => Err(e),
            };
            let answered = told.is_ok();
            self.record_card_return(&due, told).await?;
            // After one without an answer the others wait for the next pass, as they would get none either.
            if !answered {
                break;
            }
        }
        Ok(())
    }

    async fn record_card_return(&self, due: &DueReturn, told: Result<Result<(), String>, Error>) -> Result<(), Error> {
        let (state, why, after) = match told {
            Ok(Ok(())) => ("returned", None, None),
            Ok(Err(why)) => ("refused", Some(why), None),
            Err(e) => {
                let late = due.attempts >= MAX_JOB_ATTEMPTS;
                let state = if late { "unclear" } else { "pending" };
                (state, Some(e.msg), Some(backoff_secs(due.attempts)))
            }
        };
        if let Some(why) = &why {
            tracing::warn!(order_id = due.order_id, state, error = %why, "store: a gift card did not get its part of an order back");
        }
        let mut tx = self.pool.begin().await.map_err(internal)?;
        lock_order_on(&mut tx, &due.order_id).await?;
        sqlx::query(RECORD_SQL)
            .bind(&due.order_card_id)
            .bind(&due.part)
            .bind(due.generation)
            .bind(state)
            .bind(&why)
            .bind(after)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        settle_attention_on(&mut tx, &due.order_id).await?;
        tx.commit().await.map_err(internal)
    }
}

#[cfg(test)]
#[path = "card_returns_tests.rs"]
pub(crate) mod tests;
