//! What the mails to a customer share, whichever table holds their jobs: the lease, the pauses, the deployment's hourly
//! limit and the hand-over to `mail` in one transaction under the user's lock. `attempts` of a job decides nothing,
//! since it also counts the waits.

use std::sync::OnceLock;
use std::time::Duration;

use async_trait::async_trait;
use bus::AnyTx;
use mailevents::SendRequested;
use opsapi::Error;
use prometheus::IntCounter;
use sqlx::postgres::{PgArguments, PgRow, Postgres};
use sqlx::{FromRow, PgConnection};
use storeapi::Order;
use url::Url;

use crate::fulfil::JOB_LEASE;
use crate::order_mail::OrderMail;
use crate::order_mail_text::Mail;
use crate::service::{internal, lock_live_user, Service};

/// Well inside the lease of a job, so a hung store does not outlive it.
const READ_TIMEOUT: Duration = Duration::from_secs(10);
/// How long after its trigger a job waits for what may still come: the order's email, or the end of a refund.
const PATIENCE: Duration = Duration::from_secs(24 * 60 * 60);

/// Leases the job of `$table` that is due the longest, for `$1` seconds; none while the deployment has sent `$2` mails
/// in this hour. `$from` joins the job `j` to its row in `due`, which holds `$key`.
macro_rules! claim_sql {
    ($table:literal, $key:literal, $from:literal, $returning:literal) => {
        concat!(
            "WITH due AS ( SELECT ",
            $key,
            " FROM ",
            $table,
            " WHERE state = 'pending' AND next_attempt_at <= now() \
                AND NOT EXISTS (SELECT 1 FROM shipping.order_mail_quota q \
                                 WHERE q.mails >= $2 AND q.window_started_at > now() - interval '1 hour') \
              ORDER BY next_attempt_at LIMIT 1 FOR UPDATE SKIP LOCKED ) \
             UPDATE ",
            $table,
            " j SET attempts = j.attempts + 1, generation = j.generation + 1, \
                    next_attempt_at = now() + make_interval(secs => $1), updated_at = now() ",
            $from,
            " RETURNING ",
            $returning
        )
    };
}
pub(crate) use claim_sql;

/// Ends the lease `$1` of a job: `sent` when `$2`, else put off for a pause that grows with the age of the job. `$3` is
/// the age in seconds at which it is closed instead, NULL for never, and `$4` the reason. `$key` starts at `$5`.
macro_rules! record_sql {
    ($table:literal, $key:literal) => {
        concat!(
            "UPDATE ",
            $table,
            " SET state = CASE WHEN $2 THEN 'sent' \
                               WHEN created_at <= now() - make_interval(secs => $3) THEN 'closed' ELSE state END, \
                  last_error = $4, \
                  next_attempt_at = now() \
                    + LEAST(GREATEST((now() - created_at) / 2, interval '5 seconds'), interval '15 minutes'), \
                  updated_at = now() \
              WHERE generation = $1 AND state = 'pending' AND ",
            $key
        )
    };
}
pub(crate) use record_sql;

/// Counts one mail of the deployment's hour that starts with its first mail; no row when `$1` are counted already.
const COUNT_SQL: &str = "\
INSERT INTO shipping.order_mail_quota AS q (id, window_started_at, mails) VALUES (true, now(), 1) \
ON CONFLICT (id) DO UPDATE \
   SET mails = CASE WHEN q.window_started_at <= now() - interval '1 hour' THEN 1 ELSE q.mails + 1 END, \
       window_started_at = CASE WHEN q.window_started_at <= now() - interval '1 hour' THEN now() \
                                ELSE q.window_started_at END \
 WHERE q.mails < $1 OR q.window_started_at <= now() - interval '1 hour' \
RETURNING mails, asyncevents.has_subscriber($2, $3)";

pub(crate) type PgQuery = sqlx::query::Query<'static, Postgres, PgArguments>;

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

/// What a job has to say, as its module's tables stand under the user's lock.
pub(crate) enum Composed {
    Mail { to: String, mail: Mail },
    Held(Outcome),
}

/// A job under a lease. The lease is over when `generation` in the table is no longer this one.
pub(crate) struct Lease<'a> {
    pub(crate) order_id: &'a str,
    pub(crate) user_id: &'a str,
    pub(crate) attempts: i32,
    pub(crate) generation: i32,
}

/// A leased job of one table of mail jobs.
#[async_trait]
pub(crate) trait MailJob: for<'r> FromRow<'r, PgRow> + Send + Sync + Unpin {
    /// Built by [`claim_sql`].
    const CLAIM_SQL: &'static str;
    /// Built by [`record_sql`].
    const RECORD_SQL: &'static str;

    fn lease(&self) -> Lease<'_>;
    /// Binds the key of the job, from `$5` of `RECORD_SQL`.
    fn bind_key(&self, query: PgQuery) -> PgQuery;
    /// What the outbox of `mail` shows as the kind.
    fn label(&self) -> String;
    /// One per mail a customer may get, so `mail` drops a repeat.
    fn idempotency_key(&self) -> String;
    /// Why the mail does not go out for `order` as store has it now; `None` when store holds nothing against it.
    fn withheld(&self, order: &Order) -> Result<Option<Outcome>, Error>;
    async fn compose(&self, conn: &mut PgConnection, shop: &Url, order: &Order) -> Result<Composed, Error>;
}

