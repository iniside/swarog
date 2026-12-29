//! A person adds a card to the account by its code.
//!
//! `accounts` is asked who the caller is before the database is, so no connection waits for it. Neither a code nor what was
//! typed instead of one is logged.

use std::time::Duration;

use accountsapi::{Contacts, UserContact};
use giftcardsapi::{
    AddedCard, GUEST_ACCOUNT, MAX_CARDS_PER_ACCOUNT, MAX_CODE_BYTES, NO_SUCH_CODE, SWITCHED_OFF, TOO_MANY_CARDS,
    TOO_MANY_WRONG_CODES, WRONG_CODES_PER_HOUR,
};
use opsapi::Error;
use sqlx::PgPool;

use crate::code::Code;
use crate::reading::{broken, unavailable};

const ACCOUNTS_DEADLINE: Duration = Duration::from_secs(8);

const ADD_SQL: &str = "SELECT outcome, card::text FROM giftcards.add_card_with_holds($1, $2, $3, $4)";

pub(crate) fn no_account() -> Error {
    Error::forbidden(format!(
        "{GUEST_ACCOUNT}: a gift card needs an account with an email address"
    ))
}

pub(crate) fn check_size(code: &str) -> Result<(), Error> {
    if code.len() > MAX_CODE_BYTES {
        return Err(Error::invalid(format!("code exceeds {MAX_CODE_BYTES} bytes")));
    }
    Ok(())
}

/// The address of somebody who is no guest.
pub(crate) struct Registered {
    pub email: String,
    pub verified: bool,
}

/// Refuses a guest, and everybody while `accounts` cannot say who is one.
pub(crate) async fn registered(contacts: &dyn Contacts, user: &str) -> Result<Registered, Error> {
    let asked = tokio::time::timeout(ACCOUNTS_DEADLINE, contacts.contact_of(user.to_owned())).await;
    let failure = match asked {
        Ok(Ok(UserContact::Address {
            guest: Some(false),
            email,
            verified,
            ..
        })) => return Ok(Registered { email, verified }),
        Ok(Ok(UserContact::Address { guest: Some(true), .. } | UserContact::NoAddress)) => return Err(no_account()),
        Ok(Ok(UserContact::Address { guest: None, .. })) => "it does not know who is a guest".to_owned(),
        // Every error is no answer, NotFound included: a process that does not know the call gives it.
        Ok(Err(e)) => format!("{:?}: {}", e.status, e.msg),
        Err(_) => format!("no answer within {ACCOUNTS_DEADLINE:?}"),
    };
    tracing::warn!(error = %failure, "giftcards: accounts did not say who the caller is");
    Err(Error::unavailable(
        "the account cannot be checked now, try again in a moment",
    ))
}

/// Adds the card for a caller who is surely no guest. A text that cannot be a code is a wrong one like any other.
pub(crate) async fn add_card(pool: &PgPool, user: &str, typed: &str) -> Result<AddedCard, Error> {
    let (outcome, card): (String, Option<String>) = sqlx::query_as(ADD_SQL)
        .bind(user)
        .bind(Code::typed(typed).map(|code| code.digest()))
        .bind(WRONG_CODES_PER_HOUR)
        .bind(MAX_CARDS_PER_ACCOUNT)
        .fetch_one(pool)
        .await
        .map_err(unavailable)?;
    match (outcome.as_str(), card) {
        (outcome @ ("added" | "there"), Some(card)) => Ok(AddedCard {
            card: serde_json::from_str(&card).map_err(broken)?,
            added: outcome == "added",
        }),
        ("no such code", _) => Err(Error::invalid(format!("{NO_SUCH_CODE}: this code opens no gift card"))),
        ("too many tries", _) => Err(Error::conflict(format!(
            "{TOO_MANY_WRONG_CODES}: too many wrong codes, try again in an hour"
        ))),
        ("too many cards", _) => Err(Error::conflict(format!(
            "{TOO_MANY_CARDS}: an account has at most {MAX_CARDS_PER_ACCOUNT} gift cards with something left on them"
        ))),
        ("off", _) => Err(Error::conflict(format!("{SWITCHED_OFF}: gift cards are switched off"))),
        ("deleted", _) => Err(no_account()),
        (other, _) => {
            tracing::error!(outcome = other, "giftcards: add_card gave an unknown answer");
            Err(Error::internal("giftcards: the card was not added"))
        }
    }
}

#[cfg(test)]
#[path = "adding_tests.rs"]
mod tests;
