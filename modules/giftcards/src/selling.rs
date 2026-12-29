//! Buying a card for somebody.
//!
//! A purchase is written down before `payments` is asked for the page to pay it on, under the id of the purchase, so a lost answer
//! is asked for again under the same key; it goes when `payments` refuses the page. Only the event of the paid charge makes the card ([`charge_changed`]); what a page says of itself
//! never does. The mail with the code is in `sending`, the table in `sales_schema`.

use std::time::Duration;

use giftcardsapi::{
    FoundPurchase, NewPurchase, Offer, Purchase, PurchaseState, PurchasesPage, Selling, AMOUNT_NOT_SOLD, DAY_REFUSED,
    EMAIL_NOT_VERIFIED, MAX_DAYS_AHEAD, MAX_MESSAGE_BYTES, MAX_MESSAGE_CHARS, MAX_PURCHASES_PER_HOUR,
    MAX_RECIPIENT_EMAIL_BYTES, MAX_RECIPIENT_NAME_BYTES, MAX_RECIPIENT_NAME_CHARS, MAX_SENDS_AGAIN, MESSAGE_REFUSED,
    NOT_SOLD, OTHER_PURCHASE, RECIPIENT_NAME_REFUSED, RECIPIENT_REFUSED, TOO_MANY_PURCHASES,
};
use mailtext::money;
use opsapi::{Error, Status};
use paymentsapi::{NewPage, Page, PageAnswer, PageState, Pages, MAX_RETURN_URL_BYTES, NO_PROVIDER, PAGE_HOURS};
use paymentsevents::{ChargeChange, ChargeChanged};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgExecutor, PgPool};

use crate::adding::{no_account, registered};
use crate::buyers_words;
use crate::reading::{broken, can_be_a_card, unavailable};
use crate::Service;

/// The word the module calls `payments` with.
pub(crate) const CALLER: &str = "giftcards";
/// The currency the shop sells in.
pub(crate) const CURRENCY: &str = "PLN";
/// What Stripe charges at least in that currency; a card costs more.
pub(crate) const SMALLEST_CHARGE: i64 = 200;
/// Together with the deadline of `accounts` under the 30 s a request has.
pub(crate) const PAYMENTS_DEADLINE: Duration = Duration::from_secs(20);

pub(crate) const CHARGE_CHANGED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "giftcards.payments-charge-changed.v1",
    start: bus::StartPosition::Genesis,
};

/// Forgets the recipients of what the account bought.
pub(crate) const USER_DELETED_PURCHASES_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "giftcards.user-deleted-purchases.v1",
    start: bus::StartPosition::Genesis,
};

const OFFER_SQL: &str = "\
SELECT giftcards.switched_on(), asyncevents.has_subscriber($1, $2), \
       (SELECT s.value::text FROM giftcards.settings s WHERE s.name = 'selling'), \
       to_char(t.day, 'YYYY-MM-DD'), to_char(t.day + $3, 'YYYY-MM-DD') \
  FROM (SELECT (now() AT TIME ZONE 'Europe/Warsaw')::date AS day) t";

/// Sending again changes the address, so a repeat of such a purchase is not compared by it.
const BEGIN_SQL: &str = "\
SELECT outcome, purchase FROM giftcards.begin_purchase($1, $2, $3, $4, \
         COALESCE((SELECT p.recipient_email FROM giftcards.purchases p \
                    WHERE p.user_id = $1 AND p.request_id = $2 AND p.sendings > 1), $5), $6, $7, $8, $9, $10, $11, $12, \
                                                       make_interval(hours => $13))";

const ONE_SQL: &str = "\
SELECT giftcards.purchase_told(p, $3)::text FROM giftcards.purchases p WHERE p.id = $1 AND p.user_id = $2";

const MINE_SQL: &str = "\
SELECT p.n, giftcards.purchase_told(p, $4)::text FROM giftcards.purchases p \
 WHERE p.user_id = $1 AND p.state <> 'not_paid' AND p.n < $2 ORDER BY p.n DESC LIMIT $3";

const NOT_PAID_SQL: &str = "\
UPDATE giftcards.purchases SET state = 'not_paid', due_at = 'infinity' WHERE id = $1 AND state = 'unpaid'";

/// What the operator sells, as it is stored: the setting `selling`. A missing one sells nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Sold {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub amounts: Vec<i64>,
    #[serde(default)]
    pub smallest: Option<i64>,
    #[serde(default)]
    pub largest: Option<i64>,
}

fn sells(offer: &Offer, amount: i64, currency: &str) -> bool {
    let free = offer.smallest.zip(offer.largest);
    currency == offer.currency
        && (offer.amounts.contains(&amount) || free.is_some_and(|(from, to)| (from..=to).contains(&amount)))
}

