//! Putting a gift card on an unpaid order and taking it off. What happens to the row of the card is decided in the functions
//! below, each under the order's lock; the payment provider and `giftcards` are asked between them, with no connection held.
//! What a call leaves half done, `card_worker` ends.

use giftcardsapi::{HoldAnswer, Holds, NewHold};
use opsapi::{Error, Identity};
use std::sync::Arc;
use std::time::Duration;
use storeapi::{
    Order, OrderCard, OrderCardState, GIFT_CARDS_OFF, GIFT_CARD_ANOTHER, GIFT_CARD_BLOCKED, GIFT_CARD_CHANGING,
    GIFT_CARD_CLOSED, GIFT_CARD_EMPTY, GIFT_CARD_NO_ANSWER, GIFT_CARD_ORDER_NOT_OPEN, GIFT_CARD_ORDER_OF_COMPANY,
    GIFT_CARD_ORDER_RECURRING, GIFT_CARD_OTHER_CURRENCY, GIFT_CARD_UNKNOWN, NOTHING_TO_PAY,
};

use crate::catalog::is_uuid_text;
use crate::method_change::{session_paid, session_still_open, session_unknown, SessionState};
use crate::recurring_charges::answer;
use crate::service::{caller, internal, Service};

/// How long a card may be in `asking` or `removing`, which block paying, before the worker ends that.
pub(crate) const PATIENCE: Duration = Duration::from_secs(5 * 60);

/// How often the order of a held card is looked at: whoever cancels an order, an older store included, tells nobody.
pub(crate) const LOOK_AGAIN: Duration = Duration::from_secs(30);

pub(crate) const CARD_ON_ORDER_FUNCTIONS_DDL: &str = r#"
-- Marks the recorded session of the order as closing and names it, with the mismatched payments its provider brought. Nothing
-- without a session. The caller holds the order.
CREATE OR REPLACE FUNCTION store.close_recorded_session(p_order text, OUT closing_at text, OUT closing_id text,
	OUT mismatched text[])
LANGUAGE plpgsql VOLATILE AS $fn$
BEGIN
	SELECT s.provider, s.session_id,
	       ARRAY(SELECT m.payment_ref FROM store.mismatched_payments(p_order) m WHERE m.provider = s.provider)
	  INTO closing_at, closing_id, mismatched
	  FROM store.payment_sessions s WHERE s.order_id = p_order AND s.session_id IS NOT NULL;
	IF FOUND THEN
		INSERT INTO store.payment_session_closings (order_id, provider, session_id)
		VALUES (p_order, closing_at, closing_id) ON CONFLICT DO NOTHING;
	END IF;
END
$fn$;

-- Begins an attempt to put the card on the order, or goes on with the one that stands: 'asking', with what giftcards is to be
-- asked and the session to be closed first. 'on' when the card is there; the other words are refusals.
CREATE OR REPLACE FUNCTION store.put_card_on_order(p_order text, p_user text, p_card text, p_least bigint,
	p_patience double precision, OUT outcome text, OUT hold_key text, OUT hold_currency text, OUT hold_most bigint,
	OUT hold_least bigint, OUT closing_at text, OUT closing_id text, OUT mismatched text[])
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_order store.orders;
	v_card  store.order_cards;
