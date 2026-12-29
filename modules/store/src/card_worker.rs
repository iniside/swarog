//! What becomes of the gift cards on orders when nobody asks: an attempt without an answer is given up, the card of an order
//! that was not paid is let go once no payment for it can come, that of a paid one is spent, and `giftcards` is told of every
//! release and every spending until it lands.

use giftcardsapi::{ReleaseAnswer, SpendAnswer};
use opsapi::Error;

use crate::card_on_order::LOOK_AGAIN;
use crate::partial_refund_worker::lock_order_on;
use crate::payments::TAKEOVER_GRACE;
use crate::recurring_charges::answer;
use crate::refund_problems::settle_attention_on;
use crate::refunds::{backoff_secs, JOB_LEASE};
use crate::service::{internal, Service};

pub(crate) const CARD_WORKER_FUNCTIONS_DDL: &str = r#"
-- Whether no session of the cancelled order can take a payment any more: every expiry that was asked for is done, no
-- session whose answer was lost is looked for or was given up before its end, and one that is being opened, or was and is not known, has ended p_grace seconds ago.
CREATE OR REPLACE FUNCTION store.no_session_open(p_order text, p_grace double precision) RETURNS boolean
LANGUAGE sql VOLATILE AS $fn$
	SELECT NOT EXISTS (SELECT 1 FROM store.payment_jobs j
	                    WHERE j.order_id = p_order AND j.kind = 'expire_checkout' AND j.state <> 'done')
	   AND NOT EXISTS (SELECT 1 FROM store.session_takeovers t WHERE t.order_id = p_order)
	   AND NOT EXISTS (SELECT 1 FROM store.payment_sessions s JOIN store.orders o ON o.id = s.order_id
	                     LEFT JOIN store.payment_session_ends e ON e.order_id = s.order_id
	                    WHERE s.order_id = p_order AND s.session_id IS NULL
	                      AND COALESCE(e.ends_at, o.expires_at) + make_interval(secs => p_grace) > clock_timestamp())
$fn$;

-- Moves a card that is due on by what became of its order. A card in 'removing' pays again: its session is marked as closing,
-- so the next payment asks the provider about it first. A card held for a paid order is one that an older store left so.
CREATE OR REPLACE FUNCTION store.look_at_order_card(p_order text, p_id text, p_look double precision,
	p_grace double precision) RETURNS void
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_order text;
	v_card  text;
	v_next  text;
BEGIN
	SELECT o.state INTO v_order FROM store.orders o WHERE o.id = p_order FOR UPDATE;
	SELECT c.state INTO v_card FROM store.order_cards c
	 WHERE c.id = p_id AND c.state IN ('asking', 'removing', 'held')
	   AND (c.next_attempt_at <= clock_timestamp() OR (c.next_attempt_at IS NULL AND c.state = 'held'));
	IF NOT FOUND THEN
		RETURN;
	END IF;
	v_next := CASE WHEN v_card = 'asking' THEN 'releasing'
	               WHEN v_order NOT IN ('pending', 'cancelled') THEN 'spending' ELSE 'held' END;
	IF v_card = 'held' AND v_order = 'cancelled' THEN
		-- A cancel at the same moment as the recording of a session can miss it.
		INSERT INTO store.payment_jobs (kind, order_id, provider, ref)
		SELECT 'expire_checkout', s.order_id, s.provider, s.session_id FROM store.payment_sessions s
		 WHERE s.order_id = p_order AND s.session_id IS NOT NULL
		ON CONFLICT DO NOTHING;
		IF store.no_session_open(p_order, p_grace) THEN
			v_next := 'releasing';
		END IF;
	END IF;
	UPDATE store.order_cards
	   SET state = v_next, updated_at = now(),
	       reason = CASE WHEN v_next <> 'releasing' THEN reason WHEN v_card = 'asking' THEN 'no_answer' ELSE 'order_cancelled' END,
	       next_attempt_at = clock_timestamp() + make_interval(secs => CASE WHEN v_next = 'held' THEN p_look ELSE 0 END)
	 WHERE id = p_id;
