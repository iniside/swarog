//! The jobs that write to an order's customer: one per order and kind, queued in the transaction of the change
//! they tell about and never by a remote call. Without the shop's address none is queued.

use opsapi::Error;
use sqlx::PgConnection;
use url::Url;

use crate::fulfil::JOB_LEASE;
use crate::service::{internal, Service};

/// The shop's public address, which the links in the mails start with.
pub(crate) const SHOP_BASE_URL_ENV: &str = "SHIPPING_SHOP_BASE_URL";
/// A link in a mail stays well inside a mail's own limits.
const MAX_BASE_URL_BYTES: usize = 1024;

const QUEUE_SQL: &str = "\
INSERT INTO shipping.order_mail_jobs (order_id, kind, user_id) \
SELECT $1, $2, u.user_id \
  FROM (SELECT COALESCE($3::text, (SELECT s.user_id FROM shipping.shipments s WHERE s.order_id = $1)) AS user_id) u \
 WHERE u.user_id IS NOT NULL \
ON CONFLICT (order_id, kind) DO NOTHING";

const CLAIM_SQL: &str = "\
WITH due AS ( \
  SELECT order_id, kind FROM shipping.order_mail_jobs WHERE state = 'pending' AND next_attempt_at <= now() \
   ORDER BY next_attempt_at LIMIT 1 FOR UPDATE SKIP LOCKED \
) \
UPDATE shipping.order_mail_jobs j SET attempts = j.attempts + 1, generation = j.generation + 1, \
       next_attempt_at = now() + make_interval(secs => $1), updated_at = now() \
  FROM due WHERE j.order_id = due.order_id AND j.kind = due.kind \
RETURNING j.order_id, j.kind, j.user_id, j.attempts, j.generation";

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
}

/// A job under a lease. The lease is over when `generation` in the table is no longer this one.
#[cfg_attr(not(test), expect(dead_code, reason = "no worker leases these jobs yet"))]
#[derive(Clone, Debug, PartialEq, Eq, sqlx::FromRow)]
pub(crate) struct ClaimedMail {
    pub(crate) order_id: String,
    pub(crate) kind: String,
    pub(crate) user_id: String,
    pub(crate) attempts: i32,
    pub(crate) generation: i32,
}

/// The setting, `None` when it is unset or blank.
pub(crate) fn shop_base_url() -> anyhow::Result<Option<Url>> {
    match std::env::var(SHOP_BASE_URL_ENV) {
        Ok(raw) => parse_shop_base_url(&raw),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => anyhow::bail!("invalid {SHOP_BASE_URL_ENV}: not UTF-8"),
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
        if self.order_mail_shop.get().is_none() {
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

    /// Leases the job that is due the longest.
    #[cfg_attr(not(test), expect(dead_code, reason = "no worker leases these jobs yet"))]
    pub(crate) async fn claim_order_mail(&self) -> Result<Option<ClaimedMail>, Error> {
        sqlx::query_as(CLAIM_SQL)
            .bind(JOB_LEASE.as_secs_f64())
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)
    }
}