BEGIN
	SELECT * INTO v_order FROM store.orders o WHERE o.id = p_order FOR UPDATE;
	IF NOT FOUND OR v_order.user_id <> p_user THEN
		outcome := 'no order';
		RETURN;
	END IF;
	SELECT * INTO v_card FROM store.order_cards c WHERE c.order_id = p_order AND c.state <> 'released';
	outcome := CASE
		WHEN v_card.state IN ('held', 'spending', 'spent') AND v_card.card_id = p_card THEN 'on'
		WHEN v_order.state <> 'pending' OR v_order.expires_at <= clock_timestamp() THEN 'not open'
		WHEN EXISTS (SELECT 1 FROM store.order_companies c WHERE c.order_id = p_order) THEN 'company'
		WHEN EXISTS (SELECT 1 FROM store.recurring_orders r WHERE r.order_id = p_order) THEN 'recurring'
		WHEN v_order.total = 0 THEN 'nothing to pay'
		WHEN v_card.state = 'held' THEN 'another'
		WHEN v_card.state <> 'asking' OR v_card.card_id <> p_card THEN 'changing'
		ELSE 'asking' END;
	IF outcome <> 'asking' THEN
		RETURN;
	END IF;
	IF v_card.id IS NULL THEN
		INSERT INTO store.order_cards (order_id, user_id, card_id, currency, at_most, least_left, next_attempt_at)
		VALUES (p_order, p_user, p_card, v_order.currency, v_order.total, p_least,
		        clock_timestamp() + make_interval(secs => p_patience))
		RETURNING * INTO v_card;
	END IF;
	hold_key := v_card.id;
	hold_currency := v_card.currency;
	hold_most := v_card.at_most;
	hold_least := v_card.least_left;
	SELECT s.closing_at, s.closing_id, s.mismatched INTO closing_at, closing_id, mismatched
	  FROM store.close_recorded_session(p_order) s;
END
$fn$;

-- Writes down what giftcards answered to an attempt: p_amount is held, or without one p_reason is why not. 'held', 'refused',
-- or 'gone' when the attempt was given up before. 'not open' when the order cannot be paid any more: the hold is let go.
CREATE OR REPLACE FUNCTION store.card_answered(p_order text, p_id text, p_amount bigint, p_number text, p_reason text,
	p_look double precision) RETURNS text
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_open  boolean;
	v_state text;
BEGIN
	SELECT o.state = 'pending' AND o.expires_at > clock_timestamp() INTO v_open
	  FROM store.orders o WHERE o.id = p_order FOR UPDATE;
	SELECT c.state INTO v_state FROM store.order_cards c WHERE c.id = p_id FOR UPDATE;
	IF v_state <> 'asking' THEN
		RETURN CASE WHEN v_state IN ('releasing', 'released') THEN 'gone' ELSE 'held' END;
	END IF;
	IF p_amount IS NULL THEN
		UPDATE store.order_cards SET state = 'released', reason = p_reason, released_at = now(), next_attempt_at = NULL,
		       updated_at = now() WHERE id = p_id;
		RETURN 'refused';
	END IF;
	UPDATE store.order_cards
	   SET state = CASE WHEN v_open THEN 'held' ELSE 'releasing' END, amount = p_amount, card_number = p_number,
	       reason = CASE WHEN NOT v_open THEN 'order_not_open' END, held_at = now(), updated_at = now(),
	       next_attempt_at = clock_timestamp() + make_interval(secs => CASE WHEN v_open THEN p_look ELSE 0 END)
	 WHERE id = p_id;
	RETURN CASE WHEN v_open THEN 'held' ELSE 'not open' END;
END
$fn$;

-- Takes the card off the order. 'off' without one; 'releasing' when it pays nothing any more and giftcards is to be told
-- about hold_key; 'removing' when the named session is to be closed first, for store.card_session_told with p_turn as turn.
CREATE OR REPLACE FUNCTION store.take_card_off_order(p_order text, p_user text, p_patience double precision,
	OUT outcome text, OUT hold_key text, OUT turn integer, OUT closing_at text, OUT closing_id text, OUT mismatched text[])
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_order store.orders;
	v_card  store.order_cards;
BEGIN
	SELECT * INTO v_order FROM store.orders o WHERE o.id = p_order FOR UPDATE;
	IF NOT FOUND OR v_order.user_id <> p_user THEN
		outcome := 'no order';
		RETURN;
	END IF;
	SELECT * INTO v_card FROM store.order_cards c WHERE c.order_id = p_order AND c.state <> 'released';
	outcome := CASE
		WHEN v_card.id IS NULL THEN 'off'
		WHEN v_card.state = 'releasing' THEN 'releasing'
		WHEN v_order.state <> 'pending' OR v_card.state NOT IN ('asking', 'held', 'removing') THEN 'not open'
		ELSE 'removing' END;
	hold_key := v_card.id;
	IF outcome <> 'removing' THEN
		RETURN;
	END IF;
	IF v_card.state <> 'asking' THEN
		SELECT s.closing_at, s.closing_id, s.mismatched INTO closing_at, closing_id, mismatched
		  FROM store.close_recorded_session(p_order) s;
	END IF;
	IF closing_id IS NULL THEN
		outcome := 'releasing';
		UPDATE store.order_cards SET state = 'releasing', reason = 'taken_off', next_attempt_at = now(), updated_at = now()
		 WHERE id = v_card.id;
	ELSIF v_card.state = 'held' THEN
		-- A new turn: what is told about the session of an earlier one does not count.
		UPDATE store.order_cards SET state = 'removing', generation = generation + 1, updated_at = now(),
		       next_attempt_at = clock_timestamp() + make_interval(secs => p_patience)
		 WHERE id = v_card.id RETURNING generation INTO v_card.generation;
	END IF;
	turn := v_card.generation;
