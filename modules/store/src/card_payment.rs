//! Paying an unpaid order with nothing but the gift card on it. The hold is the money, so no other module is asked: the
//! order is marked paid as any other, and `card_worker` tells `giftcards` that the hold is spent.

use opsapi::{Error, Identity};
use storeapi::{Order, GIFT_CARD_NOT_ENOUGH};

use crate::card_on_order::{card_changing, not_open, refused};
use crate::catalog::is_uuid_text;
use crate::method_change::session_still_open;
use crate::order_cards::BY_CARD;
use crate::orders::{PaidOutcome, VerifiedPayment};
use crate::payments::TAKEOVER_GRACE;
use crate::service::{caller, internal, Service};

pub(crate) const CARD_PAYMENT_FUNCTIONS_DDL: &str = r#"
-- Locks the order with its products and says whether the card on it can pay it now: 'pay' with the row of the card and its
-- amount, 'paid' when a card did before. No session is being opened beside a card that covers all, so what may be left is
-- one whose answer was lost, whose page nobody was given: it is looked for.
CREATE OR REPLACE FUNCTION store.card_to_pay_order(p_order text, p_user text, p_grace double precision,
	OUT outcome text, OUT hold_key text, OUT paid_amount bigint, OUT paid_currency text)
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_order store.orders;
	v_card  store.order_cards;
BEGIN
	PERFORM store.lock_order_with_products(p_order);
	SELECT * INTO v_order FROM store.orders o WHERE o.id = p_order;
	IF NOT FOUND OR v_order.user_id <> p_user THEN
		outcome := 'no order';
		RETURN;
	END IF;
	SELECT * INTO v_card FROM store.order_cards c WHERE c.order_id = p_order AND c.state <> 'released';
	outcome := CASE
		WHEN v_order.paid_provider = 'giftcards' THEN 'paid'
		WHEN v_order.state <> 'pending' OR v_order.expires_at <= clock_timestamp() THEN 'not open'
		WHEN v_card.state IN ('asking', 'removing', 'releasing') THEN 'changing'
		WHEN v_card.state IS DISTINCT FROM 'held' OR store.provider_due(p_order) > 0 THEN 'not enough'
		-- The session the order had is closed before the card is held, and marked. One without the mark came later.
		WHEN EXISTS (SELECT 1 FROM store.payment_sessions s
		              WHERE s.order_id = p_order AND s.session_id IS NOT NULL AND NOT EXISTS (
		                    SELECT 1 FROM store.payment_session_closings c
		                     WHERE c.order_id = s.order_id AND c.provider = s.provider AND c.session_id = s.session_id))
		  OR EXISTS (SELECT 1 FROM store.payment_jobs j
		              WHERE j.order_id = p_order AND j.kind = 'expire_checkout' AND j.state <> 'done') THEN 'session open'
		ELSE 'pay' END;
	IF outcome <> 'pay' THEN
		RETURN;
	END IF;
	hold_key := v_card.id;
	paid_amount := v_card.amount;
	paid_currency := v_card.currency;
	INSERT INTO store.session_takeovers (order_id, provider, next_attempt_at)
	SELECT s.order_id, s.provider, now() + make_interval(secs => p_grace) FROM store.payment_sessions s
	 WHERE s.order_id = p_order AND s.session_id IS NULL
	ON CONFLICT DO NOTHING;
END
$fn$;
"#;

const TO_PAY_SQL: &str = "SELECT * FROM store.card_to_pay_order($1, $2, $3)";

#[derive(sqlx::FromRow)]
struct ToPayRow {
    outcome: String,
    hold_key: Option<String>,
    paid_amount: Option<i64>,
    paid_currency: Option<String>,
}

impl Service {
    pub(crate) async fn pay_order_with_card(&self, identity: Identity, order_id: String) -> Result<Order, Error> {
        let user = caller(&identity, "pay an order with a gift card")?;
        if !is_uuid_text(&order_id) {
            return Err(Error::not_found("no such order"));
        }
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let to_pay: ToPayRow = sqlx::query_as(TO_PAY_SQL)
            .bind(&order_id)
            .bind(&user)
            .bind(TAKEOVER_GRACE.as_secs_f64())
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        match (
            to_pay.outcome.as_str(),
            to_pay.hold_key,
            to_pay.paid_amount,
            to_pay.paid_currency,
        ) {
            ("pay", Some(payment_ref), Some(amount), Some(currency)) => {
                let fact = VerifiedPayment {
                    order_id: order_id.clone(),
                    provider: BY_CARD.to_owned(),
                    payment_ref,
                    amount,
                    currency,
                    method: None,
                    session_id: None,
                };
                let outcome = self.mark_paid_on(&mut tx, &fact).await?;
                if outcome != PaidOutcome::Paid {
                    return Err(internal(format!(
                        "a gift card that covers order {order_id} did not pay it: {outcome:?}"
                    )));
                }
                tx.commit().await.map_err(internal)?;
            }
            ("paid", ..) => tx.rollback().await.map_err(internal)?,
            ("no order", ..) => return Err(Error::not_found("no such order")),
            ("not open", ..) => return Err(not_open()),
            ("changing", ..) => return Err(card_changing()),
            ("not enough", ..) => {
                return Err(refused(
                    GIFT_CARD_NOT_ENOUGH,
                    "no gift card on the order covers all of it",
                ))
            }
            ("session open", ..) => return Err(session_still_open()),
            (other, ..) => {
                return Err(internal(format!(
                    "unknown outcome {other:?} of paying with a gift card"
                )))
            }
        }
        self.order_with_card(&order_id).await
    }
}

#[cfg(test)]
#[path = "card_payment_tests.rs"]
pub(crate) mod tests;
