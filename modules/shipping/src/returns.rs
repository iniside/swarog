//! The customer's side of returns: ask, withdraw and read. What was bought comes from `storeapi::Orders`; the rest
//! is decided in `shipping.ask_return` under the user's and the order's lock.

use std::collections::BTreeSet;

use opsapi::{Error, Identity};
use serde::de::DeserializeOwned;
use shippingapi::{
    OrderReturn, OrderReturns, ReturnPieces, ReturnReason, ReturnRequest, ReturnState, MAX_RETURNS_PER_DAY,
    MAX_RETURN_LINES, MAX_RETURN_NOTE_BYTES,
};
use sqlx::PgConnection;
use storeapi::{Order, OrderLine, OrderState};

use crate::return_extras::{check_reason, paid_for_piece};
use crate::service::{caller, env_text, internal, is_uuid_text, Service};

pub(crate) const RETURN_DAYS_ENV: &str = "SHIPPING_RETURN_DAYS";
pub(crate) const DEFAULT_RETURN_DAYS: i32 = 30;
const MAX_RETURN_DAYS: i32 = 365;

const MY_RETURNS_SQL: &str = "\
SELECT d.last_day::text, \
       COALESCE(f.refunded_at IS NULL AND (now() AT TIME ZONE 'UTC')::date <= d.last_day \
                AND NOT shipping.has_open_return(s.order_id), false), \
       (SELECT COALESCE(jsonb_agg(jsonb_build_object('index', h.line_index, 'quantity', h.quantity) \
                                  ORDER BY h.line_index), '[]')::text FROM shipping.held_pieces(s.order_id) h), \
       (SELECT COALESCE(jsonb_agg(shipping.return_doc(r.id) ORDER BY r.created_at DESC, r.id), '[]')::text \
          FROM shipping.returns r WHERE r.order_id = s.order_id) \
  FROM shipping.shipments s \
 CROSS JOIN LATERAL (SELECT shipping.return_last_day(s.order_id, $3) AS last_day) d \
  LEFT JOIN shipping.order_facts f ON f.order_id = s.order_id \
 WHERE s.order_id = $1 AND s.user_id = $2 \
   AND NOT EXISTS (SELECT 1 FROM shipping.purged_users u WHERE u.user_id = $2)";

const ASK_SQL: &str =
    "SELECT outcome, doc FROM shipping.ask_return($1, $2, $14, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)";

const STOP_SQL: &str = "SELECT shipping.stop_open_returns($1, $2)";

/// How many days after the delivery a customer can ask for a return.
pub(crate) fn return_days_from_env() -> anyhow::Result<i32> {
    parse_return_days(&env_text(RETURN_DAYS_ENV)?)
}

pub(crate) fn parse_return_days(raw: &str) -> anyhow::Result<i32> {
    match raw.trim() {
        "" => Ok(DEFAULT_RETURN_DAYS),
        raw => raw
            .parse()
            .ok()
            .filter(|n| (1..=MAX_RETURN_DAYS).contains(n))
            .ok_or_else(|| {
                anyhow::anyhow!("invalid {RETURN_DAYS_ENV} {raw:?}: must be a whole number from 1 to {MAX_RETURN_DAYS}")
            }),
    }
}

pub(crate) fn reason_text(reason: ReturnReason) -> &'static str {
    match reason {
        ReturnReason::ChangedMind => "changed_mind",
        ReturnReason::TooSmall => "too_small",
        ReturnReason::TooLarge => "too_large",
        ReturnReason::NotAsDescribed => "not_as_described",
        ReturnReason::Damaged => "damaged",
        ReturnReason::WrongItem => "wrong_item",
        ReturnReason::Other => "other",
    }
}

pub(crate) fn check_lines(lines: &[ReturnPieces]) -> Result<(), Error> {
    if lines.is_empty() || lines.len() > MAX_RETURN_LINES {
        return Err(Error::invalid(format!(
            "a return names 1 to {MAX_RETURN_LINES} lines of the order"
        )));
    }
    if lines.iter().any(|l| l.quantity < 1) {
        return Err(Error::invalid("a returned quantity must be at least 1"));
    }
    let named: BTreeSet<u32> = lines.iter().map(|l| l.index).collect();
    if named.len() != lines.len() {
        return Err(Error::invalid("a return names each line of the order once"));
    }
    Ok(())
}