END
$fn$;
"#;

pub(crate) const OPEN_EXPIRIES_INDEX: &str = "store.payment_jobs_open_expiry_order_idx";
pub(crate) const OPEN_EXPIRIES_INDEX_DDL: &str = "CREATE INDEX payment_jobs_open_expiry_order_idx \
     ON store.payment_jobs (order_id) WHERE kind = 'expire_checkout' AND state <> 'done'";

/// Cards held for orders an older store marked paid: it looked at them once and never again.
pub(crate) const UNWATCHED_INDEX: &str = "store.order_cards_unwatched_idx";
pub(crate) const UNWATCHED_INDEX_DDL: &str = "CREATE INDEX order_cards_unwatched_idx ON store.order_cards (order_id) \
     WHERE state = 'held' AND next_attempt_at IS NULL";

const DUE_SQL: &str = "\
(SELECT order_id, id FROM store.order_cards \
  WHERE next_attempt_at <= now() AND state IN ('asking', 'removing', 'held') ORDER BY next_attempt_at LIMIT $1) \
UNION ALL \
(SELECT order_id, id FROM store.order_cards WHERE state = 'held' AND next_attempt_at IS NULL LIMIT $1)";

const CLAIM_TO_TELL_SQL: &str = "\
WITH due AS ( \
  SELECT id FROM store.order_cards \
   WHERE state IN ('releasing', 'spending') AND next_attempt_at <= now() AND ($2::text IS NULL OR id = $2) \
   ORDER BY next_attempt_at LIMIT 1 FOR UPDATE SKIP LOCKED \
) \
UPDATE store.order_cards c SET attempts = c.attempts + 1, generation = c.generation + 1, \
       next_attempt_at = now() + make_interval(secs => $1) \
  FROM due WHERE c.id = due.id \
RETURNING c.id, c.order_id, c.state = 'spending' AS spending, c.amount, c.attempts, c.generation";

const RELEASED_SQL: &str = "\
UPDATE store.order_cards SET state = 'released', released_at = now(), next_attempt_at = NULL, last_error = NULL, \
       updated_at = now() \
 WHERE id = $1 AND state = 'releasing'";

const SPENT_SQL: &str = "\
UPDATE store.order_cards SET state = 'spent', spent_at = now(), next_attempt_at = NULL, last_error = NULL, \
       updated_at = now() \
 WHERE id = $1 AND state = 'spending'";

const REFUSED_SQL: &str = "\
UPDATE store.order_cards SET state = 'refused', next_attempt_at = NULL, last_error = $2, updated_at = now() \
 WHERE id = $1 AND state = 'spending'";

/// The store let the card go, and only the operator can tell what the money is for. It is not asked again.
const NOT_RELEASED_SQL: &str = "\
UPDATE store.order_cards SET next_attempt_at = NULL, last_error = $2, updated_at = now() \
 WHERE id = $1 AND state = 'releasing'";

const TELL_AGAIN_SQL: &str = "\
UPDATE store.order_cards SET next_attempt_at = now() + make_interval(secs => $3), last_error = $4, updated_at = now() \
 WHERE id = $1 AND generation = $2 AND state IN ('releasing', 'spending')";

/// A card whose end `giftcards` is to be told. The id is the key of the hold.
#[derive(sqlx::FromRow)]
struct ToTell {
    id: String,
    order_id: String,
    spending: bool,
    amount: Option<i64>,
    attempts: i32,
    generation: i32,
}

impl Service {
    /// One worker pass over the cards on orders. What needs only the database comes first.
    pub(crate) async fn cards_pass(&self, max: usize) -> Result<(), Error> {
        let due: Vec<(String, String)> = sqlx::query_as(DUE_SQL)
            .bind(max as i64)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        for (order_id, id) in due {
            let looked = sqlx::query("SELECT store.look_at_order_card($1, $2, $3, $4)")
                .bind(&order_id)
                .bind(&id)
                .bind(LOOK_AGAIN.as_secs_f64())
                .bind(TAKEOVER_GRACE.as_secs_f64())
                .execute(&self.pool)
                .await;
            if let Err(e) = looked {
                tracing::warn!(order_id, error = %e, "store: a gift card on an order was not looked at");
            }
        }
        for _ in 0..max {
            // After one without an answer the others wait for the next pass, as they would get none either.
            if self.tell_due(None).await? != Some(true) {
                break;
            }
        }
        Ok(())
    }

