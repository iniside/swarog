//! The user's alerts: asking for one, reading and stopping their own, and stopping all of them by the link of an
//! alert mail. The price and the stock are asked of `store` before the user's lock is taken.

use base64::Engine as _;
use opsapi::{Error, Identity};
use rand::RngCore as _;
use sha2::{Digest, Sha256};
use storeapi::ProductCheck;
use wishesapi::{Alert, AlertKind, MyAlerts, MAX_ALERTS};

use crate::notice::can_be_bought;
use crate::service::{account_deleted, caller, internal, no_product, uuid_key, Service};

/// The shop's public address, which the links in the alert mails start with.
pub(crate) const SHOP_BASE_URL_ENV: &str = "WISHES_SHOP_BASE_URL";

/// The length of [`new_stop_token`].
const STOP_TOKEN_BYTES: usize = 43;

const MY_ALERTS_SQL: &str = "SELECT id, product_id, kind, target, asked_price, currency, \
            to_char(asked_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS asked_at \
       FROM wishes.alerts \
      WHERE user_id = $1 AND ended_at IS NULL \
        AND NOT EXISTS (SELECT 1 FROM wishes.purged_users WHERE user_id = $1) \
      ORDER BY wishes.alerts.asked_at DESC, id";

const ASK_SQL: &str = "SELECT o_outcome, o_id, o_target, o_price, o_currency, \
            to_char(o_asked_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS o_asked_at \
       FROM wishes.ask_alert($1, $2, $3, $4, $5, $6, $7)";

#[derive(sqlx::FromRow)]
struct AlertRow {
    id: String,
    product_id: String,
    kind: String,
    target: Option<i64>,
    asked_price: Option<i64>,
    currency: Option<String>,
    asked_at: String,
}

#[derive(sqlx::FromRow)]
struct AskedRow {
    o_outcome: String,
    o_id: Option<String>,
    o_target: Option<i64>,
    o_price: Option<i64>,
    o_currency: Option<String>,
    o_asked_at: Option<String>,
}

fn kind_text(kind: AlertKind) -> &'static str {
    match kind {
        AlertKind::Stock => "stock",
        AlertKind::Price => "price",
    }
}

pub(crate) fn parse_kind(text: &str) -> Result<AlertKind, Error> {
    [AlertKind::Stock, AlertKind::Price]
        .into_iter()
        .find(|kind| kind_text(*kind) == text)
        .ok_or_else(|| internal(format!("unknown kind {text:?} of an alert")))
}

fn dead_link() -> Error {
    Error::not_found("this link is not valid any more")
}

/// 32 random bytes in base64url without padding.
pub(crate) fn new_stop_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// The stored form of a stop token; `None` for a text no token has the shape of.
pub(crate) fn stop_digest(token: &str) -> Option<Vec<u8>> {
    let shaped = token.len() == STOP_TOKEN_BYTES
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    shaped.then(|| Sha256::digest(token.as_bytes()).to_vec())
}

/// Whether there is something to wait for: `now` is what the store says of the product.
fn check_waitable(kind: AlertKind, target: Option<i64>, now: &ProductCheck) -> Result<(), Error> {
    match (kind, target) {
        (AlertKind::Stock, _) if can_be_bought(now) => Err(Error::conflict("the product can be bought now")),
        (AlertKind::Price, Some(target)) if target >= now.price => {
            Err(Error::invalid("the target must be below the price now"))
        }
        _ => Ok(()),
    }
}

impl Service {
    /// What `store` says of the product. Every error of it is one to try again: a `NotFound` comes from one too
    /// old to know the read.
    async fn product_now(&self, product_id: &str) -> Result<ProductCheck, Error> {
        let answer = self.storefront()?.check_products(vec![product_id.to_owned()]).await;
        let products = answer.map_err(|e| {
            tracing::warn!(error = %e, "wishes: store did not tell the price and the stock of a product");
            Error::unavailable("no alert could be asked for now, try again in a moment")
        })?;
        products
            .into_iter()
            .find(|p| p.product_id == product_id)
            .ok_or_else(no_product)
    }

