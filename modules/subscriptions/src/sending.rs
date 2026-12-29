//! Sends the rows of `subscriptions.mails`, whose rules are in `mails_schema`. A pass takes them one by one, the longest due
//! first. For each it asks `accounts` for the verified address and `store` for the names, before the person's lock, and then
//! marks the mail, writes it from what holds then, requests it and counts it in one transaction. No address is logged or
//! stored here.

use std::sync::OnceLock;

use bus::AnyTx;
use mailevents::SendRequested;
use opsapi::Error;
use prometheus::IntCounter;
use serde::Deserialize;
use storeapi::LocalText;
use subscriptionsapi::TAKE_UP_DAYS;
use url::Url;

use crate::mail_text::{subscription_mail, Names, Written, COMING, KINDS};
use crate::service::{answer, internal, Service, ASK_TIMEOUT};
use crate::starting::DAYS_AHEAD;

pub(crate) const SHOP_BASE_URL_ENV: &str = "SUBSCRIPTIONS_SHOP_BASE_URL";
const MAILS_PER_HOUR_ENV: &str = "SUBSCRIPTIONS_MAILS_PER_HOUR";
pub(crate) const DEFAULT_PER_HOUR: i32 = 100;

/// Most mails one pass takes, and most it drops.
const MAILS_PER_PASS: i64 = 20;
const DROPPED_PER_PASS: i64 = 100;

/// How long a taken mail is left to its worker.
const LEASE_SECONDS: f64 = 60.0;
/// The longest pause after a call or a hand-over that failed.
const PAUSE_AWAY_SECONDS: f64 = 15.0 * 60.0;
/// The longest pause of a mail whose person has no verified address.
const PAUSE_NO_ADDRESS_SECONDS: f64 = 6.0 * 60.0 * 60.0;

const DROP_SQL: &str = "SELECT subscriptions.drop_untrue_mails($1)";
const TAKE_SQL: &str = "SELECT subscriptions.take_mail($1, make_interval(secs => $2), $3)::text";
const PUT_OFF_SQL: &str = "SELECT subscriptions.put_off_mail($1, $2::timestamptz, make_interval(secs => $3), $4, $5)";
const HAND_OVER_SQL: &str = "SELECT subscriptions.hand_over_mail($1, $2::timestamptz, $3, $4)::text";
const COUNT_SQL: &str = "SELECT subscriptions.count_mail($1), asyncevents.has_subscriber($2, $3)";

/// How many mails the whole deployment sends in an hour.
pub(crate) fn per_hour_from_env() -> anyhow::Result<i32> {
    match std::env::var(MAILS_PER_HOUR_ENV) {
        Ok(raw) => parse_per_hour(&raw),
        Err(std::env::VarError::NotPresent) => Ok(DEFAULT_PER_HOUR),
        Err(std::env::VarError::NotUnicode(_)) => anyhow::bail!("invalid {MAILS_PER_HOUR_ENV}: not UTF-8"),
    }
}

fn parse_per_hour(raw: &str) -> anyhow::Result<i32> {
    match raw.trim() {
        "" => Ok(DEFAULT_PER_HOUR),
        raw => match raw.parse() {
            Ok(n) if (1..=1_000_000).contains(&n) => Ok(n),
            _ => anyhow::bail!("invalid {MAILS_PER_HOUR_ENV} {raw:?}: must be a whole number from 1 to 1000000"),
        },
    }
}

/// A mail held until `lease`.
#[derive(Clone, Deserialize)]
struct Taken {
    id: String,
    lease: String,
    kind: String,
    user_id: String,
    product_id: String,
    /// The one of the start, for a person whose account names none.
    language: String,
}

/// What became of a taken mail.
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Sent,
    /// It is no longer true, or another worker has it by now.
    Lost,
    /// The hour's last mail went out meanwhile. The mail keeps its place and is free when its lease ends.
    Limited,
    NoAddress,
    /// Something every mail needs failed.
    Away(&'static str),
}

/// Hours in which the deployment sent as many mails as it may.
fn limited_hours() -> &'static IntCounter {
    static C: OnceLock<IntCounter> = OnceLock::new();
    C.get_or_init(|| {
        counter(
            "subscriptions_mail_limited_total",
            "Hours in which the deployment's limit of mails about subscriptions was used up.",
        )
    })
}

/// Tries to request a mail while no module subscribes to the command.
fn unread_mails() -> &'static IntCounter {
    static C: OnceLock<IntCounter> = OnceLock::new();
    C.get_or_init(|| {
        counter(
            "subscriptions_mail_unread_total",
            "Tries to send a mail about a subscription while no module consumes mail.send_requested.",
        )
    })
}

fn counter(name: &str, help: &str) -> IntCounter {
    let c = IntCounter::new(name, help).expect("valid subscriptions mail counter");
    let _ = metrics::register(Box::new(c.clone()));
    c
}

impl Service {
    /// One pass. It ends at the first mail that something every mail needs failed for.
    pub(crate) async fn send_due_mails(&self) -> Result<(), Error> {
        let Some(shop) = &self.shop else {
            return Ok(());
        };
        let dropped = sqlx::query(DROP_SQL).bind(DROPPED_PER_PASS);
        dropped.execute(&self.pool).await.map_err(internal)?;
        for _ in 0..MAILS_PER_PASS {
            let Some(mail) = self.take_mail().await? else {
                break;
            };
            if matches!(self.run_mail(shop, &mail).await?, Outcome::Limited | Outcome::Away(_)) {
                break;
            }
        }
        Ok(())
    }

