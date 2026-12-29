//! What becomes of the gift cards on orders when nobody asks: an attempt without an answer is given up, the card of an order
//! that was not paid is let go once no payment for it can come, and `giftcards` is told of every release until it lands.

use giftcardsapi::ReleaseAnswer;
use opsapi::Error;

use crate::card_on_order::LOOK_AGAIN;
use crate::payments::TAKEOVER_GRACE;
use crate::recurring_charges::answer;
use crate::refunds::{backoff_secs, JOB_LEASE};
use crate::service::{internal, Service};

pub(crate) const CARD_WORKER_FUNCTIONS_DDL: &str = r#"
-- Whether no session of the cancelled order can take a payment any more: every expiry that was asked for is done, nobody looks
-- for sessions whose answer was lost, and one that is being opened, or was and is not known, has ended p_grace seconds ago.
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
-- so the next payment asks the provider about it first.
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
	 WHERE c.id = p_id AND c.next_attempt_at <= clock_timestamp() AND c.state IN ('asking', 'removing', 'held');
	IF NOT FOUND THEN
		RETURN;
	END IF;
	v_next := CASE WHEN v_card = 'asking' THEN 'releasing' ELSE 'held' END;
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
	       reason = CASE WHEN v_next = 'held' THEN reason WHEN v_card = 'asking' THEN 'no_answer' ELSE 'order_cancelled' END,
	       next_attempt_at = CASE WHEN v_next = 'releasing' THEN clock_timestamp()
	                              WHEN v_order IN ('pending', 'cancelled')
	                              THEN clock_timestamp() + make_interval(secs => p_look) END
	 WHERE id = p_id;
END
$fn$;
"#;

pub(crate) const OPEN_EXPIRIES_INDEX: &str = "store.payment_jobs_open_expiry_order_idx";
pub(crate) const OPEN_EXPIRIES_INDEX_DDL: &str = "CREATE INDEX payment_jobs_open_expiry_order_idx \
     ON store.payment_jobs (order_id) WHERE kind = 'expire_checkout' AND state <> 'done'";

const DUE_SQL: &str = "\
SELECT order_id, id FROM store.order_cards \
 WHERE next_attempt_at <= now() AND state IN ('asking', 'removing', 'held') ORDER BY next_attempt_at LIMIT $1";

const CLAIM_RELEASE_SQL: &str = "\
WITH due AS ( \
  SELECT id FROM store.order_cards \
   WHERE state = 'releasing' AND next_attempt_at <= now() AND ($2::text IS NULL OR id = $2) \
   ORDER BY next_attempt_at LIMIT 1 FOR UPDATE SKIP LOCKED \
) \
UPDATE store.order_cards c SET attempts = c.attempts + 1, generation = c.generation + 1, \
       next_attempt_at = now() + make_interval(secs => $1) \
  FROM due WHERE c.id = due.id RETURNING c.id, c.attempts, c.generation";

const RELEASED_SQL: &str = "\
UPDATE store.order_cards SET state = 'released', released_at = now(), next_attempt_at = NULL, last_error = NULL, \
       updated_at = now() \
 WHERE id = $1 AND state = 'releasing'";

const RELEASE_AGAIN_SQL: &str = "\
UPDATE store.order_cards SET next_attempt_at = now() + make_interval(secs => $3), last_error = $4, updated_at = now() \
 WHERE id = $1 AND generation = $2 AND state = 'releasing'";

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
            if self.release_due(None).await? != Some(true) {
                break;
            }
        }
        Ok(())
    }

    /// Tells `giftcards` of one release now; the worker repeats it when that does not land.
    pub(crate) async fn release_now(&self, id: &str) {
        if let Err(e) = self.release_due(Some(id)).await {
            tracing::warn!(id, error = %e.msg, "store: the release of a gift card is left to the worker");
        }
    }

    /// Tells `giftcards` of a due release, the one `id` when it is given: whether that landed, `None` when none is due.
    async fn release_due(&self, id: Option<&str>) -> Result<Option<bool>, Error> {
        let claimed: Option<(String, i32, i32)> = sqlx::query_as(CLAIM_RELEASE_SQL)
            .bind(JOB_LEASE.as_secs_f64())
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        let Some((key, attempts, generation)) = claimed else {
            return Ok(None);
        };
        let told = match self.holds() {
            Ok(holds) => answer(holds.release(key.clone())).await,
            Err(e) => Err(e),
        };
        let why = match told {
            Ok(ReleaseAnswer::Released) => {
                sqlx::query(RELEASED_SQL)
                    .bind(&key)
                    .execute(&self.pool)
                    .await
                    .map_err(internal)?;
                return Ok(Some(true));
            }
            Ok(ReleaseAnswer::Spent { amount }) => format!("giftcards says that {amount} of it is spent"),
            Err(e) => e.msg,
        };
        tracing::warn!(key, error = %why, "store: a gift card was not released; asking again");
        sqlx::query(RELEASE_AGAIN_SQL)
            .bind(&key)
            .bind(generation)
            .bind(backoff_secs(attempts))
            .bind(&why)
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        Ok(Some(false))
    }
}

#[cfg(test)]
#[path = "card_worker_tests.rs"]
mod tests;
