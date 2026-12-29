//! The mail that tells a buyer that the shop took their sale back. It is requested in the transaction that takes the sale back, so it goes
//! out once or not at all, and it has nothing of what the buyer wrote or of whom the card was for.

use bus::{AnyTx, Bus};
use mailevents::SendRequested;
use mailtext::money;
use opsapi::Error;
use sqlx::{PgConnection, PgPool};
use url::Url;

use crate::adding::registered;
use crate::reading::unavailable;
use crate::ContactsSlot;

const BUYER_SQL: &str =
    "SELECT user_id FROM giftcards.purchases WHERE id = $1 AND card_id IS NOT NULL AND user_id IS NOT NULL";

/// `$2` is the buyer, who may have been deleted meanwhile; `$3` and `$4` the topic and version of a mail.
const SALE_SQL: &str = "\
SELECT c.number, p.amount, p.currency, p.language = 'pl' \
  FROM giftcards.purchases p JOIN giftcards.cards c ON c.id = p.card_id \
 WHERE p.id = $1 AND p.user_id = $2 AND asyncevents.has_subscriber($3, $4)";

pub(crate) struct Buyer {
    user_id: String,
    email: String,
}

/// The buyer of a paid sale with a verified address; `None` also while `accounts` does not answer, which holds no sale up. Asked before
/// the transaction, so no connection waits for it.
pub(crate) async fn buyer_of(pool: &PgPool, contacts: &ContactsSlot, purchase: &str) -> Result<Option<Buyer>, Error> {
    let user: Option<String> = sqlx::query_scalar(BUYER_SQL)
        .bind(purchase)
        .fetch_optional(pool)
        .await
        .map_err(unavailable)?;
    let (Some(user_id), Some(contacts)) = (user, contacts.get()) else {
        return Ok(None);
    };
    let found = registered(contacts.as_ref(), &user_id)
        .await
        .ok()
        .filter(|b| b.verified);
    Ok(found.map(|found| Buyer {
        user_id,
        email: found.email,
    }))
}

/// Requests the mail; `false` when nobody can be told.
pub(crate) async fn taken_back(
    tx: &mut PgConnection,
    bus: &Bus,
    shop: &Url,
    purchase: &str,
    buyer: Buyer,
) -> anyhow::Result<bool> {
    let contract = mailevents::SEND_REQUESTED.contract();
    let sale: Option<(String, i64, String, bool)> = sqlx::query_as(SALE_SQL)
        .bind(purchase)
        .bind(&buyer.user_id)
        .bind(contract.topic)
        .bind(contract.version as i32)
        .fetch_optional(&mut *tx)
        .await?;
    let Some((number, amount, currency, polish)) = sale else {
        return Ok(false);
    };
    let (worth, host) = (
        money(amount.into(), &currency, polish),
        shop.host_str().unwrap_or_default(),
    );
    let (subject, body) = match polish {
        true => (
            format!("Karta podarunkowa {number} została wycofana"),
            format!(
                "Dzień dobry!\n\nSklep {host} wycofał kartę podarunkową {number} na {worth}, którą kupiono z twojego konta. \
                 Kartą nie można już płacić, a jej kod nie działa.\n\n\
                 Pieniądze wrócą do ciebie tą samą drogą, którą zapłacono za kartę. Może to potrwać kilka dni.\n"
            ),
        ),
        false => (
            format!("The gift card {number} was taken back"),
            format!(
                "Hello!\n\nThe shop {host} took back the gift card {number} worth {worth}, which was bought from your account. \
                 The card pays for nothing any more, and its code does not work.\n\n\
                 The money goes back to you the way the card was paid. It can take a few days.\n"
            ),
        ),
    };
    let command = SendRequested {
        idempotency_key: format!("giftcards-taken-back-{purchase}"),
        to: buyer.email,
        subject,
        body,
        kind: "gift-card".into(),
    };
    bus.emit_tx(AnyTx::new(&mut *tx), &mailevents::SEND_REQUESTED, &command)
        .await
        .map_err(|e| anyhow::anyhow!("the mail to the buyer was not requested: {e}"))?;
    Ok(true)
}