    async fn take_mail(&self) -> Result<Option<Taken>, Error> {
        let taken: Option<String> = sqlx::query_scalar(TAKE_SQL)
            .bind(KINDS.as_slice())
            .bind(LEASE_SECONDS)
            .bind(self.mails_per_hour)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        taken.map(|t| serde_json::from_str(&t).map_err(internal)).transpose()
    }

    async fn run_mail(&self, shop: &Url, mail: &Taken) -> Result<Outcome, Error> {
        let outcome = self.try_mail(shop, mail).await;
        let (longest, why, no_address) = match outcome {
            Outcome::Sent | Outcome::Lost | Outcome::Limited => return Ok(outcome),
            Outcome::NoAddress => (PAUSE_NO_ADDRESS_SECONDS, "the person has no verified address", true),
            Outcome::Away(why) => (PAUSE_AWAY_SECONDS, why, false),
        };
        sqlx::query(PUT_OFF_SQL)
            .bind(&mail.id)
            .bind(&mail.lease)
            .bind(longest)
            .bind(why)
            .bind(no_address)
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        Ok(outcome)
    }

    async fn try_mail(&self, shop: &Url, mail: &Taken) -> Outcome {
        let (contact, names) = tokio::join!(self.verified_contact(&mail.user_id), self.names_for(mail));
        let (to, language) = match contact {
            Ok(Some(contact)) => contact,
            Ok(None) => return Outcome::NoAddress,
            Err(_) => return Outcome::Away("accounts did not answer"),
        };
        let Ok(names) = names else {
            return Outcome::Away("store did not answer");
        };
        let language = if language.is_empty() { &mail.language } else { &language };
        self.hand_over(shop, mail, &names, to, language).await.unwrap_or_else(|e| {
            tracing::warn!(mail = %mail.id, error = %e.msg, "subscriptions: a mail could not be requested and is tried again");
            Outcome::Away("the mail could not be requested")
        })
    }

    async fn names_for(&self, mail: &Taken) -> Result<Names, Error> {
        let ids = [mail.product_id.clone()];
        let deliveries = async {
            if mail.kind != COMING {
                return Ok(Vec::new());
            }
            let asked = async { self.storefront()?.list_delivery_methods().await };
            answer("store", ASK_TIMEOUT, asked).await
        };
        let (mut products, deliveries) = tokio::try_join!(self.products(&ids, ASK_TIMEOUT), deliveries)?;
        let deliveries = deliveries.into_iter().map(|d| (d.key, d.names));
        Ok(Names {
            product: products.remove(&mail.product_id).map(|p| p.title),
            deliveries: deliveries.collect::<Vec<(String, LocalText)>>(),
        })
    }

    async fn hand_over(
        &self,
        shop: &Url,
        mail: &Taken,
        names: &Names,
        to: String,
        language: &str,
    ) -> Result<Outcome, Error> {
        let bus = self.bus.get().ok_or_else(|| internal("the bus is not wired"))?;
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let says: Option<String> = sqlx::query_scalar(HAND_OVER_SQL)
            .bind(&mail.id)
            .bind(&mail.lease)
            .bind(DAYS_AHEAD)
            .bind(TAKE_UP_DAYS as i32)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        let Some(says) = says else {
            tx.commit().await.map_err(internal)?;
            return Ok(Outcome::Lost);
        };
        let says: Written = serde_json::from_str(&says).map_err(internal)?;
        let text = subscription_mail(shop, language, names, &says);
        let command = SendRequested {
            idempotency_key: format!("subscriptions-mail-{}", mail.id),
            to,
            subject: text.subject,
            body: text.body,
            kind: format!("subscription-{}", mail.kind.replace('_', "-")),
        };
        bus.emit_tx(AnyTx::new(&mut *tx), &mailevents::SEND_REQUESTED, &command)
            .await
            .map_err(internal)?;
        // Every mail takes this row, so it is locked when only the commit is left.
        let contract = mailevents::SEND_REQUESTED.contract();
        let (counted, mail_is_read): (Option<i32>, bool) = sqlx::query_as(COUNT_SQL)
            .bind(self.mails_per_hour)
            .bind(contract.topic)
            .bind(contract.version as i32)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        let Some(mails) = counted else {
            return Ok(Outcome::Limited);
        };
        // A period is charged because its mail went out, so without somebody who sends it the mail waits.
        if !mail_is_read {
            unread_mails().inc();
            tracing::error!(
                "{SHOP_BASE_URL_ENV} is set but no module consumes mail.send_requested, so the mails about subscriptions \
                 wait and nothing is charged: add the mail module (mail-svc in a split)"
            );
            return Ok(Outcome::Away("no module sends mails"));
        }
        tx.commit().await.map_err(internal)?;
        if mails >= self.mails_per_hour {
            limited_hours().inc();
            tracing::warn!(
                per_hour = self.mails_per_hour,
                "subscriptions: this deployment's hourly limit of mails is used up; the others wait, and so do their charges"
            );
        }
        Ok(Outcome::Sent)
    }
}

#[cfg(test)]
#[path = "sending_tests.rs"]
mod tests;
