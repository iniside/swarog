//! What the payouts still leave open, once a day: the lines with a difference are matched again, and the paid orders are
//! walked for those whose payment came in no payout. The schedule only makes the walks due; the worker takes one page per
//! transaction. Nothing here moves money or changes an order.

use bus::{Delivery, Error as BusError, TxHandler};
use futures::future::BoxFuture;
use opsapi::Error;
use sqlx::{PgConnection, PgExecutor};

use crate::recurring_charges::{answer, CALLER};
use crate::refunds::{backoff_secs, JOB_LEASE};
use crate::service::{internal, Service};

/// A durable contract, as every subscription id.
pub(crate) const PAYOUTS_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "store.payouts-on-scheduler.v1",
    start: bus::StartPosition::Genesis,
};

pub(crate) const PAYOUTS_SCHEDULE_NAME: &str = schedulerevents::schedule_names::STORE_PAYOUTS;

/// Lines or orders one transaction looks at.
pub(crate) const WALK_PAGE: i32 = 200;

/// `payout_missing`: paid orders whose payment is in no payout, or only in one that failed. `provider` is who has the money; it is
/// NULL while `payments` is still to be asked for the provider of the order's charge, and such a row is no finding yet. Nothing
/// is to be asked while `next_attempt_at` is null.
///
/// `payout_walks`: the walk `lines` over the differences starts anew each time; a walk `orders` over the orders with this
/// `paid_provider`, from `walked_from` on, never ends and goes on after `(at_time, at_id)`. It has something to do while `due_at`
/// is set. `finished_at` is when it was last through.
pub(crate) const PAYOUT_CHECKS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.payout_missing (
	order_id        text        CONSTRAINT payout_missing_pkey PRIMARY KEY,
	provider        text,
	paid_at         timestamptz NOT NULL,
	attempts        integer     NOT NULL DEFAULT 0,
	generation      integer     NOT NULL DEFAULT 0,
	next_attempt_at timestamptz,
	last_error      text,
	created_at      timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS store.payout_walks (
	kind        text        NOT NULL,
	provider    text        NOT NULL,
	walked_from timestamptz NOT NULL,
	at_time     timestamptz NOT NULL,
	at_id       text        NOT NULL DEFAULT '',
	at_line     text        NOT NULL DEFAULT '',
	due_at      timestamptz,
	finished_at timestamptz,
	CONSTRAINT payout_walks_pkey PRIMARY KEY (kind, provider)
);
"#;

/// The next page of the paid orders of a walk.
macro_rules! walked_orders {
    () => {
        "SELECT o.id, o.paid_at, o.paid_provider, o.payment_ref FROM store.orders o \
          WHERE o.paid_provider = v_walk.provider AND (o.paid_at, o.id) > (v_walk.at_time, v_walk.at_id) \
            AND o.paid_at < now() - interval '14 days' \
          ORDER BY o.paid_at, o.id LIMIT p_limit"
    };
}
#[cfg(test)]
pub(crate) const WALKED_ORDERS: &str = walked_orders!();

pub(crate) const PAYOUT_CHECKS_FUNCTIONS_DDL: &str = concat!(
    r#"
-- The day of the first payout known here that can hold payments with this `paid_provider`; NULL when there is none. An
-- order paid before it may have come in a payout from before we listened.
CREATE OR REPLACE FUNCTION store.payout_start(p_provider text) RETURNS timestamptz
LANGUAGE sql STABLE AS $fn$
	SELECT min(p.arrives_on)::timestamp AT TIME ZONE 'UTC' FROM store.payouts p
	 WHERE p.provider = p_provider OR p_provider = 'payments'
$fn$;

CREATE OR REPLACE FUNCTION store.payout_carries(p_provider text, p_ref text) RETURNS boolean
LANGUAGE sql STABLE AS $fn$
	SELECT EXISTS (SELECT 1 FROM store.payout_lines l JOIN store.payouts p ON p.id = l.payout_id
	                WHERE l.paid_provider = p_provider AND l.paid_ref = p_ref AND l.kind = 'payment'
	                  AND p.state IS DISTINCT FROM 'failed')
$fn$;

-- Makes every walk due. A first payout that became known late sends a walk back to its day.
CREATE OR REPLACE FUNCTION store.ask_payout_walks() RETURNS void
LANGUAGE sql VOLATILE AS $fn$
	INSERT INTO store.payout_walks AS w (kind, provider, walked_from, at_time, due_at)
	SELECT 'lines', '', '-infinity'::timestamptz, '-infinity'::timestamptz, now()
	UNION ALL
	SELECT 'orders', s.provider, s.since, s.since, now()
	  FROM (SELECT n.provider, store.payout_start(n.provider) AS since
	          FROM (SELECT p.provider FROM store.payouts p UNION SELECT 'payments') n) s
	 WHERE s.since IS NOT NULL
	 ORDER BY 1, 2
	ON CONFLICT (kind, provider) DO UPDATE
	   SET due_at = COALESCE(w.due_at, now()), walked_from = LEAST(w.walked_from, EXCLUDED.walked_from),
	       at_time = CASE WHEN w.kind = 'lines' OR EXCLUDED.walked_from < w.walked_from THEN EXCLUDED.at_time ELSE w.at_time END,
	       at_id = CASE WHEN w.kind = 'lines' OR EXCLUDED.walked_from < w.walked_from THEN '' ELSE w.at_id END,
	       at_line = ''
$fn$;

-- One page of one due walk; false when none is due.
CREATE OR REPLACE FUNCTION store.walk_payouts(p_limit integer) RETURNS boolean
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_walk    store.payout_walks;
	v_seen    integer;
	v_payouts text[];
	v_lines   text[];
	v_time    timestamptz;
	v_id      text;
BEGIN
	SELECT * INTO v_walk FROM store.payout_walks w WHERE w.due_at <= now()
	 ORDER BY w.kind, w.provider LIMIT 1 FOR UPDATE SKIP LOCKED;
	IF NOT FOUND THEN
		RETURN false;
	END IF;
	IF v_walk.kind = 'lines' THEN
		SELECT array_agg(d.payout_id ORDER BY d.created_at, d.payout_id, d.line_ref),
		       array_agg(d.line_ref ORDER BY d.created_at, d.payout_id, d.line_ref), max(d.created_at), count(*)
		  INTO v_payouts, v_lines, v_time, v_seen
		  FROM (SELECT l.payout_id, l.line_ref, l.created_at FROM store.payout_lines l
		         WHERE l.difference IS NOT NULL AND l.created_at >= now() - interval '60 days'
		           AND (l.created_at, l.payout_id, l.line_ref) > (v_walk.at_time, v_walk.at_id, v_walk.at_line)
		         ORDER BY l.created_at, l.payout_id, l.line_ref LIMIT p_limit) d;
		IF v_seen > 0 THEN
			PERFORM store.match_payout_lines(v_payouts, v_lines);
			v_id := v_payouts[v_seen];
		END IF;
	ELSE
		-- Of a walk and a payout that is recorded at the same time, one sees what the other did.
		PERFORM pg_advisory_xact_lock(hashtextextended('store.payout_missing', 0));
		WITH page AS MATERIALIZED (
			"#,
    walked_orders!(),
    r#"
		), put AS (
			INSERT INTO store.payout_missing (order_id, provider, paid_at, next_attempt_at)
			SELECT g.id, k.provider, g.paid_at, CASE WHEN k.provider IS NULL THEN now() END
			  FROM page g
			 -- A payout that failed with the payment of a charge tells the provider of the charge.
			 CROSS JOIN LATERAL (SELECT COALESCE(NULLIF(g.paid_provider, 'payments'), (
			            SELECT p.provider FROM store.payout_lines l JOIN store.payouts p ON p.id = l.payout_id
			             WHERE l.paid_provider = g.paid_provider AND l.paid_ref = g.payment_ref AND l.kind = 'payment'
			             LIMIT 1)) AS provider) k
			 WHERE NOT store.payout_carries(g.paid_provider, g.payment_ref)
			ON CONFLICT (order_id) DO NOTHING
		)
		SELECT g.paid_at, g.id, (SELECT count(*) FROM page) INTO v_time, v_id, v_seen
		  FROM page g ORDER BY g.paid_at DESC, g.id DESC LIMIT 1;
	END IF;
	UPDATE store.payout_walks w
	   SET at_time = COALESCE(v_time, w.at_time), at_id = COALESCE(v_id, w.at_id),
	       at_line = COALESCE(v_lines[v_seen], w.at_line),
	       due_at = CASE WHEN v_seen = p_limit THEN w.due_at END,
	       finished_at = CASE WHEN v_seen = p_limit THEN w.finished_at ELSE now() END
	 WHERE w.kind = v_walk.kind AND w.provider = v_walk.provider;
	RETURN true;
END
$fn$;

-- What a payout whose lines are here changes in the missing orders: its own are missing no more, or, when it failed, are
-- missing again. An order that its walk still has before it is left to the walk.
CREATE OR REPLACE FUNCTION store.settle_payout_missing(p_payout text) RETURNS void
LANGUAGE plpgsql VOLATILE AS $fn$
BEGIN
	PERFORM pg_advisory_xact_lock(hashtextextended('store.payout_missing', 0));
	IF (SELECT p.state FROM store.payouts p WHERE p.id = p_payout) = 'failed' THEN
		INSERT INTO store.payout_missing AS m (order_id, provider, paid_at)
		SELECT DISTINCT o.id, p.provider, o.paid_at
		  FROM store.payouts p
		  JOIN store.payout_lines l ON l.payout_id = p.id AND l.kind = 'payment'
		  JOIN store.orders o ON o.paid_provider = l.paid_provider AND o.payment_ref = l.paid_ref
		  LEFT JOIN store.payout_walks w ON w.kind = 'orders' AND w.provider = o.paid_provider
		 WHERE p.id = p_payout AND o.paid_at IS NOT NULL
		   AND (o.paid_at, o.id) <= (COALESCE(w.at_time, store.payout_start(o.paid_provider)), COALESCE(w.at_id, ''))
		   AND NOT store.payout_carries(o.paid_provider, o.payment_ref)
		ON CONFLICT (order_id) DO UPDATE
		   SET provider = EXCLUDED.provider, next_attempt_at = NULL, last_error = NULL, generation = m.generation + 1
		 WHERE m.provider IS NULL;
	ELSE
		DELETE FROM store.payout_missing m
		 USING store.payout_lines l, store.orders o
		 WHERE l.payout_id = p_payout AND l.kind = 'payment'
		   AND o.paid_provider = l.paid_provider AND o.payment_ref = l.paid_ref AND m.order_id = o.id;
	END IF;
END
$fn$;
"#
);

const CLAIM_SQL: &str = "\
WITH due AS ( \
  SELECT order_id FROM store.payout_missing WHERE next_attempt_at <= now() \
   ORDER BY next_attempt_at LIMIT 1 FOR UPDATE SKIP LOCKED \
) \
UPDATE store.payout_missing m SET attempts = m.attempts + 1, generation = m.generation + 1, \
       next_attempt_at = now() + make_interval(secs => $1) \
  FROM due WHERE m.order_id = due.order_id \
RETURNING m.order_id, m.attempts, m.generation";

/// Keeps the order when its provider `$3` had a payout by the time it was paid, else it is not missing.
const TOLD_SQL: &str = "\
WITH kept AS ( \
  UPDATE store.payout_missing SET provider = $3, next_attempt_at = NULL, last_error = NULL \
   WHERE order_id = $1 AND generation = $2 AND paid_at >= store.payout_start($3) RETURNING order_id \
) \
DELETE FROM store.payout_missing \
 WHERE order_id = $1 AND generation = $2 AND NOT EXISTS (SELECT 1 FROM kept)";

const RETRY_SQL: &str = "\
UPDATE store.payout_missing SET next_attempt_at = now() + make_interval(secs => $3), last_error = $4 \
 WHERE order_id = $1 AND generation = $2";

/// Has the differences and the missing orders looked for again soon.
pub(crate) async fn ask_check_on(conn: impl PgExecutor<'_>) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT store.ask_payout_walks()").execute(conn).await?;
    Ok(())
}

pub(crate) struct PayoutCheck;

impl TxHandler for PayoutCheck {
    fn call<'a>(&'a self, mut delivery: Delivery<'a>, payload: Vec<u8>) -> BoxFuture<'a, Result<(), BusError>> {
        Box::pin(async move {
            let fired: schedulerevents::Fired = serde_json::from_slice(&payload).map_err(BusError::from)?;
            if fired.name != PAYOUTS_SCHEDULE_NAME {
                return Ok(());
            }
            let conn = delivery.tx.downcast::<PgConnection>()?;
            ask_check_on(conn).await.map_err(BusError::transport)
        })
    }
}

impl Service {
    /// At most `pages` pages of the due walks.
    pub(crate) async fn walk_payouts(&self, pages: usize, limit: i32) -> Result<(), Error> {
        for _ in 0..pages {
            let more: bool = sqlx::query_scalar("SELECT store.walk_payouts($1)")
                .bind(limit)
                .fetch_one(&self.pool)
                .await
                .map_err(internal)?;
            if !more {
                break;
            }
        }
        Ok(())
    }

    /// Asks `payments` who charged the orders that seem missing. The first question without an answer ends the pass, so one
    /// that hangs costs one wait.
    pub(crate) async fn ask_charged_providers(&self, max: usize) -> Result<(), Error> {
        for _ in 0..max {
            let claimed: Option<(String, i32, i32)> = sqlx::query_as(CLAIM_SQL)
                .bind(JOB_LEASE.as_secs_f64())
                .fetch_optional(&self.pool)
                .await
                .map_err(internal)?;
            let Some((order_id, attempts, generation)) = claimed else {
                break;
            };
            // No transaction spans the question.
            let told = match self.charges() {
                Ok(charges) => answer(charges.charge_by_key(CALLER.to_owned(), order_id.clone())).await,
                Err(e) => Err(e),
            };
            let query = match &told {
                Ok(charge) => {
                    if charge.is_none() {
                        tracing::warn!(%order_id, "store: payments knows no charge of a paid order; it is not looked for in the payouts");
                    }
                    sqlx::query(TOLD_SQL)
                        .bind(&order_id)
                        .bind(generation)
                        .bind(charge.as_ref().map(|c| &c.provider))
                }
                Err(e) => {
                    tracing::warn!(%order_id, error = %e.msg, "store: the provider of a charge is not told; asking again");
                    sqlx::query(RETRY_SQL)
                        .bind(&order_id)
                        .bind(generation)
                        .bind(backoff_secs(attempts))
                        .bind(&e.msg)
                }
            };
            query.execute(&self.pool).await.map_err(internal)?;
            if told.is_err() {
                break;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "payout_checks_tests.rs"]
mod tests;