pub(crate) fn checked_note(note: Option<&str>) -> Result<Option<&str>, Error> {
    checked_text("note", MAX_RETURN_NOTE_BYTES, note)
}

/// A text of a return as it is stored; `None` for an absent or blank one.
pub(crate) fn checked_text<'a>(what: &str, cap: usize, text: Option<&'a str>) -> Result<Option<&'a str>, Error> {
    let Some(text) = text.map(str::trim).filter(|t| !t.is_empty()) else {
        return Ok(None);
    };
    if text.len() > cap {
        return Err(Error::invalid(format!("{what} must be at most {cap} bytes")));
    }
    let refused = |c: char| (c.is_control() && c != '\n' && c != '\t') || invisiblechars::is_invisible(c);
    if text.chars().any(refused) {
        return Err(Error::invalid(format!(
            "{what} must not contain control or invisible characters other than newlines and tabs"
        )));
    }
    Ok(Some(text))
}

/// Refuses an order whose payment there is nothing left of. `refunded_at` in `order_facts` follows it by an event.
pub(crate) fn check_payment(order: &Order) -> Result<(), Error> {
    match order.state {
        OrderState::Pending | OrderState::Cancelled => return Err(Error::conflict("the order is not paid")),
        OrderState::Refunded | OrderState::Chargeback => return Err(given_back()),
        OrderState::Paid | OrderState::Fulfilled => {}
    }
    if order.refund_requested_at.is_some() {
        return Err(Error::conflict("the whole order is being refunded"));
    }
    if order.refunded_in_parts.is_some_and(|sum| sum >= order.total) {
        return Err(given_back());
    }
    Ok(())
}

pub(crate) fn customer_deleted() -> Error {
    Error::conflict("the customer's account was deleted")
}

fn given_back() -> Error {
    Error::conflict("the payment for this order was given back")
}

pub(crate) fn no_such_order() -> Error {
    Error::not_found("no such order")
}

pub(crate) fn decode<T: DeserializeOwned>(doc: &str) -> Result<T, Error> {
    serde_json::from_str(doc).map_err(internal)
}

impl Service {
    /// An order as store has it now. No error of store is an answer about the order.
    pub(crate) async fn order_in_store(&self, order_id: String) -> Result<Option<Order>, Error> {
        self.orders()?.find_order(order_id).await.map_err(|e| {
            tracing::warn!(error = %e.msg, "shipping: store did not answer about the order of a return");
            Error::unavailable("the order cannot be checked now, try again")
        })
    }

    pub(crate) async fn ask_return(
        &self,
        identity: Identity,
        order_id: String,
        request: ReturnRequest,
    ) -> Result<OrderReturn, Error> {
        let user = caller(&identity, "ask for a return")?;
        check_lines(&request.lines)?;
        let note = checked_note(request.note.as_deref())?;
        if !is_uuid_text(&order_id) {
            return Err(no_such_order());
        }
        let order = self
            .order_in_store(order_id)
            .await?
            .filter(|o| o.user_id == user)
            .ok_or_else(no_such_order)?;
        let mut conn = self.pool.acquire().await.map_err(internal)?;
        self.open_return(&mut conn, &order, &request, note, None).await
    }

