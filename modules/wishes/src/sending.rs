//! Sending the mail of a met alert. A pass claims the rows of `alert_mails` one by one, the longest due first and of
//! those noticed together the oldest alert first. For each it asks `store` whether the alert is still met, `accounts`
//! for a verified address and `store` for the product's names, all before the user's lock, and then requests the mail,
//! ends the alert, keeps the stop token's digest and counts the mail in one transaction. No address and no token is
//! logged or stored here.

use std::sync::OnceLock;
use std::time::Duration;

use accountsapi::UserContact;
use bus::AnyTx;
use mailevents::SendRequested;
use opsapi::Error;
use prometheus::IntCounter;
use storeapi::{FamilyView, ProductCheck};
use url::Url;

use crate::alerts::{new_stop_token, parse_kind, stop_digest};
use crate::mail_text::alert_mail;
use crate::notice::{can_be_bought, env_text, whole_number, ASK_TIMEOUT, LEASE};
use crate::service::{internal, Service};

pub(crate) const MAILS_ENV: &str = "WISHES_ALERT_MAILS";
const MAILS_PER_HOUR_ENV: &str = "WISHES_ALERT_MAILS_PER_HOUR";

/// Most mails one pass claims.
pub(crate) const MAILS_PER_PASS: usize = 20;
/// The longest pause after a call or a hand-over that failed.
const MAX_PAUSE_AWAY: Duration = Duration::from_secs(15 * 60);
/// The longest pause of an alert that cannot go: its user has no verified address, or store does not know the product.
const MAX_PAUSE_WAITS: Duration = Duration::from_secs(6 * 60 * 60);

/// Leases the row that is due the longest for `$1` seconds; none while the deployment has sent `$2` mails in this hour.
/// `was_due` puts it back in its place.
const CLAIM_SQL: &str = "\
WITH due AS MATERIALIZED ( \
  SELECT m.alert_id, m.next_attempt_at \
    FROM wishes.alert_mails m JOIN wishes.alerts a ON a.id = m.alert_id \
   WHERE m.next_attempt_at <= now() AND a.ended_at IS NULL \
     AND NOT EXISTS (SELECT 1 FROM wishes.purged_users u WHERE u.user_id = a.user_id) \
     AND NOT EXISTS (SELECT 1 FROM wishes.mail_quota q \
                      WHERE q.mails >= $2 AND q.window_started_at > now() - interval '1 hour') \
   ORDER BY m.next_attempt_at, a.asked_at, a.id LIMIT 1 FOR UPDATE OF m SKIP LOCKED \
) \
UPDATE wishes.alert_mails m \
   SET attempts = m.attempts + 1, generation = m.generation + 1, next_attempt_at = now() + make_interval(secs => $1) \
  FROM due JOIN wishes.alerts a ON a.id = due.alert_id \
 WHERE m.alert_id = due.alert_id \
RETURNING m.alert_id, m.generation, a.user_id, a.product_id, a.kind, due.next_attempt_at::text AS was_due";

/// Ends the lease with a pause that doubles from a minute to `$3` seconds.
const PUT_OFF_SQL: &str = "\
UPDATE wishes.alert_mails \
   SET next_attempt_at = now() + LEAST(make_interval(secs => $3), interval '1 minute' * 2 ^ LEAST(attempts - 1, 20)), \
       last_error = $4 \
 WHERE alert_id = $1 AND generation = $2";

/// Ends the lease as if the row had not been claimed.
const RELEASE_SQL: &str = "\
UPDATE wishes.alert_mails SET next_attempt_at = $3::timestamptz, attempts = attempts - 1 \
 WHERE alert_id = $1 AND generation = $2";

/// Counts one mail of the deployment's hour that starts with its first mail; no row when `$1` are counted already.
const COUNT_SQL: &str = "\
INSERT INTO wishes.mail_quota AS q (id, window_started_at, mails) VALUES (true, now(), 1) \
ON CONFLICT (id) DO UPDATE \
   SET mails = CASE WHEN q.window_started_at <= now() - interval '1 hour' THEN 1 ELSE q.mails + 1 END, \
       window_started_at = CASE WHEN q.window_started_at <= now() - interval '1 hour' THEN now() \
                                ELSE q.window_started_at END \
 WHERE q.mails < $1 OR q.window_started_at <= now() - interval '1 hour' \
RETURNING mails, asyncevents.has_subscriber($2, $3)";

/// Whether the alert mails go out, and how many the whole deployment sends in an hour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Sending {
    pub(crate) on: bool,
    pub(crate) per_hour: u32,
}

impl Default for Sending {
    fn default() -> Sending {
        Sending {
            on: true,
            per_hour: 100,
        }
    }
}