pub(crate) fn refused(status: Status, word: &str, why: &str) -> Error {
    Error::new(status, format!("{word}: {why}"))
}

fn not_sold() -> Error {
    refused(Status::Conflict, NOT_SOLD, "gift cards cannot be bought now")
}

fn too_long(what: &str, text: &str, cap: usize) -> Result<(), Error> {
    if text.len() > cap {
        return Err(Error::invalid(format!("{what} exceeds {cap} bytes")));
    }
    Ok(())
}

/// The address a code goes to, as it is stored.
pub(crate) fn recipient(typed: &str) -> Result<String, Error> {
    too_long("recipient_email", typed, MAX_RECIPIENT_EMAIL_BYTES)?;
    let email = emailaddress::normalize(typed);
    if !emailaddress::is_email(&email) {
        let why = "the recipient needs one email address";
        return Err(refused(Status::Invalid, RECIPIENT_REFUSED, why));
    }
    Ok(email)
}

/// The purchase as it is stored. No refusal repeats what tells who the recipient is.
pub(crate) fn checked(key: &str, asked: NewPurchase) -> Result<NewPurchase, Error> {
    let recipient_email = recipient(&asked.recipient_email)?;
    too_long("recipient_name", &asked.recipient_name, MAX_RECIPIENT_NAME_BYTES)?;
    too_long("message", &asked.message, MAX_MESSAGE_BYTES)?;
    too_long("return_url", &asked.return_url, MAX_RETURN_URL_BYTES)?;
    if !can_be_a_card(key) {
        return Err(Error::invalid("idempotency_key must be a uuid"));
    }
    if !matches!(asked.language.as_str(), "pl" | "en") {
        return Err(Error::invalid("language must be pl or en"));
    }
    let Some(recipient_name) = buyers_words::name(&asked.recipient_name) else {
        let why = format!(
            "a name has at most {MAX_RECIPIENT_NAME_CHARS} characters: letters, spaces, hyphens, apostrophes and the \
             full stops of initials, with a space before the next word"
        );
        return Err(refused(Status::Invalid, RECIPIENT_NAME_REFUSED, &why));
    };
    let Some(message) = buyers_words::message(&asked.message) else {
        let why = format!(
            "the message has at most {MAX_MESSAGE_CHARS} characters, no link, web or email address and no control or \
             invisible characters"
        );
        return Err(refused(Status::Invalid, MESSAGE_REFUSED, &why));
    };
    if asked.day.len() != 10 || !asked.day.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
        return Err(day_refused());
    }
    Ok(NewPurchase {
        recipient_email,
        recipient_name,
        message,
        ..asked
    })
}

fn day_refused() -> Error {
    let why = format!("the day is from today to {MAX_DAYS_AHEAD} days ahead, as YYYY-MM-DD");
    refused(Status::Invalid, DAY_REFUSED, &why)
}

fn no_answer(why: &str) -> Error {
    tracing::warn!(error = why, "giftcards: payments gave no page to pay a gift card on");
    Error::unavailable("the payment cannot be started now, try again in a moment")
}

fn purchase_of(stored: Option<String>) -> Result<Purchase, Error> {
    let stored = stored.ok_or_else(|| Error::internal("giftcards: the purchase was not told"))?;
    serde_json::from_str(&stored).map_err(broken)
}

/// Whether the page can no longer be paid on; a payment made before that still counts.
pub(crate) fn has_ended(page: Option<&Page>) -> bool {
    page.is_none_or(|page| {
        matches!(
            page.state,
            PageState::Closed | PageState::Expired | PageState::NotOpened
        )
    })
}

pub(crate) async fn not_paid(pool: &PgPool, purchase: &str) -> Result<(), sqlx::Error> {
    sqlx::query(NOT_PAID_SQL).bind(purchase).execute(pool).await?;
    Ok(())
}

/// The purchase of the person as it is kept.
pub(crate) async fn one(db: impl PgExecutor<'_>, user: &str, id: &str) -> Result<Option<Purchase>, Error> {
    let stored: Option<String> = sqlx::query_scalar(ONE_SQL)
        .bind(id)
        .bind(user)
        .bind(MAX_SENDS_AGAIN)
        .fetch_optional(db)
        .await
        .map_err(unavailable)?;
    stored.map(|stored| purchase_of(Some(stored))).transpose()
}

impl Service {
    fn pages(&self) -> Result<&dyn Pages, Error> {
        let pages = self.pages.get().map(|pages| pages.as_ref());
        pages.ok_or_else(|| Error::internal("giftcards: the pages of payments are not wired"))
    }

