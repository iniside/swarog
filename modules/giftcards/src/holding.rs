//! Holding a part of a card for an order, and what becomes of it. Each call is one function of the database, which takes
//! the row of the hold first and the card's after it.

use async_trait::async_trait;
use giftcardsapi::{
    GiveBackAnswer, HoldAnswer, Holds, NewHold, ReleaseAnswer, SpendAnswer, MAX_HOLD_KEY_BYTES, MAX_ORDER_ID_BYTES,
    MAX_RETURN_KEY_BYTES,
};
use opsapi::Error;

use crate::reading::{can_be_a_card, unavailable};
use crate::Service;

pub(crate) const FUNCTIONS_DDL: &str = r#"
-- A card as its owner sees it (giftcardsapi::Card), with what is held on it.
CREATE OR REPLACE FUNCTION giftcards.card_with_holds(c giftcards.cards) RETURNS json
LANGUAGE sql STABLE AS $$
	SELECT (giftcards.card_shown(c)::jsonb || jsonb_build_object('held',
	        (SELECT COALESCE(sum(h.amount), 0)::bigint FROM giftcards.holds h WHERE h.card_id = c.id AND h.state = 'held')
	       ))::json
$$;

-- giftcards.add_card, with what is held on a card that was theirs already.
CREATE OR REPLACE FUNCTION giftcards.add_card_with_holds(p_user text, p_digest bytea, p_tries integer, p_cards bigint,
	OUT outcome text, OUT card json)
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	SELECT a.outcome, a.card INTO outcome, card FROM giftcards.add_card(p_user, p_digest, p_tries, p_cards) a;
	IF card IS NOT NULL THEN
		SELECT giftcards.card_with_holds(c) INTO card FROM giftcards.cards c WHERE c.id = card ->> 'id';
	END IF;
END
$$;

-- Holds a part of a card once per key; worth is what is held. 'held', or a refusal, which is kept: 'off', 'no such card',
-- 'closed', 'blocked', 'other currency', 'nothing'. A key that is there gives the same answer again, or 'released' or
-- 'spent' once it ended so, or 'other contents'.
CREATE OR REPLACE FUNCTION giftcards.hold(p_key text, p_card text, p_user text, p_order text, p_currency text,
	p_at_most bigint, p_least_left bigint, OUT outcome text, OUT worth bigint)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_hold giftcards.holds;
	v_card giftcards.cards;
BEGIN
	INSERT INTO giftcards.holds (key, card_id, order_id, currency, at_most, least_left, state, ended_at)
	VALUES (p_key, p_card, p_order, p_currency, p_at_most, p_least_left, 'released', now())
	ON CONFLICT DO NOTHING;
	IF NOT FOUND THEN
		SELECT * INTO v_hold FROM giftcards.holds h WHERE h.key = p_key FOR UPDATE;
		IF v_hold.card_id IS NULL THEN
			outcome := 'released';
		ELSIF (v_hold.card_id, v_hold.order_id, v_hold.currency, v_hold.at_most, v_hold.least_left)
		      IS DISTINCT FROM (p_card, p_order, p_currency, p_at_most, p_least_left)
		   OR (v_hold.refusal IS DISTINCT FROM 'no such card'
		       AND EXISTS (SELECT 1 FROM giftcards.cards c WHERE c.id = p_card AND c.user_id <> p_user)) THEN
			outcome := 'other contents';
		ELSE
			outcome := COALESCE(v_hold.refusal, v_hold.state);
			worth := v_hold.amount;
		END IF;
		RETURN;
	END IF;
	SELECT * INTO v_card FROM giftcards.cards c WHERE c.id = p_card AND c.user_id = p_user FOR UPDATE;
	worth := CASE WHEN v_card.balance >= p_at_most THEN p_at_most
	              ELSE LEAST(v_card.balance, p_at_most - p_least_left) END;
	outcome := CASE WHEN NOT giftcards.switched_on() THEN 'off'
	                WHEN v_card.id IS NULL THEN 'no such card'
	                WHEN v_card.closed_at IS NOT NULL THEN 'closed'
	                WHEN v_card.blocked_at IS NOT NULL THEN 'blocked'
	                WHEN v_card.currency <> p_currency THEN 'other currency'
	                WHEN worth <= 0 THEN 'nothing'
	                ELSE 'held' END;
	IF outcome <> 'held' THEN
		UPDATE giftcards.holds h SET refusal = outcome WHERE h.key = p_key;
		RETURN;
	END IF;
	UPDATE giftcards.holds h SET state = 'held', amount = worth, ended_at = NULL WHERE h.key = p_key;
	PERFORM giftcards.add_movement(p_card, 'hold/' || p_key, 'paid', -worth, p_order, NULL, NULL);
END
$$;

-- Ends a hold and gives its value back to the card, from which it is removed at once when that is closed. 'released', also
-- for a key nobody knew, which is kept; 'spent' with its worth when it ended so before.
CREATE OR REPLACE FUNCTION giftcards.release(p_key text, OUT outcome text, OUT worth bigint)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_hold   giftcards.holds;
	v_closed boolean;