/// Hours in which the deployment sent as many mails as it may.
fn limited_hours() -> &'static IntCounter {
    static C: OnceLock<IntCounter> = OnceLock::new();
    C.get_or_init(|| {
        counter(
            "shipping_order_mail_limited_total",
            "Hours in which the deployment's limit of mails about orders and returns was used up.",
        )
    })
}

/// Mails written while no module subscribes to the command: nothing will send them.
fn unread_mails() -> &'static IntCounter {
    static C: OnceLock<IntCounter> = OnceLock::new();
    C.get_or_init(|| {
        counter(
            "shipping_order_mail_unread_total",
            "Mails about orders and returns requested while no module consumes mail.send_requested.",
        )
    })
}

fn counter(name: &str, help: &str) -> IntCounter {
    let c = IntCounter::new(name, help).expect("valid shipping mail counter");
    let _ = metrics::register(Box::new(c.clone()));
    c
}

/// Ends the lease; `false` when it was over already.
async fn record<J: MailJob>(
    conn: &mut PgConnection,
    job: &J,
    sent: bool,
    closes_at: Option<Duration>,
    reason: Option<&str>,
) -> Result<bool, Error> {
    let query = sqlx::query(J::RECORD_SQL)
        .bind(job.lease().generation)
        .bind(sent)
        .bind(closes_at.map(|age| age.as_secs_f64()))
        .bind(reason);
    let done = job.bind_key(query).execute(conn).await.map_err(internal)?;
    Ok(done.rows_affected() > 0)
}

impl Service {
    /// Runs the jobs of one table that are due, at most `max`. A job that fails is put off, so it holds up no other.
    pub(crate) async fn drain_mails<J: MailJob>(&self, max: usize) -> Result<usize, Error> {
        let Some(settings) = self.order_mail.get() else {
            return Ok(0);
        };
        let mut ran = 0;
        while ran < max {
            let Some(job) = self.claim_mail::<J>(settings.per_hour).await? else {
                break;
            };
            self.run_mail(settings, &job).await?;
            ran += 1;
        }
        Ok(ran)
    }

    pub(crate) async fn claim_mail<J: MailJob>(&self, per_hour: i32) -> Result<Option<J>, Error> {
        sqlx::query_as(J::CLAIM_SQL)
            .bind(JOB_LEASE.as_secs_f64())
            .bind(per_hour)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)
    }

    pub(crate) async fn run_mail<J: MailJob>(&self, settings: &OrderMail, job: &J) -> Result<Outcome, Error> {
        let outcome = match self.send_mail(settings, job).await {
            Ok(outcome) => outcome,
            Err(e) => {
                let lease = job.lease();
                tracing::warn!(
                    order_id = %lease.order_id, mail = %job.label(), attempts = lease.attempts, error = %e.msg,
                    "shipping: a mail to a customer did not go out and is tried again"
                );
                Outcome::Again(e.msg)
            }
        };
        self.put_off(job, &outcome).await?;
        Ok(outcome)
    }

    /// Records why a job did not go out, under its lease alone: what queues a job again ends the lease.
    pub(crate) async fn put_off<J: MailJob>(&self, job: &J, outcome: &Outcome) -> Result<(), Error> {
        let (reason, closes_at) = match outcome {
            Outcome::Sent | Outcome::Lost => return Ok(()),
            Outcome::Closed(reason) => (*reason, Some(Duration::ZERO)),
            Outcome::Waits(reason) => (*reason, Some(PATIENCE)),
            Outcome::Again(reason) => (reason.as_str(), None),
        };
        let mut conn = self.pool.acquire().await.map_err(internal)?;
        record(&mut conn, job, false, closes_at, Some(reason)).await?;
        Ok(())
    }

    pub(crate) async fn send_mail<J: MailJob>(&self, settings: &OrderMail, job: &J) -> Result<Outcome, Error> {
        let lease = job.lease();
        let read = self.orders()?.find_order(lease.order_id.to_owned());
        let order = tokio::time::timeout(READ_TIMEOUT, read)
            .await
            .map_err(|_| Error::unavailable("store did not answer in time"))??;
        let Some(order) = order else {
            return Err(Error::not_found("store knows no such order"));
        };
        if let Some(held) = job.withheld(&order)? {
            return Ok(held);
        }
        let mut tx = self.pool.begin().await.map_err(internal)?;
        if !lock_live_user(&mut tx, lease.user_id).await.map_err(internal)? {
            return Ok(Outcome::Closed("the user is deleted"));
        }
        let (to, mail) = match job.compose(&mut tx, &settings.shop, &order).await? {
            Composed::Mail { to, mail } => (to, mail),
            Composed::Held(held) => return Ok(held),
        };
        if !record(&mut tx, job, true, None, None).await? {
            return Ok(Outcome::Lost);
        }
        let command = SendRequested {
            idempotency_key: job.idempotency_key(),
            to,
            subject: mail.subject,
            body: mail.body,
            kind: job.label(),
        };
        self.bus
            .emit_tx(AnyTx::new(&mut *tx), &mailevents::SEND_REQUESTED, &command)
            .await
            .map_err(internal)?;
        // Every mail takes this row, so it is locked when only the commit is left.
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
                "shipping: this deployment's hourly limit of mails about orders and returns is used up; the others wait"
            );
        }
        if !mail_is_read {
            unread_mails().inc();
            tracing::error!(
                "{} is set but no module consumes mail.send_requested, so mails about orders and returns are never \
                 sent: add the mail module (mail-svc in a split) or unset it",
                crate::order_mail::SHOP_BASE_URL_ENV
            );
        }
        Ok(Outcome::Sent)
    }
}
