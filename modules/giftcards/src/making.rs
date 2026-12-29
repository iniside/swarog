//! Making a card, once per key, inside the transaction of whoever makes it.

use sqlx::PgConnection;

use crate::code::Code;

const MAKE_SQL: &str = "SELECT outcome, card_id FROM giftcards.make_card($1, $2, $3, $4, $5, $6, $7, $8)";

/// Where a card comes from, as it is stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Sold,
    Issued,
    Points,
}

impl Origin {
    fn stored(self) -> &'static str {
        match self {
            Origin::Sold => "sold",
            Origin::Issued => "issued",
            Origin::Points => "points",
        }
    }
}

/// A card to make. `value` is in minor units of `currency` and above zero. `reason` and `made_by` go to the first line of
/// its ledger, for the operators.
#[derive(Clone, Copy, Debug)]
pub struct NewCard<'a> {
    /// The same key never makes a second card. It begins with the name of its maker, who tells its cards apart by the rest.
    pub key: &'a str,
    /// The account that gets it at once; without one the card waits for whoever has its code.
    pub user_id: Option<&'a str>,
    pub origin: Origin,
    pub currency: &'a str,
    pub value: i64,
    pub reason: Option<&'a str>,
    pub made_by: Option<&'a str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Making {
    /// `code` is there for a card without an account, and nobody can be told it again.
    Made { card_id: String, code: Option<Code> },
    /// The key made this card before.
    Repeated { card_id: String },
    /// The key made another card than this one.
    KeyTaken,
    /// The account was deleted.
    Deleted,
}

/// The card is there once the transaction of `conn` is committed, and only then may its code be told.
pub async fn make_card(conn: &mut PgConnection, card: &NewCard<'_>) -> Result<Making, sqlx::Error> {
    let code = card.user_id.is_none().then(Code::random);
    let (outcome, card_id): (String, Option<String>) = sqlx::query_as(MAKE_SQL)
        .bind(card.key)
        .bind(card.user_id)
        .bind(code.as_ref().map(Code::digest))
        .bind(card.origin.stored())
        .bind(card.currency)
        .bind(card.value)
        .bind(card.reason)
        .bind(card.made_by)
        .fetch_one(conn)
        .await?;
    match (outcome.as_str(), card_id) {
        ("made", Some(card_id)) => Ok(Making::Made { card_id, code }),
        ("repeated", Some(card_id)) => Ok(Making::Repeated { card_id }),
        ("key taken", _) => Ok(Making::KeyTaken),
        ("deleted", _) => Ok(Making::Deleted),
        (other, _) => Err(sqlx::Error::Protocol(format!("make_card answered {other:?}"))),
    }
}

#[cfg(test)]
#[path = "making_tests.rs"]
mod tests;
