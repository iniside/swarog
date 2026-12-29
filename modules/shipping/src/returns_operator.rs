//! The operator's side of returns: the moves of a return, and opening one for a customer.

use opsapi::Error;
use shippingapi::{OrderReturn, ReturnPieces, ReturnRequest};
use storeapi::OrderLine;

use crate::return_extras::{paid_for_piece, told_to_operator};
use crate::return_mail::ReturnMailKind;
use crate::returns::{check_lines, check_payment, checked_note, customer_deleted, decode, no_such_order};
use crate::service::{internal, is_uuid_text, lock_user, Service};

/// Byte cap on what an operator writes to the customer with a move, trimmed.
pub(crate) const MAX_RETURN_TEXT_BYTES: usize = 2000;

const MOVE_SQL: &str = "SELECT outcome, now_changes, user_gone FROM shipping.move_return($1, $2, $3, $4, $5, $6, $7)";

const HELD_SQL: &str = "\
SELECT (SELECT count(*) FROM shipping.returns r WHERE r.order_id = $1), \
       (SELECT COALESCE(jsonb_agg(jsonb_build_object('index', h.line_index, 'quantity', h.quantity)), '[]')::text \
          FROM shipping.held_pieces($1) h)";

const OPENABLE_SQL: &str = "\
SELECT shipping.has_open_return(s.order_id), shipping.return_last_day(s.order_id, $2)::text, \
       EXISTS (SELECT 1 FROM shipping.purged_users u WHERE u.user_id = s.user_id), \
       (SELECT count(*) FROM shipping.returns r WHERE r.order_id = s.order_id), \
       (SELECT COALESCE(jsonb_agg(jsonb_build_object('index', h.line_index, 'quantity', h.quantity)), '[]')::text \
          FROM shipping.held_pieces(s.order_id) h) \
  FROM shipping.shipments s WHERE s.order_id = $1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReturnMove {
    Accept,
    Reject,
    Receive,
    Close,
}

impl ReturnMove {
    pub(crate) const ALL: [ReturnMove; 4] = [
        ReturnMove::Accept,
        ReturnMove::Receive,
        ReturnMove::Reject,
        ReturnMove::Close,
    ];

    pub(crate) fn takes(self, state: &str) -> bool {
        match self {
            ReturnMove::Accept | ReturnMove::Reject => state == "requested",
            ReturnMove::Receive => state == "accepted",
            ReturnMove::Close => matches!(state, "accepted" | "received"),
        }
    }

    pub(crate) fn to(self) -> &'static str {
        match self {
            ReturnMove::Accept => "accepted",
            ReturnMove::Reject => "rejected",
            ReturnMove::Receive => "received",
            ReturnMove::Close => "closed",
        }
    }

    pub(crate) fn needs_text(self) -> bool {
        self != ReturnMove::Receive
    }
}

/// A return as the operator saw it.
pub(crate) struct SeenReturn<'a> {
    pub(crate) id: &'a str,
    pub(crate) state: &'a str,
    pub(crate) changes: i32,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Moved {
    /// `user_gone` means that the user was deleted, so no text was kept.
    Done { user_gone: bool },
    /// The return changed since the operator saw it.
    Stale { changes: i32 },
    /// The whole payment was given back, so the return is stopped.
    Stopped,
}

impl Moved {
    /// Reads the outcome of `shipping.move_return`.
    pub(crate) fn parse(outcome: &str, changes: Option<i32>, user_gone: Option<bool>) -> Result<Moved, Error> {
        match (outcome, changes, user_gone) {
            ("moved", _, Some(user_gone)) => Ok(Moved::Done { user_gone }),
            ("stale", Some(changes), _) => Ok(Moved::Stale { changes }),
            ("stopped", ..) => Ok(Moved::Stopped),
            ("text", ..) => Err(Error::invalid("this move needs a text for the customer")),
            ("missing", ..) => Err(Error::not_found("no such return")),
            (other, ..) => Err(internal(format!("unknown answer to a move of a return {other:?}"))),
        }
    }
}

/// A line of an order with the pieces that a new return can take.
pub(crate) struct FreeLine {
    pub(crate) index: u32,
    pub(crate) title: String,
    pub(crate) bought: i64,
    pub(crate) free: i64,
    /// What was paid for one piece with its extras, in minor units of the order's currency.
    pub(crate) paid: i64,
    /// The extras as [`told_to_operator`] writes them.
    pub(crate) extras: String,
}

/// A delivered order that a return can be opened for.
pub(crate) struct Openable {
    pub(crate) lines: Vec<FreeLine>,
    pub(crate) last_day: String,
    /// How many returns the order has had.
    pub(crate) returns: i64,
    pub(crate) currency: String,
}

