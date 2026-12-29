//! The present of an order: what it may say, until when it changes, and the ERP's read that ends it. `set_address` and
//! `hand_out_order` lock the order's row in `shipments` before either reads the present or the mark.

use opsapi::{Error, Status};
use shippingapi::{
    Present, MAX_PRESENT_MESSAGE_CHARS, MAX_PRESENT_WISH_DAYS, PRESENT_DAY_REFUSED, PRESENT_FIXED,
    PRESENT_MESSAGE_REFUSED,
};
use sqlx::PgConnection;

use crate::order_locker::refusal;
use crate::service::internal;

pub(crate) const PRESENTS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS shipping.order_presents (
	order_id    text    CONSTRAINT order_presents_pkey PRIMARY KEY
	                    REFERENCES shipping.addresses (order_id) ON DELETE CASCADE,
	message     text    NOT NULL CHECK (char_length(message) <= 300),
	wished_on   date,
	hide_prices boolean NOT NULL,
	CHECK (message <> '' OR wished_on IS NOT NULL OR hide_prices)
);

-- A row once the ERP was given the address of an order: from then on its present stays as it is.
CREATE TABLE IF NOT EXISTS shipping.handed_orders (
	order_id  text        CONSTRAINT handed_orders_pkey PRIMARY KEY
	                      REFERENCES shipping.addresses (order_id) ON DELETE CASCADE,
	handed_at timestamptz NOT NULL DEFAULT now()
);

-- The address, the email and the present of an order for the ERP. VOLATILE, so that each statement sees what was
-- committed while the one before it waited: all is read after the lock that a change holds, and by one statement.
CREATE OR REPLACE FUNCTION shipping.hand_out_order(p_order text) RETURNS TABLE (
	recipient text, line1 text, line2 text, postal_code text, city text, country text, phone text, email text,
	message text, wished_day text, hide_prices boolean
) LANGUAGE plpgsql VOLATILE AS $fn$
BEGIN
	PERFORM 1 FROM shipping.shipments s WHERE s.order_id = p_order FOR UPDATE;
	-- Then there was no address either, and one written since is not under the lock: the next read hands it out.
	IF NOT FOUND THEN
		RETURN;
	END IF;
	-- The key locks wait for a purge that deletes the rows and then find none.
	INSERT INTO shipping.handed_orders (order_id)
	SELECT a.order_id FROM shipping.addresses a WHERE a.order_id = p_order FOR KEY SHARE
	ON CONFLICT DO NOTHING;
	INSERT INTO shipping.handed_lockers (order_id)
	SELECT l.order_id FROM shipping.order_lockers l WHERE l.order_id = p_order FOR KEY SHARE
	ON CONFLICT DO NOTHING;
	RETURN QUERY
	SELECT a.recipient, a.line1, a.line2, a.postal_code, a.city, a.country, a.phone, e.email,
	       p.message, to_char(p.wished_on, 'YYYY-MM-DD'), p.hide_prices
	  FROM shipping.addresses a
	  LEFT JOIN shipping.order_emails e ON e.order_id = a.order_id
	  LEFT JOIN shipping.order_presents p ON p.order_id = a.order_id
	 WHERE a.order_id = p_order;
END
$fn$;
"#;

// The days are written out and compared as text, so a day that does not exist fits none.
const HELD_SQL: &str = "\
SELECT p.message, to_char(p.wished_on, 'YYYY-MM-DD'), p.hide_prices, \
       EXISTS (SELECT 1 FROM shipping.handed_orders h WHERE h.order_id = $1), \
       EXISTS (SELECT 1 FROM generate_series(1, $3::int) n \
                WHERE to_char((now() AT TIME ZONE 'Europe/Warsaw')::date + n, 'YYYY-MM-DD') = $2::text) \
  FROM (SELECT 1) one LEFT JOIN shipping.order_presents p ON p.order_id = $1";

type Held = (Option<String>, Option<String>, Option<bool>, bool, bool);

pub(crate) fn present_of(
    message: Option<String>,
    wished_day: Option<String>,
    hide_prices: Option<bool>,
) -> Option<Present> {
    message.zip(hide_prices).map(|(message, hide_prices)| Present {
        message,
        wished_day,
        hide_prices,
    })
}

fn day_refused() -> Error {
    refusal(
        Status::Invalid,
        PRESENT_DAY_REFUSED,
        &format!("the wished day is a day from tomorrow to {MAX_PRESENT_WISH_DAYS} days ahead, as YYYY-MM-DD"),
    )
}

/// The present as it is stored. Whether its day is near enough only the write tells. No refusal repeats the message.
pub(crate) fn checked_present(present: Present) -> Result<Present, Error> {
    let message = present.message.replace("\r\n", "\n").trim().to_owned();
    let refused = |c: char| (c.is_control() && c != '\n' && c != '\t') || invisiblechars::is_invisible(c);
    if message.chars().count() > MAX_PRESENT_MESSAGE_CHARS || message.chars().any(refused) {
        return Err(refusal(
            Status::Invalid,
            PRESENT_MESSAGE_REFUSED,
            &format!("the message has at most {MAX_PRESENT_MESSAGE_CHARS} characters and no control or invisible ones"),
        ));
    }
    let wished_day = present.wished_day.filter(|day| !day.trim().is_empty());
    let written = |day: &String| day.len() == 10 && day.bytes().all(|b| b.is_ascii_digit() || b == b'-');
    if !wished_day.as_ref().is_none_or(written) {
        return Err(day_refused());
    }
    Ok(Present {
        message,
        wished_day,
        hide_prices: present.hide_prices,
    })
}

/// What a write of the address does to the order's present.
pub(crate) struct Kept {
    /// `now` is not what is stored.
    pub(crate) changed: bool,
    pub(crate) now: Option<Present>,
}

/// Decides about the `wanted` present under the lock on the order's row in `shipments`. `first` is the write of the
/// first address, which takes any; a `paid` order and one handed to the ERP refuse another.
pub(crate) async fn keep_present(
    conn: &mut PgConnection,
    order_id: &str,
    first: bool,
    paid: bool,
    wanted: Option<Present>,
) -> Result<Kept, Error> {
    if first && wanted.as_ref().is_none_or(Present::is_empty) {
        return Ok(Kept {
            changed: false,
            now: None,
        });
    }
    let day = wanted.as_ref().and_then(|w| w.wished_day.as_deref());
    let (message, held_day, hide_prices, handed, near): Held = sqlx::query_as(HELD_SQL)
        .bind(order_id)
        .bind(day)
        .bind(MAX_PRESENT_WISH_DAYS)
        .fetch_one(conn)
        .await
        .map_err(internal)?;
    let held = present_of(message, held_day.clone(), hide_prices);
    let now = match wanted {
        None => held.clone(),
        Some(wanted) => (!wanted.is_empty()).then_some(wanted),
    };
    if now == held {
        return Ok(Kept { changed: false, now });
    }
    if !first && (paid || handed) {
        return Err(refusal(
            Status::Conflict,
            PRESENT_FIXED,
            "the present of this order can no longer be changed",
        ));
    }
    match now.as_ref().and_then(|p| p.wished_day.as_ref()) {
        Some(day) if !near && held_day.as_ref() != Some(day) => Err(day_refused()),
        _ => Ok(Kept { changed: true, now }),
    }
}
