//! Sending the mails about requests for approval (`approval_jobs` keeps them, `approval_mail` has their text). A pass
//! ends the mails that are too old and claims the others one by one, the longest due first. For each it asks `accounts`
//! for a verified address, outside of any transaction, and then hands the mail over in one: that its person is still to
//! be told, the limits, the request to `mail` and the end of the row. No address is logged or stored here.
//!
//! The age of a mail counts from when its event was read here, because the event has no time of its own: one read late
//! is mailed late.

use std::sync::OnceLock;
use std::time::Duration;

use accountsapi::UserContact;
use bus::AnyTx;
use mailevents::SendRequested;
use opsapi::Error;
use prometheus::IntCounter;
use url::Url;

use crate::approval_jobs::parse_state;
use crate::approval_mail::approval_mail;
use crate::invitations::counter;
use crate::invite_mail::SHOP_BASE_URL_ENV;
use crate::service::{internal, Service};

pub(crate) const MAILS_PER_HOUR_ENV: &str = "COMPANIES_APPROVAL_MAILS_PER_HOUR";

/// How many of these mails one person gets in a day about one company.
pub(crate) const PERSON_MAILS_PER_DAY: i32 = 20;
/// The age at which a mail that was not sent is given up.
pub(crate) const GIVE_UP_DAYS: i32 = 3;
/// Most mails one pass claims.
pub(crate) const MAILS_PER_PASS: usize = 20;
/// Most mails one pass gives up.
const GIVEN_UP_PER_PASS: i64 = 500;
/// How long a claimed mail is left to its worker; one that stopped in the middle is taken over then.
pub(crate) const LEASE: Duration = Duration::from_secs(60);
const ASK_TIMEOUT: Duration = Duration::from_secs(10);
/// The longest pause after a call or a hand-over that failed.
const MAX_PAUSE_AWAY: Duration = Duration::from_secs(15 * 60);
/// The longest pause of a mail whose person has no verified address.
const MAX_PAUSE_WAITS: Duration = Duration::from_secs(6 * 60 * 60);

const GIVE_UP_SQL: &str = "\
UPDATE companies.approval_mails SET ended_at = now(), ended_as = 'void' \
 WHERE id = ANY (ARRAY( \
   SELECT m.id FROM companies.approval_mails m \
    WHERE m.ended_at IS NULL AND m.kept_at <= now() - make_interval(days => $1) \
    LIMIT $2 FOR UPDATE SKIP LOCKED))";

/// Leases the mail that is due the longest for `$1` seconds; none while the installation has sent `$2` in this hour.
/// `was_due` puts it back in its place.
const CLAIM_SQL: &str = "\
WITH due AS MATERIALIZED ( \
  SELECT m.id, m.next_attempt_at FROM companies.approval_mails m \
   WHERE m.ended_at IS NULL AND m.next_attempt_at <= now() AND m.kept_at > now() - make_interval(days => $3) \
     AND (SELECT NOT companies.mails_spent('approval/installation', $2, interval '1 hour')) \
   ORDER BY m.next_attempt_at, m.kept_at, m.id LIMIT 1 FOR UPDATE SKIP LOCKED \
) \
UPDATE companies.approval_mails m \
   SET attempts = m.attempts + 1, generation = m.generation + 1, next_attempt_at = now() + make_interval(secs => $1) \
  FROM due WHERE m.id = due.id \
RETURNING m.id, m.generation, m.approval_id, m.company_id, m.user_id, m.state, due.next_attempt_at::text AS was_due";

/// Ends the lease with a pause that doubles from a minute to `$3` seconds.
const PUT_OFF_SQL: &str = "\
UPDATE companies.approval_mails \
   SET next_attempt_at = now() + LEAST(make_interval(secs => $3), interval '1 minute' * 2 ^ LEAST(attempts - 1, 20)), \
       last_error = $4 \
 WHERE id = $1 AND generation = $2 AND ended_at IS NULL";

/// Ends the lease as if the mail had not been claimed.
const RELEASE_SQL: &str = "\
UPDATE companies.approval_mails SET next_attempt_at = $3::timestamptz, attempts = attempts - 1 \
 WHERE id = $1 AND generation = $2 AND ended_at IS NULL";

