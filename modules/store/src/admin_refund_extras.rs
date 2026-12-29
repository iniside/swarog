//! The part for extras in the refund of an amount, and that refund on an order that has no partial refund yet.

use sqlx::types::Json;

use controlplane::decode_money;

use super::orders::{sold_extras_json, SoldExtra};
use super::refunds::{shortened, typed_units};
use super::*;

pub(crate) const REFUND_ORDER_AMOUNT: &str = "refund-order-amount";
pub(crate) const FIELD_EXTRAS: &str = "extras";

const EXTRAS_SQL: &str = concat!(
    "SELECT (SELECT f.extras_left FROM store.left_of_lines(o.id) f)::bigint, ",
    sold_extras_json!(),
    " FROM store.orders o WHERE o.id = $1"
);

/// The extras of an order that cost something.
pub(super) struct RefundableExtras {
    sold: Vec<SoldExtra>,
    left: i64,
}

impl RefundableExtras {
    pub(super) fn field(&self, currency: &str) -> Field {
        Field {
            kind: FieldKind::Money(vec![currency.to_string()]),
            help: Some(format!(
                "The part of the amount that is for extras, 0 when it is for the goods or the delivery only. At most {}.",
                money(self.left, currency)
            )),
            ..string_field(FIELD_EXTRAS, "Of it for extras")
        }
    }

    /// Shown and never posted back: a text of a customer stays out of the input of an action.
    pub(super) fn note(&self, currency: &str) -> String {
        let sold: Vec<String> = self.sold.iter().map(|e| e.cell(currency).value).collect();
        shortened(format!(" Extras of the order: {}.", sold.join("; ")))
    }

    /// The part of `amount` for extras as typed, or what is wrong with it.
    pub(super) fn typed(&self, input: &BTreeMap<String, String>, amount: i64, currency: &str) -> Result<i64, String> {
        let typed = decode_money(input.get(FIELD_EXTRAS).map_or("", String::as_str)).ok();
        let typed = typed.filter(|(_, of)| of == currency);
        let extras = typed.and_then(|(units, _)| typed_units(&units));
        let extras = extras.ok_or("Enter the part for extras, 0 when there is none, with at most two decimals")?;
        if extras > amount {
            return Err("The part for extras is above the amount".to_string());
        }
        Ok(extras)
    }
}

impl StoreAdmin {
    /// `None` for an order whose extras were all free, or that has none.
    pub(super) async fn refundable_extras(&self, order_id: &str) -> Result<Option<RefundableExtras>, Error> {
        let row: Option<(i64, Option<Json<Vec<SoldExtra>>>)> = sqlx::query_as(EXTRAS_SQL)
            .bind(order_id)
            .fetch_optional(&self.svc.pool)
            .await
            .map_err(internal)?;
        let extras = row.and_then(|(left, sold)| Some(RefundableExtras { left, sold: sold?.0 }));
        Ok(extras.filter(|e| e.sold.iter().any(|x| x.price > 0)))
    }
}

#[cfg(test)]
#[path = "admin_refund_extras_tests.rs"]
mod tests;