    pub(crate) async fn read_my_alerts(&self, identity: &Identity) -> Result<MyAlerts, Error> {
        let user = caller(identity, "my alerts")?;
        let rows: Vec<AlertRow> = sqlx::query_as(MY_ALERTS_SQL)
            .bind(user)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        let items = rows.into_iter().map(|row| {
            Ok(Alert {
                kind: parse_kind(&row.kind)?,
                id: row.id,
                product_id: row.product_id,
                target: row.target,
                price: row.asked_price,
                currency: row.currency,
                asked_at: row.asked_at,
            })
        });
        Ok(MyAlerts {
            items: items.collect::<Result<_, Error>>()?,
            can_ask: self.shop.is_some(),
        })
    }

    pub(crate) async fn ask(
        &self,
        identity: &Identity,
        product_id: &str,
        kind: Option<AlertKind>,
        target: Option<i64>,
    ) -> Result<Alert, Error> {
        let user = caller(identity, "asking for an alert")?;
        if self.shop.is_none() {
            return Err(Error::conflict("this shop takes no alerts"));
        }
        let kind = kind.ok_or_else(|| Error::invalid("the kind must be stock or price"))?;
        let product_id = uuid_key(product_id).ok_or_else(no_product)?;
        if kind == AlertKind::Stock && target.is_some() {
            return Err(Error::invalid("a stock alert has no target"));
        }
        if target.is_some_and(|target| target < 1) {
            return Err(Error::invalid("the target must be at least 1"));
        }
        let now = self.product_now(&product_id).await?;
        if let Err(refused) = check_waitable(kind, target, &now) {
            let same = |a: &Alert| {
                let currency = a.currency.as_deref().is_none_or(|c| c == now.currency);
                a.product_id == product_id && a.kind == kind && a.target == target && currency
            };
            let open = self.read_my_alerts(identity).await?.items;
            return open.into_iter().find(same).ok_or(refused);
        }
        let asked = (kind == AlertKind::Price).then_some((now.price, now.currency));
        let (price, currency) = asked.unzip();
        let row: AskedRow = sqlx::query_as(ASK_SQL)
            .bind(user)
            .bind(&product_id)
            .bind(kind_text(kind))
            .bind(target)
            .bind(price)
            .bind(currency)
            .bind(MAX_ALERTS as i64)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        match (row.o_outcome.as_str(), row.o_id, row.o_asked_at) {
            ("open", Some(id), Some(asked_at)) => Ok(Alert {
                id,
                product_id,
                kind,
                target: row.o_target,
                price: row.o_price,
                currency: row.o_currency,
                asked_at,
            }),
            ("full", ..) => Err(Error::conflict(format!("at most {MAX_ALERTS} alerts can be open"))),
            ("purged", ..) => Err(account_deleted()),
            (outcome, ..) => Err(internal(format!("unknown answer {outcome:?} of ask_alert"))),
        }
    }

    pub(crate) async fn stop(&self, identity: &Identity, alert_id: &str) -> Result<(), Error> {
        let user = caller(identity, "stopping an alert")?;
        let Some(alert_id) = uuid_key(alert_id) else {
            return Ok(());
        };
        sqlx::query("SELECT wishes.stop_alert($1, $2)")
            .bind(user)
            .bind(alert_id)
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        Ok(())
    }

    /// The token is looked up by its digest, so the time of the answer tells nothing of a stored token.
    pub(crate) async fn stop_by_link(&self, token: &str) -> Result<(), Error> {
        let digest = stop_digest(token).ok_or_else(dead_link)?;
        let stopped: bool = sqlx::query_scalar("SELECT wishes.stop_alerts_by_token($1)")
            .bind(digest)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        stopped.then_some(()).ok_or_else(dead_link)
    }
}

#[cfg(test)]
#[path = "alerts_tests.rs"]
mod tests;