const COUNT_SQL: &str = "SELECT companies.count_approval_mail($1), asyncevents.has_subscriber($2, $3)";

/// A mail under a lease. The lease is over when the table holds another `generation`.
#[derive(Clone, Debug, sqlx::FromRow)]
pub(crate) struct Claimed {
    pub(crate) id: String,
    pub(crate) generation: i32,
    approval_id: String,
    company_id: String,
    user_id: String,
    state: String,
    was_due: String,
}

/// What became of a claimed mail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Sent,
    /// Its person is not to be told any more.
    Void,
    /// Its person had their mails of the day about this company.
    Dropped,
    /// It has ended, its person is deleted, or another worker has it by now.
    Lost,
    /// The hour's last mail went out meanwhile.
    Limited,
    /// Nothing can go to this person for now.
    Waits(&'static str),
    /// Something every mail needs failed.
    Away(&'static str),
}

fn dropped_mails() -> &'static IntCounter {
    static C: OnceLock<IntCounter> = OnceLock::new();
    counter(
        &C,
        "companies_approval_mail_dropped_total",
        "Mails about requests for approval dropped because their person had those of the day.",
    )
}

fn limited_hours() -> &'static IntCounter {
    static C: OnceLock<IntCounter> = OnceLock::new();
    counter(
        &C,
        "companies_approval_mail_limited_total",
        "Hours in which the installation's limit of mails about requests for approval was used up.",
    )
}

fn unread_mails() -> &'static IntCounter {
    static C: OnceLock<IntCounter> = OnceLock::new();
    counter(
        &C,
        "companies_approval_mail_unread_total",
        "Mails about requests for approval handed over while no module consumes mail.send_requested.",
    )
}

impl Service {
    /// One pass; the number of mails it sent. It ends at the first call or hand-over that fails.
    pub(crate) async fn send_approval_mails(&self) -> Result<usize, Error> {
        sqlx::query(GIVE_UP_SQL)
            .bind(GIVE_UP_DAYS)
            .bind(GIVEN_UP_PER_PASS)
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        let Some(shop) = &self.inviting.shop else {
            return Ok(0);
        };
        let mut sent = 0;
        for _ in 0..MAILS_PER_PASS {
            let Some(job) = self.claim_approval_mail().await? else {
                break;
            };
            match self.run_approval_mail(shop, &job).await? {
                Outcome::Sent => sent += 1,
                Outcome::Void | Outcome::Dropped | Outcome::Lost | Outcome::Waits(_) => {}
                Outcome::Limited | Outcome::Away(_) => break,
            }
        }
        Ok(sent)
    }

