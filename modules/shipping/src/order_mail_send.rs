//! Sends the queued order mails: reads the order from store, then, in one transaction under the user's lock, hands
//! the text to `mail` and closes the job. `attempts` of a job decides nothing, since it also counts the waits.

use std::sync::OnceLock;
use std::time::Duration;

use bus::AnyTx;
use mailevents::SendRequested;
use opsapi::Error;
use prometheus::IntCounter;
use storeapi::Order;

use crate::order_mail::{ClaimedMail, MailKind, OrderMail};
use crate::order_mail_text::order_mail;
use crate::service::{internal, lock_live_user, Service};

/// Well inside the lease of a job, so a hung store does not outlive it.
const READ_TIMEOUT: Duration = Duration::from_secs(10);
/// How long after its trigger a job waits for what may still come: the order's email, or the end of a refund.
const PATIENCE: Duration = Duration::from_secs(24 * 60 * 60);

const RECIPIENT_SQL: &str = "\
SELECT e.email, l.language, s.tracking \
  FROM shipping.shipments s \
  JOIN shipping.order_emails e ON e.order_id = s.order_id \
  LEFT JOIN shipping.order_languages l ON l.order_id = s.order_id \
 WHERE s.order_id = $1";

const SENT_SQL: &str = "\
UPDATE shipping.order_mail_jobs SET state = 'sent', last_error = NULL, updated_at = now() \
 WHERE order_id = $1 AND kind = $2 AND generation = $3 AND state = 'pending'";

/// The pause grows with the age of the job. `$5` is the age in seconds at which it is closed instead, NULL for never.
const PUT_OFF_SQL: &str = "\
UPDATE shipping.order_mail_jobs \
   SET state = CASE WHEN created_at <= now() - make_interval(secs => $5) THEN 'closed' ELSE state END, \
       last_error = $4, \
       next_attempt_at = now() + LEAST(GREATEST((now() - created_at) / 2, interval '5 seconds'), interval '15 minutes'), \
       updated_at = now() \
 WHERE order_id = $1 AND kind = $2 AND generation = $3 AND state = 'pending'";

/// Counts one mail of the deployment's hour that starts with its first mail; no row when `$1` are counted already.
const COUNT_SQL: &str = "\
INSERT INTO shipping.order_mail_quota AS q (id, window_started_at, mails) VALUES (true, now(), 1) \
ON CONFLICT (id) DO UPDATE \
   SET mails = CASE WHEN q.window_started_at <= now() - interval '1 hour' THEN 1 ELSE q.mails + 1 END, \
       window_started_at = CASE WHEN q.window_started_at <= now() - interval '1 hour' THEN now() \
                                ELSE q.window_started_at END \
 WHERE q.mails < $1 OR q.window_started_at <= now() - interval '1 hour' \
RETURNING mails, asyncevents.has_subscriber($2, $3)";

/// What became of a job that a worker ran.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Sent,
    /// Another worker has the job by now, or it is gone.
    Lost,
    /// The mail would not be true, or nobody may get it.
    Closed(&'static str),
    /// Not yet, and not at all once the job is [`PATIENCE`] old.
    Waits(&'static str),
    /// Due again, however often.
    Again(String),
}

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

/// Hours in which the deployment sent as many order mails as it may.
fn limited_hours() -> &'static IntCounter {
    static C: OnceLock<IntCounter> = OnceLock::new();
    C.get_or_init(|| {
        counter(
            "shipping_order_mail_limited_total",
            "Hours in which the deployment's limit of order mails was used up.",
        )
    })
}

/// Mails written while no module subscribes to the command: nothing will send them.
fn unread_mails() -> &'static IntCounter {
    static C: OnceLock<IntCounter> = OnceLock::new();
    C.get_or_init(|| {
        counter(
            "shipping_order_mail_unread_total",
            "Order mails requested while no module consumes mail.send_requested.",
        )
    })
}

fn counter(name: &str, help: &str) -> IntCounter {
    let c = IntCounter::new(name, help).expect("valid shipping mail counter");
    let _ = metrics::register(Box::new(c.clone()));
    c
}