    pub(crate) async fn offer(&self) -> Result<Selling, Error> {
        let contract = mailevents::SEND_REQUESTED.contract();
        let (on, sent, sold, first_day, last_day): (bool, bool, Option<String>, String, String) =
            sqlx::query_as(OFFER_SQL)
                .bind(contract.topic)
                .bind(contract.version as i32)
                .bind(MAX_DAYS_AHEAD)
                .fetch_one(&self.pool)
                .await
                .map_err(unavailable)?;
        let sold: Sold = match sold {
            Some(sold) => serde_json::from_str(&sold).map_err(broken)?,
            None => Sold::default(),
        };
        if !on || !sent || self.shop.is_none() || !sold.enabled {
            return Ok(Selling::default());
        }
        Ok(Selling {
            offer: Some(Offer {
                currency: CURRENCY.to_owned(),
                amounts: sold.amounts,
                smallest: sold.smallest,
                largest: sold.largest,
                first_day,
                last_day,
            }),
        })
    }

    pub(crate) async fn buy(&self, user: &str, key: &str, asked: NewPurchase) -> Result<Purchase, Error> {
        let asked = checked(key, asked)?;
        let buyer = registered(self.contacts()?, user).await?;
        if !buyer.verified {
            let why = "a gift card is bought from an account with a verified email address";
            return Err(refused(Status::Forbidden, EMAIL_NOT_VERIFIED, why));
        }
        // It holds for a new purchase only: one that is there goes on.
        let refusal = match self.offer().await?.offer {
            None => Some("not sold"),
            Some(offer) if !sells(&offer, asked.amount, &asked.currency) => Some("other amount"),
            Some(_) => None,
        };
        let (outcome, purchase): (String, Option<String>) = sqlx::query_as(BEGIN_SQL)
            .bind(user)
            .bind(key)
            .bind(asked.amount)
            .bind(&asked.currency)
            .bind(&asked.recipient_email)
            .bind(&asked.recipient_name)
            .bind(&asked.message)
            .bind(&asked.day)
            .bind(&asked.language)
            .bind(refusal)
            .bind(MAX_DAYS_AHEAD)
            .bind(MAX_PURCHASES_PER_HOUR)
            .bind(PAGE_HOURS)
            .fetch_one(&self.pool)
            .await
            .map_err(unavailable)?;
        let conflict = |word, why| Err(refused(Status::Conflict, word, why));
        match outcome.as_str() {
            "made" | "there" => {}
            "not sold" => return Err(not_sold()),
            "other amount" => return conflict(AMOUNT_NOT_SOLD, "no gift card is sold for this amount"),
            "day refused" => return Err(day_refused()),
            "too many" => return conflict(TOO_MANY_PURCHASES, "too many purchases, try again in an hour"),
            "other contents" => return conflict(OTHER_PURCHASE, "this key names another purchase"),
            "deleted" => return Err(no_account()),
            other => {
                tracing::error!(outcome = other, "giftcards: begin_purchase gave an unknown answer");
                return Err(Error::internal("giftcards: nothing was bought"));
            }
        }
        let purchase = purchase_of(purchase)?;
        if purchase.state != PurchaseState::Unpaid {
            return Ok(purchase);
        }
        let price = money(purchase.amount.into(), &purchase.currency, asked.language == "pl");
        let page = NewPage {
            caller: CALLER.to_owned(),
            key: purchase.id.clone(),
            user_id: user.to_owned(),
            amount: purchase.amount,
            currency: purchase.currency.clone(),
            title: match asked.language.as_str() {
                "pl" => format!("Karta podarunkowa {price}"),
                _ => format!("Gift card {price}"),
            },
            email: buyer.email,
            language: asked.language,
            return_url: asked.return_url,
        };
        let opened = tokio::time::timeout(PAYMENTS_DEADLINE, self.pages()?.open_page(page)).await;
        let refusal = match opened {
            Ok(Ok(PageAnswer::Page(page))) => return self.beside_its_page(purchase, Some(page)).await,
            Ok(Ok(PageAnswer::NotOffered)) => not_sold(),
            Ok(Ok(PageAnswer::AccountDeleted)) => no_account(),
            Ok(Ok(PageAnswer::OtherContents)) => {
                tracing::error!(purchase = %purchase.id, "giftcards: payments has something else under the key of a purchase");
                return Err(Error::internal("giftcards: the payment cannot be started"));
            }
            Ok(Err(e)) if e.status == Status::Unavailable && e.msg.starts_with(NO_PROVIDER) => not_sold(),
            Ok(Err(e)) if e.status == Status::Invalid => e,
            Ok(Err(e)) => return Err(no_answer(&format!("{:?}: {}", e.status, e.msg))),
            Err(_) => return Err(no_answer("no answer in time")),
        };
        sqlx::query("SELECT giftcards.purchase_refused($1, $2)")
            .bind(user)
            .bind(&purchase.id)
            .execute(&self.pool)
            .await
            .map_err(unavailable)?;
        Err(refusal)
    }