BEGIN
	outcome := 'released';
	INSERT INTO giftcards.holds (key, state, ended_at) VALUES (p_key, 'released', now()) ON CONFLICT DO NOTHING;
	IF FOUND THEN
		RETURN;
	END IF;
	SELECT * INTO v_hold FROM giftcards.holds h WHERE h.key = p_key FOR UPDATE;
	IF v_hold.state <> 'held' THEN
		outcome := v_hold.state;
		worth := v_hold.amount;
		RETURN;
	END IF;
	SELECT c.closed_at IS NOT NULL INTO v_closed FROM giftcards.cards c WHERE c.id = v_hold.card_id FOR UPDATE;
	UPDATE giftcards.holds h SET state = 'released', ended_at = now() WHERE h.key = p_key;
	PERFORM giftcards.add_movement(v_hold.card_id, 'release/' || p_key, 'released', v_hold.amount, v_hold.order_id,
	                               NULL, NULL);
	IF v_closed THEN
		PERFORM giftcards.add_movement(v_hold.card_id, 'release removed/' || p_key, 'removed', -v_hold.amount,
		                               v_hold.order_id, NULL, NULL);
	END IF;
END
$$;

-- Ends a hold as spent: 'spent' with its worth, now or before; 'released'; 'no such hold'.
CREATE OR REPLACE FUNCTION giftcards.spend(p_key text, OUT outcome text, OUT worth bigint)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_hold giftcards.holds;
BEGIN
	SELECT * INTO v_hold FROM giftcards.holds h WHERE h.key = p_key FOR UPDATE;
	IF NOT FOUND THEN
		outcome := 'no such hold';
	ELSIF v_hold.state = 'released' THEN
		outcome := 'released';
	ELSE
		UPDATE giftcards.holds h SET state = 'spent', ended_at = now() WHERE h.key = p_key AND h.state = 'held';
		outcome := 'spent';
		worth := v_hold.amount;
	END IF;
END
$$;

-- Gives a part of a spent hold back to the card, once per key of the return; a hold that stands is spent first. 'returned';
-- 'other contents'; 'too much' with worth as what is left; 'card closed'; 'released'; 'no such hold'.
CREATE OR REPLACE FUNCTION giftcards.give_back(p_key text, p_return text, p_amount bigint, OUT outcome text,
	OUT worth bigint)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_hold  giftcards.holds;
	v_there bigint;
BEGIN
	SELECT s.outcome INTO outcome FROM giftcards.spend(p_key) s;
	IF outcome <> 'spent' THEN
		RETURN;
	END IF;
	SELECT * INTO v_hold FROM giftcards.holds h WHERE h.key = p_key;
	SELECT r.amount INTO v_there FROM giftcards.returns r WHERE r.hold_key = p_key AND r.key = p_return;
	IF FOUND THEN
		outcome := CASE WHEN v_there = p_amount THEN 'returned' ELSE 'other contents' END;
		RETURN;
	END IF;
	worth := v_hold.amount - (SELECT COALESCE(sum(r.amount), 0) FROM giftcards.returns r WHERE r.hold_key = p_key);
	IF p_amount > worth THEN
		outcome := 'too much';
		RETURN;
	END IF;
	PERFORM 1 FROM giftcards.cards c WHERE c.id = v_hold.card_id AND c.closed_at IS NULL FOR UPDATE;
	IF NOT FOUND THEN
		outcome := 'card closed';
		RETURN;
	END IF;
	INSERT INTO giftcards.returns (hold_key, key, amount) VALUES (p_key, p_return, p_amount);
	-- Neither key has a space in it, so no two pairs make the same key of the ledger.
	PERFORM giftcards.add_movement(v_hold.card_id, 'return/' || p_key || ' ' || p_return, 'returned', p_amount,
	                               v_hold.order_id, NULL, NULL);
	outcome := 'returned';
END
$$;
"#;

const HOLD_SQL: &str = "\
SELECT h.outcome, h.worth, (SELECT c.number FROM giftcards.cards c WHERE c.id = $2) \
  FROM giftcards.hold($1, $2, $3, $4, $5, $6, $7) h";
const RELEASE_SQL: &str = "SELECT outcome, worth FROM giftcards.release($1)";
const SPEND_SQL: &str = "SELECT outcome, worth FROM giftcards.spend($1)";
const GIVE_BACK_SQL: &str = "SELECT outcome, worth FROM giftcards.give_back($1, $2, $3)";

/// What a function above answers: its word, and the amount that goes with some of them.
type Told = (String, Option<i64>);

fn check_name(what: &str, text: &str, max: usize) -> Result<(), Error> {
    if text.is_empty() || text.len() > max || !text.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(Error::invalid(format!(
            "{what} must be ASCII without spaces, from 1 to {max} bytes"
        )));
    }
    Ok(())
}