impl Service {
    /// Runs the jobs that are due, at most `max`. A job that fails is put off, so it holds up no other.
    pub(crate) async fn drain_order_mails(&self, max: usize) -> Result<usize, Error> {
        let Some(settings) = self.order_mail.get() else {
            return Ok(0);
        };
        let mut ran = 0;
        while ran < max {
            let Some(job) = self.claim_order_mail(settings.per_hour).await? else {
                break;
            };
            self.run_order_mail(settings, &job).await?;
            ran += 1;
        }
        Ok(ran)
    }

    pub(crate) async fn run_order_mail(&self, settings: &OrderMail, job: &ClaimedMail) -> Result<Outcome, Error> {
        let outcome = match self.send_order_mail(settings, job).await {
            Ok(outcome) => outcome,
            Err(e) => {
                tracing::warn!(
                    order_id = %job.order_id, kind = %job.kind, attempts = job.attempts, error = %e.msg,
                    "shipping: an order mail did not go out and is tried again"
                );
                Outcome::Again(e.msg)
            }
        };
        let (reason, closes_at) = match &outcome {
            Outcome::Sent | Outcome::Lost => return Ok(outcome),
            Outcome::Closed(reason) => (*reason, Some(Duration::ZERO)),
            Outcome::Waits(reason) => (*reason, Some(PATIENCE)),
            Outcome::Again(reason) => (reason.as_str(), None),
        };
        sqlx::query(PUT_OFF_SQL)
            .bind(&job.order_id)
            .bind(&job.kind)
            .bind(job.generation)
            .bind(reason)
            .bind(closes_at.map(|age| age.as_secs_f64()))
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        Ok(outcome)
    }

    async fn send_order_mail(&self, settings: &OrderMail, job: &ClaimedMail) -> Result<Outcome, Error> {
        let kind = MailKind::parse(&job.kind)?;
        let read = self.orders()?.find_order(job.order_id.clone());
        let order = tokio::time::timeout(READ_TIMEOUT, read)
            .await
            .map_err(|_| Error::unavailable("store did not answer in time"))??;
        let Some(order) = order else {
            return Err(Error::not_found("store knows no such order"));
        };
        if let Some(held) = withheld(kind, &order) {
            return Ok(held);
        }
        let mut tx = self.pool.begin().await.map_err(internal)?;
        if !lock_live_user(&mut tx, &job.user_id).await.map_err(internal)? {
            return Ok(Outcome::Closed("the user is deleted"));
        }
        let recipient: Option<(String, Option<String>, String)> = sqlx::query_as(RECIPIENT_SQL)
            .bind(&job.order_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(internal)?;
        let Some((email, language, tracking)) = recipient else {
            return Ok(Outcome::Waits("the order has no email"));
        };
        let closed = sqlx::query(SENT_SQL)
            .bind(&job.order_id)
            .bind(&job.kind)
            .bind(job.generation)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        if closed.rows_affected() == 0 {
            return Ok(Outcome::Lost);
        }
        let mail = order_mail(kind, &settings.shop, language.as_deref(), &order, &tracking);
        let command = SendRequested {
            idempotency_key: format!("shipping-order-{}-{}", job.kind, job.order_id),
            to: email,
            subject: mail.subject,
            body: mail.body,
            kind: format!("order-{}", job.kind),
        };
        self.bus
            .emit_tx(AnyTx::new(&mut *tx), &mailevents::SEND_REQUESTED, &command)
            .await
            .map_err(internal)?;
        // Every order mail takes this row, so it is locked when only the commit is left.
        let contract = mailevents::SEND_REQUESTED.contract();
        let counted: Option<(i32, bool)> = sqlx::query_as(COUNT_SQL)
            .bind(settings.per_hour)
            .bind(contract.topic)
            .bind(contract.version as i32)
            .fetch_optional(&mut *tx)
            .await
            .map_err(internal)?;
        let Some((mails, mail_is_read)) = counted else {
            return Ok(Outcome::Again("the hourly limit is used up".into()));
        };
        tx.commit().await.map_err(internal)?;
        if mails >= settings.per_hour {
            limited_hours().inc();
            tracing::warn!(
                per_hour = settings.per_hour,
                "shipping: this deployment's hourly limit of order mails is used up; the others wait"
            );
        }
        if !mail_is_read {
            unread_mails().inc();
            tracing::error!(
                "{} is set but no module consumes mail.send_requested, so order mails are never sent: add the mail \
                 module (mail-svc in a split) or unset it",
                crate::order_mail::SHOP_BASE_URL_ENV
            );
        }
        Ok(Outcome::Sent)
    }
}
