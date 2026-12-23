//! Noticing that an alert is met. A pass ends the alerts past their time, claims the watched products that are due,
//! asks `store` about them and writes a row of `alert_mails` for each alert the answer meets. What the answers mean is
//! decided in `wishes.record_reads`, in one transaction with the alerts as they are then.

use std::time::Duration;

use opsapi::Error;
use storeapi::{ProductCheck, MAX_CART_LINES};

use crate::service::{internal, Service};

const READ_SECONDS_ENV: &str = "WISHES_ALERT_READ_SECONDS";
const DAYS_ENV: &str = "WISHES_ALERT_DAYS";

/// Most calls of `store` in one pass.
pub(crate) const CALLS_PER_PASS: usize = 4;
/// Most alerts one pass ends for their age.
const EXPIRED_PER_PASS: i64 = 500;
/// How long claimed products, or a claimed mail, are left to their worker; one that stopped in the middle is taken
/// over then.
pub(crate) const LEASE: Duration = Duration::from_secs(60);
/// Of one call of another module.
pub(crate) const ASK_TIMEOUT: Duration = Duration::from_secs(10);

// A mail is sent under one lease after two calls of `store` and one of `accounts`.
const _: () = assert!(3 * ASK_TIMEOUT.as_secs() < LEASE.as_secs());

/// Leases the `$1` products that are due the longest, for `$2` seconds.
const CLAIM_SQL: &str = "\
WITH due AS MATERIALIZED ( \
  SELECT product_id FROM wishes.watched_products WHERE due_at <= now() \
   ORDER BY due_at, product_id LIMIT $1 FOR UPDATE SKIP LOCKED \
), claim AS MATERIALIZED (SELECT gen_random_uuid()::text AS lease, clock_timestamp() AS at) \
UPDATE wishes.watched_products w \
   SET lease = claim.lease, claimed_at = claim.at, due_at = claim.at + make_interval(secs => $2) \
  FROM due, claim WHERE w.product_id = due.product_id \
RETURNING w.lease, w.product_id";

const RECORD_SQL: &str = "SELECT wishes.record_reads($1, $2, $3, $4, $5, $6)";

/// When the products are read and how long an alert waits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Noticing {
    /// The time between two reads of a product, and so between the two after which it counts as back.
    pub(crate) every: Duration,
    /// The age in days at which an open alert ends.
    pub(crate) days: u32,
}

impl Default for Noticing {
    fn default() -> Noticing {
        Noticing {
            every: Duration::from_secs(300),
            days: 365,
        }
    }
}

impl Noticing {
    pub(crate) fn from_env() -> anyhow::Result<Noticing> {
        Noticing::parse(&env_text(READ_SECONDS_ENV)?, &env_text(DAYS_ENV)?)
    }

    pub(crate) fn parse(read_seconds: &str, days: &str) -> anyhow::Result<Noticing> {
        let mut noticing = Noticing::default();
        if let Some(seconds) = whole_number(READ_SECONDS_ENV, read_seconds, 86_400)? {
            noticing.every = Duration::from_secs(u64::from(seconds));
        }
        if let Some(days) = whole_number(DAYS_ENV, days, 3_650)? {
            noticing.days = days;
        }
        Ok(noticing)
    }
}

/// The value of an environment variable, empty when it is unset.
pub(crate) fn env_text(key: &str) -> anyhow::Result<String> {
    match std::env::var(key) {
        Ok(value) => Ok(value),
        Err(std::env::VarError::NotPresent) => Ok(String::new()),
        Err(std::env::VarError::NotUnicode(_)) => anyhow::bail!("invalid {key}: not UTF-8"),
    }
}

/// `None` for a blank value.
pub(crate) fn whole_number(key: &str, raw: &str, max: u32) -> anyhow::Result<Option<u32>> {
    match raw.trim() {
        "" => Ok(None),
        raw => match raw.parse() {
            Ok(n) if (1..=max).contains(&n) => Ok(Some(n)),
            _ => anyhow::bail!("invalid {key} {raw:?}: must be a whole number from 1 to {max}"),
        },
    }
}

/// Products one worker reads from `store`; the claim is over when the table holds another `lease`.
pub(crate) struct Claim {
    pub(crate) lease: String,
    pub(crate) products: Vec<String>,
}

impl Service {
    /// One pass; the number of products it asked about. It ends at the first call `store` does not answer.
    pub(crate) async fn notice(&self) -> Result<usize, Error> {
        sqlx::query("SELECT wishes.expire_alerts($1, $2)")
            .bind(self.noticing.days as i32)
            .bind(EXPIRED_PER_PASS)
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        if self.shop.is_none() {
            return Ok(0);
        }
        sqlx::query("SELECT wishes.watch_products()")
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        let mut asked = 0;
        for _ in 0..CALLS_PER_PASS {
            let Some(claim) = self.claim_products().await? else {
                break;
            };
            asked += claim.products.len();
            self.read_claimed(claim).await?;
        }
        Ok(asked)
    }

    pub(crate) async fn claim_products(&self) -> Result<Option<Claim>, Error> {
        let rows: Vec<(String, String)> = sqlx::query_as(CLAIM_SQL)
            .bind(MAX_CART_LINES as i64)
            .bind(LEASE.as_secs_f64())
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        let Some(lease) = rows.first().map(|(lease, _)| lease.clone()) else {
            return Ok(None);
        };
        let products = rows.into_iter().map(|(_, product)| product).collect();
        Ok(Some(Claim { lease, products }))
    }

    pub(crate) async fn read_claimed(&self, claim: Claim) -> Result<(), Error> {
        let answer = tokio::time::timeout(ASK_TIMEOUT, self.storefront()?.check_products(claim.products))
            .await
            .unwrap_or_else(|_| Err(Error::unavailable("store did not answer in time")));
        let read = answer.as_deref().unwrap_or_default();
        self.record_reads(&claim.lease, read).await?;
        answer.map(|_| ())
    }

    async fn record_reads(&self, lease: &str, read: &[ProductCheck]) -> Result<(), Error> {
        let products: Vec<&str> = read.iter().map(|p| p.product_id.as_str()).collect();
        let prices: Vec<i64> = read.iter().map(|p| p.price).collect();
        let currencies: Vec<&str> = read.iter().map(|p| p.currency.as_str()).collect();
        let buyable: Vec<bool> = read.iter().map(can_be_bought).collect();
        sqlx::query(RECORD_SQL)
            .bind(lease)
            .bind(products)
            .bind(prices)
            .bind(currencies)
            .bind(buyable)
            .bind(self.noticing.every.as_secs_f64())
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        Ok(())
    }
}

pub(crate) fn can_be_bought(now: &ProductCheck) -> bool {
    now.on_sale && now.available > 0
}

#[cfg(test)]
#[path = "notice_tests.rs"]
mod tests;