/// The pieces of a line of an order that no return holds.
fn free_pieces(line: &OrderLine, held: &[ReturnPieces]) -> i64 {
    let held = held.iter().find(|h| h.index == line.index).map_or(0, |h| h.quantity);
    (line.quantity - held).max(0)
}

#[derive(Debug)]
pub(crate) enum Opened {
    Done(OrderReturn),
    /// The order has another number of returns than the operator saw.
    Stale {
        returns: i64,
    },
    /// Fewer pieces of a line are free than were asked for.
    Short {
        index: u32,
        free: i64,
    },
}

impl Service {
    pub(crate) async fn openable(&self, order_id: &str) -> Result<Openable, Error> {
        if !is_uuid_text(order_id) {
            return Err(no_such_order());
        }
        let row: Option<(bool, Option<String>, bool, i64, String)> = sqlx::query_as(OPENABLE_SQL)
            .bind(order_id)
            .bind(self.return_days)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        let (open, last_day, user_gone, returns, held) = row.ok_or_else(no_such_order)?;
        if user_gone {
            return Err(customer_deleted());
        }
        let last_day = last_day.ok_or_else(|| Error::conflict("the order is not delivered"))?;
        if open {
            return Err(Error::conflict("the order has an open return"));
        }
        let held: Vec<ReturnPieces> = decode(&held)?;
        let order = self
            .order_in_store(order_id.to_string())
            .await?
            .ok_or_else(no_such_order)?;
        check_payment(&order)?;
        let lines: Vec<FreeLine> = order
            .lines
            .into_iter()
            .map(|l| FreeLine {
                free: free_pieces(&l, &held),
                paid: paid_for_piece(&l),
                extras: told_to_operator(&l, &order.currency),
                index: l.index,
                title: l.title,
                bought: l.quantity,
            })
            .filter(|l| l.free > 0)
            .collect();
        if lines.is_empty() {
            return Err(Error::conflict("every piece of the order is already in a return"));
        }
        Ok(Openable {
            lines,
            last_day,
            returns,
            currency: order.currency,
        })
    }

    /// Opens a return for the customer of an order that had `seen` returns when the operator's form was opened, so
    /// a form sent again opens nothing, also after its return has ended.
    pub(crate) async fn open_for_customer(
        &self,
        order_id: &str,
        seen: i64,
        request: &ReturnRequest,
        operator: &str,
    ) -> Result<Opened, Error> {
        check_lines(&request.lines)?;
        let note = checked_note(request.note.as_deref())?;
        if !is_uuid_text(order_id) {
            return Err(no_such_order());
        }
        let order = self
            .order_in_store(order_id.to_string())
            .await?
            .ok_or_else(no_such_order)?;
        let mut tx = self.pool.begin().await.map_err(internal)?;
        // Every return of the order is opened under this lock.
        lock_user(&mut tx, &order.user_id).await.map_err(internal)?;
        let (returns, held): (i64, String) = sqlx::query_as(HELD_SQL)
            .bind(&order.id)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        if returns != seen {
            return Ok(Opened::Stale { returns });
        }
        check_payment(&order)?;
        let held: Vec<ReturnPieces> = decode(&held)?;
        for asked in &request.lines {
            let Some(line) = order.lines.iter().find(|l| l.index == asked.index) else {
                continue;
            };
            let free = free_pieces(line, &held);
            if asked.quantity > free {
                return Ok(Opened::Short {
                    index: line.index,
                    free,
                });
            }
        }
        let made = self.open_return(&mut tx, &order, request, note, Some(operator)).await?;
        tx.commit().await.map_err(internal)?;
        Ok(Opened::Done(made))
    }

    /// Makes one move of a return. `text` is what the customer reads, checked by `checked_text`.
    pub(crate) async fn move_return(
        &self,
        what: ReturnMove,
        seen: &SeenReturn<'_>,
        operator: &str,
        text: Option<&str>,
    ) -> Result<Moved, Error> {
        if !what.takes(seen.state) {
            return Err(Error::conflict(format!(
                "a return that is {} cannot become {}",
                seen.state,
                what.to()
            )));
        }
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let (outcome, changes, user_gone): (String, Option<i32>, Option<bool>) = sqlx::query_as(MOVE_SQL)
            .bind(seen.id)
            .bind(seen.changes)
            .bind(seen.state)
            .bind(what.to())
            .bind(operator)
            .bind(what.needs_text())
            .bind(text)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        let moved = Moved::parse(&outcome, changes, user_gone)?;
        if matches!(moved, Moved::Done { .. }) {
            if let Some(kind) = ReturnMailKind::of(what) {
                self.queue_return_mail(&mut tx, seen.id, kind).await.map_err(internal)?;
            } else if what == ReturnMove::Close {
                self.queue_closed_mail(&mut tx, seen.id).await.map_err(internal)?;
            }
        }
        tx.commit().await.map_err(internal)?;
        Ok(moved)
    }
}