END
$fn$;

-- Ends the turn of a card in 'removing' by whether its session is closed for good: 'releasing', or 'held' again. For a turn
-- that is over: 'releasing' when the card is off, else 'changing'.
CREATE OR REPLACE FUNCTION store.card_session_told(p_order text, p_id text, p_turn integer, p_closed boolean,
	p_look double precision) RETURNS text
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_off   boolean;
	v_state text;
BEGIN
	SELECT p_closed AND o.state = 'pending' INTO v_off FROM store.orders o WHERE o.id = p_order FOR UPDATE;
	UPDATE store.order_cards
	   SET state = CASE WHEN v_off THEN 'releasing' ELSE 'held' END, reason = CASE WHEN v_off THEN 'taken_off' END,
	       next_attempt_at = clock_timestamp() + make_interval(secs => CASE WHEN v_off THEN 0 ELSE p_look END),
	       updated_at = now()
	 WHERE id = p_id AND state = 'removing' AND generation = p_turn RETURNING state INTO v_state;
	IF FOUND THEN
		RETURN v_state;
	END IF;
	RETURN (SELECT CASE WHEN c.state IN ('releasing', 'released') THEN 'releasing' ELSE 'changing' END
	          FROM store.order_cards c WHERE c.id = p_id);
END
$fn$;
"#;

const PUT_SQL: &str = "SELECT * FROM store.put_card_on_order($1, $2, $3, $4, $5)";
const ANSWERED_SQL: &str = "SELECT store.card_answered($1, $2, $3, $4, $5, $6)";
const TAKE_OFF_SQL: &str = "SELECT * FROM store.take_card_off_order($1, $2, $3)";
const SESSION_TOLD_SQL: &str = "SELECT store.card_session_told($1, $2, $3, $4, $5)";

/// Before and after it the card pays nothing, so the order's lock is not needed.
const GIVE_UP_SQL: &str = "\
UPDATE store.order_cards SET state = 'releasing', reason = $2, next_attempt_at = now(), updated_at = now() \
 WHERE id = $1 AND state = 'asking'";

/// The recorded session of the order; `closing_id` is `None` without one.
#[derive(sqlx::FromRow)]
struct Closing {
    closing_at: Option<String>,
    closing_id: Option<String>,
    mismatched: Option<Vec<String>>,
}

#[derive(sqlx::FromRow)]
struct PutRow {
    outcome: String,
    hold_key: Option<String>,
    hold_currency: Option<String>,
    hold_most: Option<i64>,
    hold_least: Option<i64>,
    #[sqlx(flatten)]
    closing: Closing,
}

#[derive(sqlx::FromRow)]
struct TakeOffRow {
    outcome: String,
    hold_key: Option<String>,
    turn: Option<i32>,
    #[sqlx(flatten)]
    closing: Closing,
}

pub(crate) fn refused(word: &str, why: &str) -> Error {
    Error::conflict(format!("{word}: {why}"))
}

pub(crate) fn card_changing() -> Error {
    refused(
        GIFT_CARD_CHANGING,
        "the gift card of the order is being put on or taken off; try again in a moment",
    )
}

pub(crate) fn nothing_to_pay() -> Error {
    refused(NOTHING_TO_PAY, "nothing is left to pay for the order")
}

pub(crate) fn not_open() -> Error {
    refused(GIFT_CARD_ORDER_NOT_OPEN, "the order cannot be paid any more")
}

