//! The mail that a paid order is short of stock, once per order: it tells of the customer's two choices, so it goes out
//! only while the shop would take one. Order mail's settings turn it on too.

use async_trait::async_trait;
use opsapi::Error;
use shippingapi::ShipmentStatus;
use sqlx::PgConnection;
use storeapi::{AttentionReason, Order, OrderState};
use url::Url;

use crate::mail_job::{claim_sql, record_sql, Composed, Lease, MailJob, Outcome, PgQuery};
use crate::service::{internal, lock_user, parse_status, Service};
use crate::short_mail_text::short_mail;

pub(crate) const ORDER_SHORT_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "shipping.order-short-of-stock.v1",
    start: bus::StartPosition::Genesis,
};

pub(crate) const SHORT_MAIL_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS shipping.short_mail_jobs (
	order_id        text        CONSTRAINT short_mail_jobs_pkey PRIMARY KEY,
	user_id         text        NOT NULL,
	state           text        NOT NULL DEFAULT 'pending' CHECK (state IN ('pending', 'sent', 'closed')),
	attempts        integer     NOT NULL DEFAULT 0,
	generation      integer     NOT NULL DEFAULT 0,
	next_attempt_at timestamptz NOT NULL DEFAULT now(),
	last_error      text,
	created_at      timestamptz NOT NULL DEFAULT now(),
	updated_at      timestamptz NOT NULL DEFAULT now()
);
"#;

const QUEUE_SQL: &str = "\
INSERT INTO shipping.short_mail_jobs (order_id, user_id) \
SELECT $1, $2 WHERE NOT EXISTS (SELECT 1 FROM shipping.purged_users u WHERE u.user_id = $2) \
ON CONFLICT (order_id) DO NOTHING";

const FACTS_SQL: &str = "\
SELECT s.status, e.email, l.language \
  FROM shipping.shipments s \
  LEFT JOIN shipping.order_emails e ON e.order_id = s.order_id \
  LEFT JOIN shipping.order_languages l ON l.order_id = s.order_id \
 WHERE s.order_id = $1";

#[derive(Clone, Debug, PartialEq, Eq, sqlx::FromRow)]
pub(crate) struct ClaimedShortMail {
    pub(crate) order_id: String,
    user_id: String,
    attempts: i32,
    generation: i32,
}

/// Why store would take no choice for `order`, or needs none; `None` while the customer still has both.
/// An older store does not send `open_stock_choices`. Its `refund_requested_at` does not tell of a refund that failed and
/// waits for the operator: `RefundFailed` does.
pub(crate) fn withheld(order: &Order) -> Option<Outcome> {
    let marked = |reason| order.attention.iter().any(|a| a.reason == reason);
    let reason = match order.state {
        OrderState::Refunded | OrderState::Chargeback => "the payment was returned",
        OrderState::Pending | OrderState::Fulfilled | OrderState::Cancelled => "the order is not waiting to be sent",
        OrderState::Paid if order.stock_choice.is_some() => "the customer has chosen",
        OrderState::Paid if order.open_stock_choices.as_ref().is_some_and(Vec::is_empty) => "no choice is open",
        OrderState::Paid if order.open_stock_choices.is_some() => return None,
        OrderState::Paid
            if order.refund_requested_at.is_some()
                || order.refunded_in_parts.is_some()
                || marked(AttentionReason::RefundFailed) =>
        {
            "a refund was asked for"
        }
        OrderState::Paid if !marked(AttentionReason::OutOfStock) => "the order is not short of stock",
        OrderState::Paid => return None,
    };
    Some(Outcome::Closed(reason))
}

#[async_trait]
impl MailJob for ClaimedShortMail {
    const CLAIM_SQL: &'static str = claim_sql!(
        "shipping.short_mail_jobs",
        "order_id",
        "FROM due WHERE j.order_id = due.order_id",
        "j.order_id, j.user_id, j.attempts, j.generation"
    );
    const RECORD_SQL: &'static str = record_sql!("shipping.short_mail_jobs", "order_id = $5");

    fn lease(&self) -> Lease<'_> {
        Lease {
            order_id: &self.order_id,
            user_id: &self.user_id,
            attempts: self.attempts,
            generation: self.generation,
        }
    }

    fn bind_key(&self, query: PgQuery) -> PgQuery {
        query.bind(&self.order_id)
    }

    fn label(&self) -> String {
        "order-short".into()
    }

    fn idempotency_key(&self) -> String {
        format!("shipping-order-short-{}", self.order_id)
    }

    fn withheld(&self, order: &Order) -> Result<Option<Outcome>, Error> {
        Ok(withheld(order))
    }

    async fn compose(&self, conn: &mut PgConnection, shop: &Url, order: &Order) -> Result<Composed, Error> {
        let facts: Option<(String, Option<String>, Option<String>)> = sqlx::query_as(FACTS_SQL)
            .bind(&self.order_id)
            .fetch_optional(conn)
            .await
            .map_err(internal)?;
        let Some((status, email, language)) = facts else {
            return Ok(Composed::Held(Outcome::Waits("the order has no email")));
        };
        match parse_status(&status)? {
            ShipmentStatus::Awaiting => {}
            ShipmentStatus::Shipped | ShipmentStatus::Delivered => {
                return Ok(Composed::Held(Outcome::Closed("the order was sent")))
            }
            ShipmentStatus::Cancelled => return Ok(Composed::Held(Outcome::Closed("the shipment was cancelled"))),
        }
        Ok(match email {
            Some(to) => Composed::Mail {
                to,
                mail: short_mail(shop, language.as_deref(), order),
            },
            None => Composed::Held(Outcome::Waits("the order has no email")),
        })
    }
}

impl Service {
    /// Queues the mail once per order, under the user's lock, so none is stored for a deleted user.
    pub(crate) async fn on_order_short(
        &self,
        conn: &mut PgConnection,
        e: &storeevents::OrderShortOfStock,
    ) -> Result<(), bus::Error> {
        if self.order_mail.get().is_none() {
            return Ok(());
        }
        lock_user(&mut *conn, &e.user_id).await.map_err(bus::Error::transport)?;
        sqlx::query(QUEUE_SQL)
            .bind(&e.order_id)
            .bind(&e.user_id)
            .execute(conn)
            .await
            .map_err(bus::Error::transport)?;
        Ok(())
    }
}
