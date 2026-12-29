//! How long a payment session may live: as long as its order, and never longer than a provider keeps one open.

use std::time::Duration;

/// Stripe refuses a session that would live over 24 hours.
pub(crate) const SESSION_LIFE: Duration = Duration::from_secs(23 * 60 * 60);

/// The end the order's newest session was opened with. A session of an older store has no row and ends with its order.
pub(crate) const SESSION_ENDS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.payment_session_ends (
	order_id text        CONSTRAINT payment_session_ends_pkey PRIMARY KEY REFERENCES store.orders (id) ON DELETE CASCADE,
	ends_at  timestamptz NOT NULL
);
"#;

/// Gives the order `$1` at least `$2` seconds from now and answers the end of the session to be opened, at most `$4`
/// seconds from now.
// The provider's idempotency key names the end of the session in whole seconds. `$3` puts the session after a replaced
// one at least a second later, and no press goes back: a repeated key would answer with the replaced session.
pub(crate) const MOVE_EXPIRY_SQL: &str = "\
WITH o AS ( \
  UPDATE store.orders SET updated_at = now(), \
         expires_at = GREATEST(now() + make_interval(secs => $2), expires_at + make_interval(secs => $3)) \
   WHERE id = $1 RETURNING id, expires_at \
), r AS ( \
  UPDATE store.reservations SET expires_at = (SELECT expires_at FROM o) WHERE hold_id = $1 \
), e AS ( \
  INSERT INTO store.payment_session_ends AS e (order_id, ends_at) \
  SELECT o.id, LEAST(o.expires_at, now() + make_interval(secs => $4)) FROM o \
  ON CONFLICT (order_id) DO UPDATE \
     SET ends_at = LEAST((SELECT o.expires_at FROM o), \
                         GREATEST(EXCLUDED.ends_at, e.ends_at + make_interval(secs => $3))) \
  RETURNING ends_at \
) \
SELECT extract(epoch FROM ends_at)::float8, \
       to_char(ends_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') FROM e";

#[cfg(test)]
#[path = "session_end_tests.rs"]
mod tests;