fn no_answer() -> Error {
    Error::unavailable(format!("{GIFT_CARD_NO_ANSWER}: gift cards gave no answer; try again"))
}

/// The error for a refusal of the functions above.
fn refusal(outcome: &str) -> Error {
    match outcome {
        "no order" => Error::not_found("no such order"),
        "not open" => not_open(),
        "company" => refused(GIFT_CARD_ORDER_OF_COMPANY, "an order of a company takes no gift card"),
        "recurring" => refused(
            GIFT_CARD_ORDER_RECURRING,
            "an order of a subscription takes no gift card",
        ),
        "nothing to pay" => nothing_to_pay(),
        "another" => refused(GIFT_CARD_ANOTHER, "another gift card is on the order"),
        "changing" | "gone" => card_changing(),
        other => internal(format!("unknown outcome {other:?} of a gift card")),
    }
}

/// The word and text of a hold that `giftcards` refused for good.
fn refused_hold(answer: &HoldAnswer) -> Option<(&'static str, &'static str)> {
    Some(match answer {
        HoldAnswer::SwitchedOff => (GIFT_CARDS_OFF, "gift cards are switched off"),
        HoldAnswer::NoSuchCard => (GIFT_CARD_UNKNOWN, "there is no such gift card"),
        HoldAnswer::CardBlocked => (GIFT_CARD_BLOCKED, "the gift card is blocked"),
        HoldAnswer::CardClosed => (GIFT_CARD_CLOSED, "the gift card is closed"),
        HoldAnswer::OtherCurrency => (GIFT_CARD_OTHER_CURRENCY, "the gift card is in another currency"),
        HoldAnswer::Nothing => (GIFT_CARD_EMPTY, "there is too little on the gift card"),
        HoldAnswer::Released => (GIFT_CARD_CHANGING, "the gift card was taken off meanwhile"),
        HoldAnswer::Held { .. } | HoldAnswer::Spent { .. } | HoldAnswer::OtherContents => return None,
    })
}

/// The card of an order as its buyer reads it. `state` is one of those that are not releasing or released.
pub(crate) fn shown(
    card_id: String,
    number: Option<String>,
    state: &str,
    amount: Option<i64>,
    total: i64,
) -> OrderCard {
    OrderCard {
        card_id,
        number,
        state: match state {
            "asking" => OrderCardState::Adding,
            "removing" => OrderCardState::Removing,
            _ => OrderCardState::On,
        },
        amount,
        left_to_pay: total - amount.unwrap_or(0),
        refunded_in_parts: None,
    }
}

impl Service {
    pub(crate) fn holds(&self) -> Result<&Arc<dyn Holds>, Error> {
        self.holds
            .get()
            .ok_or_else(|| Error::unavailable("giftcards is not connected"))
    }

    pub(crate) async fn put_card_on_order(
        &self,
        identity: Identity,
        order_id: String,
        card_id: String,
    ) -> Result<Order, Error> {
        let user = caller(&identity, "put a gift card on an order")?;
        if !is_uuid_text(&order_id) {
            return Err(refusal("no order"));
        }
        if !is_uuid_text(&card_id) {
            return Err(refused(GIFT_CARD_UNKNOWN, "there is no such gift card"));
        }
        let put: PutRow = sqlx::query_as(PUT_SQL)
            .bind(&order_id)
            .bind(&user)
            .bind(&card_id)
            .bind(self.smallest_payable)
            .bind(PATIENCE.as_secs_f64())
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        if put.outcome == "on" {
            return self.order_with_card(&order_id).await;
        }
        let (Some(key), Some(currency), Some(at_most), Some(least_left)) =
            (put.hold_key, put.hold_currency, put.hold_most, put.hold_least)
        else {
            return Err(refusal(&put.outcome));
        };
        if let Err(e) = self.close_for_card(&order_id, &put.closing).await {
            self.give_up_card(&key, "session_not_closed").await?;
            return Err(e);
        }
        let hold = NewHold {
            key: key.clone(),
            card_id,
            user_id: user,
            order_id: Some(order_id.clone()),
            currency,
            at_most,
            least_left,
        };
        let asked = match self.holds() {
            Ok(holds) => answer(holds.hold(hold)).await,
            Err(e) => Err(e),
        };
        let told = match asked {
            Ok(told) => told,
            Err(e) => {
                tracing::warn!(order_id, error = %e.msg, "store: a gift card has no answer about its hold");
                return Err(no_answer());
            }
        };
        let refused_for = refused_hold(&told);
        let (amount, number) = match &told {
            HoldAnswer::Held { amount, number } => (Some(*amount), number.as_deref()),
            _ if refused_for.is_some() => (None, None),
            other => {
                tracing::error!(
                    order_id,
                    key,
                    ?other,
                    "store: the hold of a new gift card is not its own"
                );
                self.give_up_card(&key, "unexpected_hold").await?;
                return Err(no_answer());
            }
        };
        let outcome: String = sqlx::query_scalar(ANSWERED_SQL)
            .bind(&order_id)
            .bind(&key)
            .bind(amount)
            .bind(number)
            .bind(refused_for.map(|(word, _)| word))
            .bind(LOOK_AGAIN.as_secs_f64())
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        match (refused_for, outcome.as_str()) {
            (Some((word, why)), _) => Err(refused(word, why)),
            (None, "held") => self.order_with_card(&order_id).await,
            (None, other) => Err(refusal(other)),
        }
    }