    /// Tells `giftcards` of one release now; the worker repeats it when that does not land.
    pub(crate) async fn release_now(&self, id: &str) {
        if let Err(e) = self.tell_due(Some(id)).await {
            tracing::warn!(id, error = %e.msg, "store: the release of a gift card is left to the worker");
        }
    }

    /// Tells `giftcards` of a due release or spending, the one `id` when it is given: whether it answered for good, `None` when
    /// none is due.
    async fn tell_due(&self, id: Option<&str>) -> Result<Option<bool>, Error> {
        let claimed: Option<ToTell> = sqlx::query_as(CLAIM_TO_TELL_SQL)
            .bind(JOB_LEASE.as_secs_f64())
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        let Some(card) = claimed else {
            return Ok(None);
        };
        let why = if card.spending {
            let told = match self.holds() {
                Ok(holds) => answer(holds.spend(card.id.clone())).await,
                Err(e) => Err(e),
            };
            match told {
                Ok(SpendAnswer::Spent { amount }) if Some(amount) == card.amount => {
                    self.told(SPENT_SQL, &card.id).await?;
                    return Ok(Some(true));
                }
                Ok(other) => {
                    let why = match other {
                        SpendAnswer::Spent { amount } => format!("giftcards spent {amount} of the card"),
                        SpendAnswer::Released => "giftcards says that the hold was released".to_owned(),
                        SpendAnswer::NoSuchHold => "giftcards does not know the hold".to_owned(),
                    };
                    self.show_operator(REFUSED_SQL, &card, &why).await?;
                    return Ok(Some(true));
                }
                Err(e) => e.msg,
            }
        } else {
            let told = match self.holds() {
                Ok(holds) => answer(holds.release(card.id.clone())).await,
                Err(e) => Err(e),
            };
            match told {
                Ok(ReleaseAnswer::Released) => {
                    self.told(RELEASED_SQL, &card.id).await?;
                    return Ok(Some(true));
                }
                Ok(ReleaseAnswer::Spent { amount }) => {
                    let why = format!("giftcards says that {amount} of it is spent");
                    self.show_operator(NOT_RELEASED_SQL, &card, &why).await?;
                    return Ok(Some(true));
                }
                Err(e) => e.msg,
            }
        };
        tracing::warn!(key = card.id, spending = card.spending, error = %why, "store: giftcards did not end a hold; asking again");
        sqlx::query(TELL_AGAIN_SQL)
            .bind(&card.id)
            .bind(card.generation)
            .bind(backoff_secs(card.attempts))
            .bind(&why)
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        Ok(Some(false))
    }

    async fn told(&self, sql: &'static str, id: &str) -> Result<(), Error> {
        sqlx::query(sql).bind(id).execute(&self.pool).await.map_err(internal)?;
        Ok(())
    }

    /// `giftcards` will never end the hold as the order did: an operator sees it among the refund problems.
    async fn show_operator(&self, sql: &'static str, card: &ToTell, why: &str) -> Result<(), Error> {
        tracing::error!(order_id = card.order_id, key = card.id, spending = card.spending, error = %why, "store: a gift card and its order do not agree");
        let mut tx = self.pool.begin().await.map_err(internal)?;
        lock_order_on(&mut tx, &card.order_id).await?;
        sqlx::query(sql)
            .bind(&card.id)
            .bind(why)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        settle_attention_on(&mut tx, &card.order_id).await?;
        tx.commit().await.map_err(internal)
    }
}

#[cfg(test)]
#[path = "card_worker_tests.rs"]
mod tests;