impl Sending {
    pub(crate) fn from_env() -> anyhow::Result<Sending> {
        Sending::parse(&env_text(MAILS_ENV)?, &env_text(MAILS_PER_HOUR_ENV)?)
    }

    pub(crate) fn parse(mails: &str, per_hour: &str) -> anyhow::Result<Sending> {
        let on = match mails.trim().to_ascii_lowercase().as_str() {
            "" | "1" | "true" | "yes" | "on" => true,
            "0" | "false" | "no" | "off" => false,
            _ => anyhow::bail!("invalid {MAILS_ENV} {mails:?}: must be on or off"),
        };
        let per_hour = whole_number(MAILS_PER_HOUR_ENV, per_hour, 1_000_000)?;
        Ok(Sending {
            on,
            per_hour: per_hour.unwrap_or(Sending::default().per_hour),
        })
    }
}

/// A met alert under a lease. The lease is over when the table holds another `generation`.
#[derive(Clone, Debug, sqlx::FromRow)]
pub(crate) struct Claimed {
    pub(crate) alert_id: String,
    pub(crate) generation: i32,
    user_id: String,
    product_id: String,
    kind: String,
    was_due: String,
}

/// What became of a claimed mail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Sent,
    /// The product is gone or dear again; the alert waits on.
    PutBack,
    /// The alert was stopped or has ended, its user is deleted, or another worker has it by now.
    Lost,
    /// The hour's last mail went out meanwhile.
    Limited,
    /// Nothing can go to this user, or about this product, for now.
    Waits(&'static str),
    /// Something every mail needs failed.
    Away(&'static str),
}

/// Hours in which the deployment sent as many mails as it may.
fn limited_hours() -> &'static IntCounter {
    static C: OnceLock<IntCounter> = OnceLock::new();
    C.get_or_init(|| {
        counter(
            "wishes_alert_mail_limited_total",
            "Hours in which the deployment's limit of alert mails was used up.",
        )
    })
}

/// Mails requested while no module subscribes to the command: nothing will send them.
fn unread_mails() -> &'static IntCounter {
    static C: OnceLock<IntCounter> = OnceLock::new();
    C.get_or_init(|| {
        counter(
            "wishes_alert_mail_unread_total",
            "Alert mails requested while no module consumes mail.send_requested.",
        )
    })
}

fn counter(name: &str, help: &str) -> IntCounter {
    let c = IntCounter::new(name, help).expect("valid wishes mail counter");
    let _ = metrics::register(Box::new(c.clone()));
    c
}

/// The answer of a call that came in time.
async fn in_time<T>(call: impl std::future::Future<Output = Result<T, Error>>) -> Result<T, Error> {
    tokio::time::timeout(ASK_TIMEOUT, call)
        .await
        .unwrap_or_else(|_| Err(Error::unavailable("no answer in time")))
}

impl Service {
    /// One pass; the number of mails it sent. It ends at the first call or hand-over that fails.
    pub(crate) async fn send_mails(&self) -> Result<usize, Error> {
        let Some(shop) = self.shop.as_ref().filter(|_| self.sending.on) else {
            return Ok(0);
        };
        let mut sent = 0;
        for _ in 0..MAILS_PER_PASS {
            let Some(job) = self.claim_mail().await? else {
                break;
            };
            match self.run_mail(shop, &job).await? {
                Outcome::Sent => sent += 1,
                Outcome::PutBack | Outcome::Lost | Outcome::Waits(_) => {}
                Outcome::Limited | Outcome::Away(_) => break,
            }
        }
        Ok(sent)
    }

