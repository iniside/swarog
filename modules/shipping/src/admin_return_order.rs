//! What store has of the order behind a return: the extras of its lines, and how much of it was given back.

use std::time::Duration;

use storeapi::Order;

use super::returns::ReturnRow;
use super::*;
use crate::return_extras::extras_of_piece;

/// How long a form or a panel waits for store before it is shown without what store has.
const READ_TIMEOUT: Duration = Duration::from_secs(1);
const _: () = assert!(READ_TIMEOUT.as_millis() < controlplane::DEFAULT_PANEL_DEADLINE_MS as u128);

pub(super) const EXTRAS_UNREAD: &str =
    "Store did not tell about the order now, so extras such as an engraving are not shown here.";
pub(super) const EXTRA_TEXTS_GONE: &str =
    "The customer's account was deleted, so the texts of the extras are not shown.";

const RETURNED_SQL: &str = "\
SELECT COALESCE(sum(shipping.given_back(r.id)), 0)::bigint FROM shipping.returns r WHERE r.order_id = $1";

/// The extras of the line `index` of the order, each with the customer's text unless the account is deleted.
pub(super) fn extras_of(order: &Order, r: &ReturnRow, index: i32) -> Vec<String> {
    order
        .lines
        .iter()
        .find(|l| i64::from(l.index) == i64::from(index))
        .map_or(Vec::new(), |l| extras_of_piece(l, !r.user_gone))
}

impl ShippingAdmin {
    /// The order of a return as store has it now; `None` when store does not tell in time.
    pub(super) async fn order_behind(&self, r: &ReturnRow) -> Option<Order> {
        let read = self.svc.order_in_store(r.order_id.clone());
        tokio::time::timeout(READ_TIMEOUT, read).await.ok()?.ok()?
    }

    /// What was given back of the order by refunds that belong to none of its returns.
    pub(super) async fn given_back_outside(&self, order: &Order) -> Result<i64, Error> {
        let Some(all) = order.refunded_in_parts.filter(|n| *n > 0) else {
            return Ok(0);
        };
        let returned: i64 = sqlx::query_scalar(RETURNED_SQL)
            .bind(&order.id)
            .fetch_one(&self.svc.pool)
            .await
            .map_err(internal)?;
        Ok((all - returned).max(0))
    }
}

#[cfg(test)]
#[path = "admin_return_order_tests.rs"]
mod tests;