fn check(hold: &NewHold) -> Result<(), Error> {
    check_name("the key", &hold.key, MAX_HOLD_KEY_BYTES)?;
    if let Some(order) = &hold.order_id {
        check_name("order_id", order, MAX_ORDER_ID_BYTES)?;
    }
    if hold.user_id.contains('\0') {
        return Err(Error::invalid("user_id must not contain a NUL byte"));
    }
    if hold.currency.len() != 3 || !hold.currency.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(Error::invalid("currency must be three capital letters"));
    }
    if hold.at_most < 1 || hold.least_left < 0 {
        return Err(Error::invalid("at_most must be above zero and least_left not below it"));
    }
    Ok(())
}

fn unknown(call: &str, told: &Told) -> Error {
    tracing::error!(call, ?told, "giftcards: a hold has an unknown answer");
    Error::internal("giftcards: what became of the hold cannot be told")
}

#[async_trait]
impl Holds for Service {
    async fn hold(&self, hold: NewHold) -> Result<HoldAnswer, Error> {
        check(&hold)?;
        if !can_be_a_card(&hold.card_id) {
            return Ok(HoldAnswer::NoSuchCard);
        }
        let (word, worth, number): (String, Option<i64>, Option<String>) = sqlx::query_as(HOLD_SQL)
            .bind(&hold.key)
            .bind(&hold.card_id)
            .bind(&hold.user_id)
            .bind(&hold.order_id)
            .bind(&hold.currency)
            .bind(hold.at_most)
            .bind(hold.least_left)
            .fetch_one(&self.pool)
            .await
            .map_err(unavailable)?;
        Ok(match (word.as_str(), worth) {
            ("held", Some(amount)) => HoldAnswer::Held { amount, number },
            ("spent", Some(amount)) => HoldAnswer::Spent { amount },
            ("released", _) => HoldAnswer::Released,
            ("other contents", _) => HoldAnswer::OtherContents,
            ("off", _) => HoldAnswer::SwitchedOff,
            ("no such card", _) => HoldAnswer::NoSuchCard,
            ("blocked", _) => HoldAnswer::CardBlocked,
            ("closed", _) => HoldAnswer::CardClosed,
            ("other currency", _) => HoldAnswer::OtherCurrency,
            ("nothing", _) => HoldAnswer::Nothing,
            _ => return Err(unknown("hold", &(word, worth))),
        })
    }

    async fn release(&self, key: String) -> Result<ReleaseAnswer, Error> {
        check_name("the key", &key, MAX_HOLD_KEY_BYTES)?;
        let told: Told = sqlx::query_as(RELEASE_SQL)
            .bind(&key)
            .fetch_one(&self.pool)
            .await
            .map_err(unavailable)?;
        match (told.0.as_str(), told.1) {
            ("released", _) => Ok(ReleaseAnswer::Released),
            ("spent", Some(amount)) => Ok(ReleaseAnswer::Spent { amount }),
            _ => Err(unknown("release", &told)),
        }
    }

    async fn spend(&self, key: String) -> Result<SpendAnswer, Error> {
        check_name("the key", &key, MAX_HOLD_KEY_BYTES)?;
        let told: Told = sqlx::query_as(SPEND_SQL)
            .bind(&key)
            .fetch_one(&self.pool)
            .await
            .map_err(unavailable)?;
        match (told.0.as_str(), told.1) {
            ("spent", Some(amount)) => Ok(SpendAnswer::Spent { amount }),
            ("released", _) => Ok(SpendAnswer::Released),
            ("no such hold", _) => Ok(SpendAnswer::NoSuchHold),
            _ => Err(unknown("spend", &told)),
        }
    }

    async fn give_back(&self, key: String, return_key: String, amount: i64) -> Result<GiveBackAnswer, Error> {
        check_name("the key", &key, MAX_HOLD_KEY_BYTES)?;
        check_name("return_key", &return_key, MAX_RETURN_KEY_BYTES)?;
        if amount < 1 {
            return Err(Error::invalid("the amount must be above zero"));
        }
        let told: Told = sqlx::query_as(GIVE_BACK_SQL)
            .bind(&key)
            .bind(&return_key)
            .bind(amount)
            .fetch_one(&self.pool)
            .await
            .map_err(unavailable)?;
        match (told.0.as_str(), told.1) {
            ("returned", _) => Ok(GiveBackAnswer::Returned),
            ("other contents", _) => Ok(GiveBackAnswer::OtherContents),
            ("too much", Some(left)) => Ok(GiveBackAnswer::TooMuch { left }),
            ("card closed", _) => Ok(GiveBackAnswer::CardClosed),
            ("released", _) => Ok(GiveBackAnswer::Released),
            ("no such hold", _) => Ok(GiveBackAnswer::NoSuchHold),
            _ => Err(unknown("give_back", &told)),
        }
    }
}

#[cfg(test)]
#[path = "holding_tests.rs"]
mod tests;