    pub(crate) async fn claim_mail(&self) -> Result<Option<Claimed>, Error> {
        sqlx::query_as(CLAIM_SQL)
            .bind(LEASE.as_secs_f64())
            .bind(self.sending.per_hour as i32)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)
    }

    pub(crate) async fn run_mail(&self, shop: &Url, job: &Claimed) -> Result<Outcome, Error> {
        let outcome = self.try_mail(shop, job).await;
        match outcome {
            Outcome::Sent | Outcome::PutBack | Outcome::Lost => {}
            Outcome::Limited => {
                sqlx::query(RELEASE_SQL)
                    .bind(&job.alert_id)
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
            .bind(&job.alert_id)
            .bind(job.generation)
            .bind(longest.as_secs_f64())
            .bind(reason)
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        Ok(())
    }

    async fn try_mail(&self, shop: &Url, job: &Claimed) -> Outcome {
        let failed = |reason: &'static str, e: Error| {
            tracing::warn!(alert_id = %job.alert_id, error = %e, "wishes: an alert mail is tried again: {reason}");
            Outcome::Away(reason)
        };
        let product = match self.product_for_mail(&job.product_id).await {
            Ok(Some(product)) => product,
            Ok(None) => return Outcome::Waits("store does not know the product"),
            Err(e) => return failed("store did not answer", e),
        };
        match self.still_met(job, &product).await {
            Ok(Some(true)) => {}
            Ok(Some(false)) => return Outcome::PutBack,
            Ok(None) => return Outcome::Lost,
            Err(e) => return failed("the alert could not be checked", e),
        }
        let (to, language) = match self.contact_for_mail(&job.user_id).await {
            Ok(UserContact::Address {
                email,
                verified: true,
                language,
                ..
            }) => (email, language),
            Ok(UserContact::Address { .. }) => return Outcome::Waits("the user's address is not verified"),
            Ok(UserContact::NoAddress) => return Outcome::Waits("the user has no address"),
            Err(e) => return failed("accounts did not answer", e),
        };
        let family = self.family_for_mail(&job.product_id).await;
        self.hand_over(shop, job, &product, family.as_ref(), to, &language)
            .await
            .unwrap_or_else(|e| failed("the mail could not be requested", e))
    }

    async fn product_for_mail(&self, product_id: &str) -> Result<Option<ProductCheck>, Error> {
        let read = in_time(self.storefront()?.check_products(vec![product_id.to_owned()])).await?;
        Ok(read.into_iter().find(|p| p.product_id == product_id))
    }

    /// The product's names; a mail goes without them, by the title, rather than wait for them.
    async fn family_for_mail(&self, product_id: &str) -> Option<FamilyView> {
        let read = async { in_time(self.storefront()?.get_family(product_id.to_owned())).await };
        read.await
            .inspect_err(|e| tracing::warn!(product_id, error = %e, "wishes: an alert mail names its product by title"))
            .ok()
    }

    pub(crate) async fn contact_for_mail(&self, user_id: &str) -> Result<UserContact, Error> {
        in_time(self.contacts()?.contact_of(user_id.to_owned())).await
    }

    async fn still_met(&self, job: &Claimed, now: &ProductCheck) -> Result<Option<bool>, Error> {
        sqlx::query_scalar("SELECT wishes.put_back_unless_met($1, $2, $3, $4, $5)")
            .bind(&job.alert_id)
            .bind(job.generation)
            .bind(now.price)
            .bind(&now.currency)
            .bind(can_be_bought(now))
            .fetch_one(&self.pool)
            .await
            .map_err(internal)
    }

    /// A repeat has the same key, so `mail` drops it; its token then reached nobody, and that of the first mail works on.
    async fn hand_over(
        &self,
        shop: &Url,
        job: &Claimed,
        product: &ProductCheck,
        family: Option<&FamilyView>,
        to: String,
        language: &str,
    ) -> Result<Outcome, Error> {
        let token = new_stop_token();
        let mail = alert_mail(parse_kind(&job.kind)?, shop, language, product, family, &token);
        let command = SendRequested {
            idempotency_key: format!("wishes-alert-{}", job.alert_id),
            to,
            subject: mail.subject,
            body: mail.body,
            kind: "product-alert".into(),
        };
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let handed: bool = sqlx::query_scalar("SELECT wishes.hand_over_alert($1, $2, $3)")
            .bind(&job.alert_id)
            .bind(job.generation)
            .bind(stop_digest(&token))
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        if !handed {
            return Ok(Outcome::Lost);
        }
        self.bus()?
            .emit_tx(AnyTx::new(&mut *tx), &mailevents::SEND_REQUESTED, &command)
            .await
            .map_err(internal)?;
        // Every mail takes this row, so it is locked when only the commit is left.
        let contract = mailevents::SEND_REQUESTED.contract();
        let counted: Option<(i32, bool)> = sqlx::query_as(COUNT_SQL)
            .bind(self.sending.per_hour as i32)
            .bind(contract.topic)
            .bind(contract.version as i32)
            .fetch_optional(&mut *tx)
            .await
            .map_err(internal)?;
        let Some((mails, mail_is_read)) = counted else {
            return Ok(Outcome::Limited);
        };
        tx.commit().await.map_err(internal)?;
        if mails >= self.sending.per_hour as i32 {
            limited_hours().inc();
            tracing::warn!(
                per_hour = self.sending.per_hour,
                "wishes: this deployment's hourly limit of alert mails is used up; the others wait"
            );
        }
        if !mail_is_read {
            unread_mails().inc();
            tracing::error!(
                "alert mails are on but no module consumes mail.send_requested, so they are never sent: add the mail \
                 module (mail-svc in a split) or set {MAILS_ENV}=off"
            );
        }
        Ok(Outcome::Sent)
    }
}

#[cfg(test)]
#[path = "sending_tests.rs"]
mod tests;