    /// The purchase by what its page says, for as long as the event of the payment is on its way.
    async fn beside_its_page(&self, purchase: Purchase, page: Option<Page>) -> Result<Purchase, Error> {
        if has_ended(page.as_ref()) {
            not_paid(&self.pool, &purchase.id).await.map_err(unavailable)?;
        }
        Ok(Purchase {
            state: match &page {
                Some(page) if page.state == PageState::Paid => PurchaseState::Waiting,
                page if has_ended(page.as_ref()) => PurchaseState::NotPaid,
                _ => PurchaseState::Unpaid,
            },
            url: page.and_then(|page| page.url),
            ..purchase
        })
    }

    pub(crate) async fn page_of(&self, purchase: &str) -> Result<Option<Page>, Error> {
        let asked = self.pages()?.page_by_key(CALLER.to_owned(), purchase.to_owned());
        let answer = tokio::time::timeout(PAYMENTS_DEADLINE, asked).await;
        answer.unwrap_or_else(|_| Err(Error::unavailable("payments gave no answer in time")))
    }

    pub(crate) async fn bought(&self, user: &str, id: &str) -> Result<FoundPurchase, Error> {
        if !can_be_a_card(id) {
            return Ok(FoundPurchase::default());
        }
        let Some(purchase) = one(&self.pool, user, id).await? else {
            return Ok(FoundPurchase::default());
        };
        if purchase.state != PurchaseState::Unpaid {
            return Ok(FoundPurchase {
                purchase: Some(purchase),
            });
        }
        let purchase = match self.page_of(id).await {
            // A page that is not there can still be opened by a call that is on its way, so the job ends the purchase later.
            Ok(None) => purchase,
            Ok(page) => self.beside_its_page(purchase, page).await?,
            Err(e) => {
                tracing::warn!(purchase = id, error = %e.msg, "giftcards: a purchase is shown as it was kept");
                purchase
            }
        };
        Ok(FoundPurchase {
            purchase: Some(purchase),
        })
    }

    pub(crate) async fn purchases(&self, user: &str, before: Option<i64>, limit: i64) -> Result<PurchasesPage, Error> {
        let mut rows: Vec<(i64, String)> = sqlx::query_as(MINE_SQL)
            .bind(user)
            .bind(before.unwrap_or(i64::MAX))
            .bind(limit + 1)
            .bind(MAX_SENDS_AGAIN)
            .fetch_all(&self.pool)
            .await
            .map_err(unavailable)?;
        let more = rows.len() as i64 > limit;
        rows.truncate(limit as usize);
        let next_cursor = rows
            .last()
            .filter(|_| more)
            .map_or(String::new(), |(n, _)| n.to_string());
        let items = rows.into_iter().map(|(_, stored)| purchase_of(Some(stored)));
        Ok(PurchasesPage {
            items: items.collect::<Result<_, _>>()?,
            next_cursor,
        })
    }
}

/// A charge of the module that was paid makes the card of its purchase, once.
pub(crate) async fn charge_changed(conn: &mut PgConnection, e: &ChargeChanged) -> Result<(), bus::Error> {
    if e.caller != CALLER || e.change != ChargeChange::Succeeded {
        return Ok(());
    }
    let state: String = sqlx::query_scalar("SELECT giftcards.purchase_paid($1, $2, $3, $4)")
        .bind(&e.key)
        .bind(&e.charge_id)
        .bind(e.amount)
        .bind(&e.currency)
        .fetch_one(conn)
        .await
        .map_err(bus::Error::transport)?;
    match state.as_str() {
        "paid" => {}
        "stranded" => stranded(&e.key),
        _ => {
            tracing::error!(charge = %e.charge_id, key = %e.key, "giftcards: a charge was paid for no purchase, its money has to go back");
        }
    }
    Ok(())
}

fn stranded(purchase: &str) {
    tracing::warn!(
        purchase,
        "giftcards: a paid gift card cannot be sent, as its buyer's account was deleted; its money is given back"
    );
}

pub(crate) async fn forget_purchases(conn: &mut PgConnection, user: &str) -> Result<(), bus::Error> {
    let left: Vec<String> = sqlx::query_scalar("SELECT * FROM giftcards.forget_purchases($1)")
        .bind(user)
        .fetch_all(conn)
        .await
        .map_err(bus::Error::transport)?;
    left.iter().for_each(|purchase| stranded(purchase));
    Ok(())
}

#[cfg(test)]
#[path = "selling_tests.rs"]
mod tests;
