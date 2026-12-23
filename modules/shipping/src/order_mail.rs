//! The jobs that write to an order's customer: one per order and kind, queued in the transaction of the change
//! they tell about and never by a remote call. Without the shop's address none is queued.

use opsapi::Error;
use sqlx::PgConnection;
use url::Url;

use crate::service::{env_text, internal, Service};

/// The shop's public address, which the links in the mails start with.
pub(crate) const SHOP_BASE_URL_ENV: &str = "SHIPPING_SHOP_BASE_URL";
const MAILS_PER_HOUR_ENV: &str = "SHIPPING_SHOP_MAILS_PER_HOUR";
/// As many as accounts sends of its verification mails: the buyer types the email, and nobody has verified it.
pub(crate) const DEFAULT_MAILS_PER_HOUR: i32 = 100;
/// A link in a mail stays well inside a mail's own limits.
const MAX_BASE_URL_BYTES: usize = 1024;

const QUEUE_SQL: &str = "\
INSERT INTO shipping.order_mail_jobs (order_id, kind, user_id) \
SELECT $1, $2, u.user_id \
  FROM (SELECT COALESCE($3::text, (SELECT s.user_id FROM shipping.shipments s WHERE s.order_id = $1)) AS user_id) u \
 WHERE u.user_id IS NOT NULL \
ON CONFLICT (order_id, kind) DO NOTHING";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MailKind {
    Paid,
    Shipped,
    Delivered,
    Refunded,
}

impl MailKind {
    pub(crate) fn text(self) -> &'static str {
        match self {
            MailKind::Paid => "paid",
            MailKind::Shipped => "shipped",
            MailKind::Delivered => "delivered",
            MailKind::Refunded => "refunded",
        }
    }

    pub(crate) fn parse(text: &str) -> Result<MailKind, Error> {
        [
            MailKind::Paid,
            MailKind::Shipped,
            MailKind::Delivered,
            MailKind::Refunded,
        ]
        .into_iter()
        .find(|kind| kind.text() == text)
        .ok_or_else(|| internal(format!("unknown order mail {text:?}")))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, sqlx::FromRow)]
pub(crate) struct ClaimedMail {
    pub(crate) order_id: String,
    pub(crate) kind: String,
    pub(crate) user_id: String,
    pub(crate) attempts: i32,
    pub(crate) generation: i32,
}

/// What turns the mails about orders and returns on: the shop the links lead to and how many of them the whole
/// deployment sends in an hour.
#[derive(Clone, Debug)]
pub(crate) struct OrderMail {
    pub(crate) shop: Url,
    pub(crate) per_hour: i32,
}

impl OrderMail {
    /// `None` when the shop's address is unset or blank; an error when either setting is malformed.
    pub(crate) fn from_env() -> anyhow::Result<Option<OrderMail>> {
        let per_hour = parse_mails_per_hour(&env_text(MAILS_PER_HOUR_ENV)?)?;
        let shop = parse_shop_base_url(&env_text(SHOP_BASE_URL_ENV)?)?;
        Ok(shop.map(|shop| OrderMail { shop, per_hour }))
    }
}

pub(crate) fn parse_mails_per_hour(raw: &str) -> anyhow::Result<i32> {
    match raw.trim() {
        "" => Ok(DEFAULT_MAILS_PER_HOUR),
        raw => raw.parse().ok().filter(|n| *n > 0).ok_or_else(|| {
            anyhow::anyhow!(
                "invalid {MAILS_PER_HOUR_ENV} {raw:?}: must be a whole number from 1 to {}",
                i32::MAX
            )
        }),
    }
}

pub(crate) fn parse_shop_base_url(raw: &str) -> anyhow::Result<Option<Url>> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    let url = Url::parse(raw).ok().filter(|u| {
        matches!(u.scheme(), "http" | "https")
            && u.username().is_empty()
            && u.password().is_none()
            && u.query().is_none()
            && u.fragment().is_none()
            && raw.len() <= MAX_BASE_URL_BYTES
    });
    url.map(Some).ok_or_else(|| {
        anyhow::anyhow!(
            "invalid {SHOP_BASE_URL_ENV}: must be an absolute http or https URL such as https://shop.example/, \
             with no user, query or fragment and at most {MAX_BASE_URL_BYTES} bytes"
        )
    })
}

impl Service {
    /// Queues the mail of `kind` once per order. Without a `user_id` it is that of the shipment, and an order
    /// with no shipment gets no job.
    pub(crate) async fn queue_order_mail(
        &self,
        conn: &mut PgConnection,
        order_id: &str,
        user_id: Option<&str>,
        kind: MailKind,
    ) -> Result<(), sqlx::Error> {
        if self.order_mail.get().is_none() {
            return Ok(());
        }
        sqlx::query(QUEUE_SQL)
            .bind(order_id)
            .bind(kind.text())
            .bind(user_id)
            .execute(conn)
            .await?;
        Ok(())
    }
}