    /// Opens a return of an order that store answered, with lines and a note already checked. An `operator` opens
    /// it for the customer: the last day, the daily limit and the reasons a line comes back for do not hold them.
    pub(crate) async fn open_return(
        &self,
        conn: &mut PgConnection,
        order: &Order,
        request: &ReturnRequest,
        note: Option<&str>,
        operator: Option<&str>,
    ) -> Result<OrderReturn, Error> {
        check_payment(order)?;
        let lines = &request.lines;
        let bought: Vec<&OrderLine> = lines
            .iter()
            .map(|l| order.lines.iter().find(|b| b.index == l.index))
            .collect::<Option<_>>()
            .ok_or_else(|| Error::invalid("the order has no such line"))?;
        if operator.is_none() {
            check_reason(request.reason, &bought)?;
        }
        let index: Vec<i32> = lines
            .iter()
            .map(|l| i32::try_from(l.index))
            .collect::<Result<_, _>>()
            .map_err(internal)?;
        let (outcome, doc): (String, Option<String>) = sqlx::query_as(ASK_SQL)
            .bind(&order.user_id)
            .bind(&order.id)
            .bind(self.return_days)
            .bind(MAX_RETURNS_PER_DAY)
            .bind(reason_text(request.reason))
            .bind(note)
            .bind(&order.currency)
            .bind(order.delivery.as_ref().map_or(0, |d| d.price))
            .bind(index)
            .bind(lines.iter().map(|l| l.quantity).collect::<Vec<_>>())
            .bind(bought.iter().map(|b| b.quantity).collect::<Vec<_>>())
            .bind(bought.iter().map(|b| paid_for_piece(b)).collect::<Vec<_>>())
            .bind(bought.iter().map(|b| b.title.as_str()).collect::<Vec<_>>())
            .bind(operator)
            .fetch_one(conn)
            .await
            .map_err(internal)?;
        match (outcome.as_str(), doc) {
            ("opened", Some(doc)) => decode(&doc),
            ("no_order", _) if operator.is_some() => Err(customer_deleted()),
            ("no_order", _) => Err(no_such_order()),
            ("not_delivered", _) => Err(Error::conflict("the order is not delivered")),
            ("refunded", _) => Err(given_back()),
            ("late", _) => Err(Error::conflict("the last day to ask for a return has passed")),
            ("open", _) => Err(Error::conflict("the order has an open return")),
            ("daily", _) => Err(Error::conflict(format!(
                "a return can be asked for {MAX_RETURNS_PER_DAY} times in 24 hours, try again later"
            ))),
            ("pieces", _) => Err(Error::conflict("more pieces than are left to return")),
            (other, _) => Err(internal(format!("unknown answer to a return {other:?}"))),
        }
    }

    pub(crate) async fn withdraw_return(&self, identity: Identity, return_id: String) -> Result<OrderReturn, Error> {
        let user = caller(&identity, "withdraw a return")?;
        let missing = || Error::not_found("no such return");
        if !is_uuid_text(&return_id) {
            return Err(missing());
        }
        let doc: Option<String> = sqlx::query_scalar("SELECT shipping.withdraw_return($1, $2)")
            .bind(&user)
            .bind(&return_id)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        let found: OrderReturn = decode(&doc.ok_or_else(missing)?)?;
        if found.state != ReturnState::Withdrawn {
            return Err(Error::conflict("the return can no longer be withdrawn"));
        }
        Ok(found)
    }

    pub(crate) async fn my_returns(&self, identity: Identity, order_id: String) -> Result<OrderReturns, Error> {
        let user = caller(&identity, "read my returns")?;
        let missing = || Error::not_found("no shipment for this order");
        if !is_uuid_text(&order_id) {
            return Err(missing());
        }
        let row: Option<(Option<String>, bool, String, String)> = sqlx::query_as(MY_RETURNS_SQL)
            .bind(&order_id)
            .bind(&user)
            .bind(self.return_days)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        let (last_day, can_ask, held, returns) = row.ok_or_else(missing)?;
        Ok(OrderReturns {
            last_day,
            can_ask,
            held: decode(&held)?,
            returns: decode(&returns)?,
        })
    }
}

/// Stops the open returns, once the whole payment was given back. The caller holds
/// the order's row in `order_facts`, so no return opens beside it.
pub(crate) async fn stop_open_returns(
    conn: &mut PgConnection,
    order_id: &str,
    reason: storeevents::RefundReason,
) -> Result<(), sqlx::Error> {
    let cause = match reason {
        storeevents::RefundReason::Refund => "refund",
        storeevents::RefundReason::Chargeback => "chargeback",
    };
    sqlx::query(STOP_SQL).bind(order_id).bind(cause).execute(conn).await?;
    Ok(())
}