    pub(crate) async fn claim_approval_mail(&self) -> Result<Option<Claimed>, Error> {
        sqlx::query_as(CLAIM_SQL)
            .bind(LEASE.as_secs_f64())
            .bind(self.approval_mails_per_hour)
            .bind(GIVE_UP_DAYS)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)
    }

    pub(crate) async fn run_approval_mail(&self, shop: &Url, job: &Claimed) -> Result<Outcome, Error> {
        let outcome = self.try_approval_mail(shop, job).await;
        match outcome {
            Outcome::Sent | Outcome::Void | Outcome::Dropped | Outcome::Lost => {}
            Outcome::Limited => {
                sqlx::query(RELEASE_SQL)
                    .bind(&job.id)
                    .bind(job.generation)
                    .bind(&job.was_due)
                    .execute(&self.pool)
                    .await
                    .map_err(internal)?;
            }
            Outcome::Waits(reason) => self.put_off(job, MAX_PAUSE_WAITS, reason).await?,
            Outcome::Away(reason) => self.put_off(job, MAX_PAUSE_AWAY, reason).await?,
        }
        Ok(outcome)
    }

    async fn put_off(&self, job: &Claimed, longest: Duration, reason: &str) -> Result<(), Error> {
        sqlx::query(PUT_OFF_SQL)
            .bind(&job.id)
            .bind(job.generation)
            .bind(longest.as_secs_f64())
            .bind(reason)
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        Ok(())
    }

    async fn try_approval_mail(&self, shop: &Url, job: &Claimed) -> Outcome {
        let failed = |reason: &'static str, e: Error| {
            tracing::warn!(mail_id = %job.id, error = %e, "companies: a mail about a request is tried again: {reason}");
            Outcome::Away(reason)
        };
        let (to, language) = match self.contact_for_mail(&job.user_id).await {
            Ok(UserContact::Address {
                email,
                verified: true,
                language,
                ..
            }) => (email, language),
            Ok(UserContact::Address { .. }) => return Outcome::Waits("the person's address is not verified"),
            Ok(UserContact::NoAddress) => return Outcome::Waits("the person has no address"),
            Err(e) => return failed("accounts did not answer", e),
        };
        self.hand_over(shop, job, to, &language)
            .await
            .unwrap_or_else(|e| failed("the mail could not be requested", e))
    }

    async fn contact_for_mail(&self, user_id: &str) -> Result<UserContact, Error> {
        tokio::time::timeout(ASK_TIMEOUT, self.contacts()?.contact_of(user_id.to_owned()))
            .await
            .unwrap_or_else(|_| Err(Error::unavailable("no answer in time")))
    }

    async fn hand_over(&self, shop: &Url, job: &Claimed, to: String, language: &str) -> Result<Outcome, Error> {
        let Some(state) = parse_state(&job.state) else {
            return Ok(Outcome::Waits("this version does not know the state"));
        };
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let (outcome, company): (String, Option<String>) =
            sqlx::query_as("SELECT outcome, company_name FROM companies.hand_over_approval_mail($1, $2, $3)")
                .bind(&job.id)
                .bind(job.generation)
                .bind(PERSON_MAILS_PER_DAY)
                .fetch_one(&mut *tx)
                .await
                .map_err(internal)?;
        let company = match (outcome.as_str(), company) {
            ("mailed", Some(company)) => company,
            ("lost", _) => return Ok(Outcome::Lost),
            ("void", _) => {
                tx.commit().await.map_err(internal)?;
                return Ok(Outcome::Void);
            }
            ("dropped", _) => {
                tx.commit().await.map_err(internal)?;
                dropped_mails().inc();
                tracing::warn!(
                    company_id = %job.company_id,
                    user_id = %job.user_id,
                    "companies: a person had {PERSON_MAILS_PER_DAY} mails about requests of a company today; one is dropped"
                );
                return Ok(Outcome::Dropped);
            }
            (other, _) => return Err(Error::internal(format!("companies: unexpected hand-over {other:?}"))),
        };
        let mail = approval_mail(shop, language, &company, &job.company_id, &job.approval_id, state);
        let command = SendRequested {
            idempotency_key: format!("companies-approval-{}", job.id),
            to,
            subject: mail.subject,
            body: mail.body,
            kind: "company-approval".into(),
        };
        self.bus()?
            .emit_tx(AnyTx::new(&mut *tx), &mailevents::SEND_REQUESTED, &command)
            .await
            .map_err(internal)?;
        // Every one of these mails takes this row, so it is locked when only the commit is left.
        let contract = mailevents::SEND_REQUESTED.contract();
        let (counted, mail_is_read): (String, bool) = sqlx::query_as(COUNT_SQL)
            .bind(self.approval_mails_per_hour)
            .bind(contract.topic)
            .bind(contract.version as i32)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        if counted == "spent" {
            return Ok(Outcome::Limited);
        }
        tx.commit().await.map_err(internal)?;
        if counted == "last" {
            limited_hours().inc();
            tracing::warn!(
                per_hour = self.approval_mails_per_hour,
                "companies: this installation's hourly limit of mails about requests is used up; the others wait"
            );
        }
        if !mail_is_read {
            unread_mails().inc();
            tracing::error!(
                "{SHOP_BASE_URL_ENV} is set but no module consumes mail.send_requested, so mails about requests are \
                 never sent: add the mail module (mail-svc in a split) or unset {SHOP_BASE_URL_ENV}"
            );
        }
        Ok(Outcome::Sent)
    }
}

#[cfg(test)]
#[path = "approval_sending_tests.rs"]
mod tests;
