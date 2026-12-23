//! When the mail of an order goes out and what it is written from.

use async_trait::async_trait;
use opsapi::Error;
use sqlx::PgConnection;
use storeapi::Order;
use url::Url;

use crate::mail_job::{claim_sql, record_sql, Composed, Lease, MailJob, Outcome, PgQuery};
use crate::order_mail::{ClaimedMail, MailKind};
use crate::order_mail_text::order_mail;
use crate::service::internal;

const RECIPIENT_SQL: &str = "\
SELECT e.email, l.language, s.tracking \
  FROM shipping.shipments s \
  JOIN shipping.order_emails e ON e.order_id = s.order_id \
  LEFT JOIN shipping.order_languages l ON l.order_id = s.order_id \
 WHERE s.order_id = $1";

/// Why the mail of `kind` does not go out for `order` as store has it now; `None` when it is true.
pub(crate) fn withheld(kind: MailKind, order: &Order) -> Option<Outcome> {
    if order.paid_at.is_none() {
        return Some(Outcome::Waits("the order is not paid"));
    }
    let returned = order.refunded_at.is_some() || order.charged_back_at.is_some();
    match kind {
        MailKind::Refunded if order.refunded_at.is_none() => Some(Outcome::Waits("the order is not refunded")),
        MailKind::Refunded => None,
        MailKind::Paid | MailKind::Shipped | MailKind::Delivered if returned => {
            Some(Outcome::Closed("the payment was returned"))
        }
        MailKind::Paid if order.refund_requested_at.is_some() => Some(Outcome::Waits("a refund is in progress")),
        MailKind::Paid | MailKind::Shipped | MailKind::Delivered => None,
    }
}

#[async_trait]
impl MailJob for ClaimedMail {
    const CLAIM_SQL: &'static str = claim_sql!(
        "shipping.order_mail_jobs",
        "order_id, kind",
        "FROM due WHERE j.order_id = due.order_id AND j.kind = due.kind",
        "j.order_id, j.kind, j.user_id, j.attempts, j.generation"
    );
    const RECORD_SQL: &'static str = record_sql!("shipping.order_mail_jobs", "order_id = $5 AND kind = $6");

    fn lease(&self) -> Lease<'_> {
        Lease {
            order_id: &self.order_id,
            user_id: &self.user_id,
            attempts: self.attempts,
            generation: self.generation,
        }
    }

    fn bind_key(&self, query: PgQuery) -> PgQuery {
        query.bind(&self.order_id).bind(&self.kind)
    }

    fn label(&self) -> String {
        format!("order-{}", self.kind)
    }

    fn idempotency_key(&self) -> String {
        format!("shipping-order-{}-{}", self.kind, self.order_id)
    }

    fn withheld(&self, order: &Order) -> Result<Option<Outcome>, Error> {
        Ok(withheld(MailKind::parse(&self.kind)?, order))
    }

    async fn compose(&self, conn: &mut PgConnection, shop: &Url, order: &Order) -> Result<Composed, Error> {
        let kind = MailKind::parse(&self.kind)?;
        let recipient: Option<(String, Option<String>, String)> = sqlx::query_as(RECIPIENT_SQL)
            .bind(&self.order_id)
            .fetch_optional(conn)
            .await
            .map_err(internal)?;
        Ok(match recipient {
            Some((to, language, tracking)) => Composed::Mail {
                to,
                mail: order_mail(kind, shop, language.as_deref(), order, &tracking),
            },
            None => Composed::Held(Outcome::Waits("the order has no email")),
        })
    }
}
