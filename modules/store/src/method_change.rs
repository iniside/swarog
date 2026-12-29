//! Replacing the session of an unpaid order, for another payment method or because it ended: it is closed at its provider
//! before another one is opened, and only the provider's own word that it is expired replaces it.

use opsapi::Error;
use storeapi::{METHOD_CHANGE_NO_ANSWER, METHOD_CHANGE_PAID, METHOD_CHANGE_STILL_OPEN};

use crate::payments::PaymentProvider;

/// A row says that the store asked, or was about to ask, the provider to expire the order's session, or recorded one
/// it had asked to expire or replaced before. It goes when
/// the session is replaced: the expiry may still arrive after the provider answered that the session is open.
pub(crate) const SESSION_CLOSINGS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.payment_session_closings (
	order_id   text        NOT NULL REFERENCES store.orders (id),
	provider   text        NOT NULL,
	session_id text        NOT NULL,
	created_at timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT payment_session_closings_pkey PRIMARY KEY (order_id, provider, session_id)
);
"#;

pub(crate) const MARK_CLOSING_SQL: &str = "\
INSERT INTO store.payment_session_closings (order_id, provider, session_id) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING";

/// Leaves the order at the provider `$2` without a session. With `$3` the session it had stays known: it was closed
/// unpaid. A spent one is not added, it is already paid.
pub(crate) const REPLACE_SESSION_SQL: &str = "\
WITH unmarked AS ( \
  DELETE FROM store.payment_session_closings WHERE order_id = $1 \
), kept AS ( \
  INSERT INTO store.payment_session_methods (order_id, provider, session_id) \
  SELECT s.order_id, s.provider, s.session_id FROM store.payment_sessions s \
   WHERE s.order_id = $1 AND s.session_id IS NOT NULL AND $3::boolean \
  ON CONFLICT DO NOTHING \
) \
UPDATE store.payment_sessions SET provider = $2, session_id = NULL, redirect_url = NULL WHERE order_id = $1";

/// How one checkout session stands, by the provider's own word.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionState {
    /// The provider said that the session is expired: it can take no payment any more.
    Expired,
    /// The session brought a payment, returned since or not.
    Paid,
    Open,
    /// Everything else, with its reason: no answer, a refused call, a session the provider does not know.
    Unknown(String),
}

/// What a begun payment learnt from the provider about one session of the order.
pub(crate) struct Asked {
    pub(crate) session_id: String,
    /// Whether it brought one of the order's mismatched payments; `None` while nobody asked.
    pub(crate) spent: Option<bool>,
    pub(crate) state: Option<SessionState>,
    /// The state was asked for after a request to expire the session.
    pub(crate) after_expiry: bool,
}

/// Asks how the session stands, after a request to expire it when `expire` is set. Only the state counts: a failed
/// request may have expired the session all the same.
pub(crate) async fn ask_state(
    provider: &dyn PaymentProvider,
    order_id: &str,
    session_id: &str,
    expire: bool,
) -> SessionState {
    if expire {
        if let Err(e) = provider.expire_checkout(session_id).await {
            tracing::warn!(order_id, error = %e, "store: a checkout session to be replaced was not expired");
        }
    }
    let state = provider.session_state(order_id, session_id).await;
    if let SessionState::Unknown(why) = &state {
        tracing::warn!(order_id, error = %why, "store: the state of a checkout session is unknown");
    }
    state
}

pub(crate) fn session_paid() -> Error {
    Error::conflict(format!(
        "{METHOD_CHANGE_PAID}: the order's open checkout was already paid"
    ))
}

pub(crate) fn session_still_open() -> Error {
    Error::conflict(format!(
        "{METHOD_CHANGE_STILL_OPEN}: the order's checkout could not be closed and is still open"
    ))
}

pub(crate) fn session_unknown() -> Error {
    Error::conflict(format!(
        "{METHOD_CHANGE_NO_ANSWER}: the payment provider did not say how the order's checkout stands"
    ))
}

#[cfg(test)]
#[path = "method_change_tests.rs"]
mod tests;