    pub(crate) async fn take_card_off_order(&self, identity: Identity, order_id: String) -> Result<Order, Error> {
        let user = caller(&identity, "take a gift card off an order")?;
        if !is_uuid_text(&order_id) {
            return Err(refusal("no order"));
        }
        let taken: TakeOffRow = sqlx::query_as(TAKE_OFF_SQL)
            .bind(&order_id)
            .bind(&user)
            .bind(PATIENCE.as_secs_f64())
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        let mut outcome = taken.outcome;
        if let ("removing", Some(key)) = (outcome.as_str(), &taken.hold_key) {
            let closed = self.close_for_card(&order_id, &taken.closing).await;
            outcome = sqlx::query_scalar(SESSION_TOLD_SQL)
                .bind(&order_id)
                .bind(key)
                .bind(taken.turn)
                .bind(closed.is_ok())
                .bind(LOOK_AGAIN.as_secs_f64())
                .fetch_one(&self.pool)
                .await
                .map_err(internal)?;
            closed?;
        }
        match (outcome.as_str(), &taken.hold_key) {
            ("off", _) => {}
            ("releasing", Some(key)) => self.release_now(key).await,
            // The session is closed, but the order stopped being pending meanwhile.
            ("held", _) => return Err(not_open()),
            (other, _) => return Err(refusal(other)),
        }
        self.order_with_card(&order_id).await
    }

    /// Goes on only when the session can surely take no payment any more: it is closed, or already brought a payment that
    /// did not pay the order.
    async fn close_for_card(&self, order_id: &str, closing: &Closing) -> Result<(), Error> {
        let (Some(at), Some(session_id)) = (&closing.closing_at, &closing.closing_id) else {
            return Ok(());
        };
        match self.ask_holder(at, order_id, session_id, true).await {
            SessionState::Expired => Ok(()),
            SessionState::Paid => {
                let mismatched = closing.mismatched.as_deref().unwrap_or_default();
                if !mismatched.is_empty() && self.is_spent(order_id, at, session_id, mismatched).await? {
                    return Ok(());
                }
                Err(session_paid())
            }
            SessionState::Open => Err(session_still_open()),
            SessionState::Unknown(_) => Err(session_unknown()),
        }
    }

    /// Ends an attempt that may have a hold. The key is told to `giftcards` even when it was never asked: another call may
    /// be asking under it now.
    async fn give_up_card(&self, key: &str, reason: &str) -> Result<(), Error> {
        sqlx::query(GIVE_UP_SQL)
            .bind(key)
            .bind(reason)
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        self.release_now(key).await;
        Ok(())
    }

    pub(crate) async fn order_with_card(&self, order_id: &str) -> Result<Order, Error> {
        self.load_order(order_id)
            .await?
            .ok_or_else(|| internal(format!("order {order_id} vanished")))
    }
}

#[cfg(test)]
#[path = "card_on_order_tests.rs"]
pub(crate) mod tests;
