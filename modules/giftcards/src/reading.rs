//! What a person is told of their cards. Every call is one statement, so what it tells comes from one snapshot.

use giftcardsapi::{HistoryPage, Movement, MyCards, DEFAULT_PAGE_LIMIT, MAX_CURSOR_BYTES, MAX_PAGE_LIMIT};
use opsapi::Error;
use sqlx::PgPool;

pub(crate) const MALFORMED_CURSOR: &str = "malformed cursor";

const CARD_ID_BYTES: usize = 36;

const MINE_SQL: &str = "\
SELECT giftcards.switched_on(), \
       (SELECT COALESCE(json_agg(giftcards.card_with_holds(c) ORDER BY c.owned_since DESC, c.number)::text, '[]') \
          FROM giftcards.cards c WHERE c.user_id = $1), \
       EXISTS (SELECT 1 FROM giftcards.cards c WHERE c.user_id = $1 AND (c.balance > 0 \
                  OR EXISTS (SELECT 1 FROM giftcards.holds h WHERE h.card_id = c.id AND h.state = 'held')))";

/// The movements of a card of the person before one of them, the newest first.
const HISTORY_SQL: &str = "\
SELECT giftcards.switched_on(), \
       (SELECT COALESCE(json_agg(json_build_object( \
                   'id', p.id::text, 'at', to_char(p.at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"'), \
                   'kind', p.kind, 'amount', p.amount, 'order_id', p.order_id) ORDER BY p.id DESC)::text, '[]') \
          FROM (SELECT m.id, m.at, m.kind, m.amount, m.order_id \
                  FROM giftcards.cards c JOIN giftcards.movements m ON m.card_id = c.id \
                 WHERE c.id = $2 AND c.user_id = $1 AND m.id < $3 ORDER BY m.id DESC LIMIT $4) p)";

pub(crate) async fn my_cards(pool: &PgPool, user: &str) -> Result<MyCards, Error> {
    let (on, cards, money): (bool, String, bool) = sqlx::query_as(MINE_SQL)
        .bind(user)
        .fetch_one(pool)
        .await
        .map_err(unavailable)?;
    let cards = on.then(|| serde_json::from_str(&cards).map_err(broken));
    Ok(MyCards {
        cards: cards.transpose()?,
        money_on_cards: Some(money),
    })
}

/// One page of at most `limit` movements that are older than `before`.
pub(crate) async fn card_history(
    pool: &PgPool,
    user: &str,
    card_id: &str,
    before: Option<i64>,
    limit: i64,
) -> Result<HistoryPage, Error> {
    if !can_be_a_card(card_id) {
        return Ok(HistoryPage::default());
    }
    let (on, items): (bool, String) = sqlx::query_as(HISTORY_SQL)
        .bind(user)
        .bind(card_id)
        .bind(before.unwrap_or(i64::MAX))
        .bind(limit + 1)
        .fetch_one(pool)
        .await
        .map_err(unavailable)?;
    if !on {
        return Ok(HistoryPage::default());
    }
    let mut items: Vec<Movement> = serde_json::from_str(&items).map_err(broken)?;
    let more = items.len() as i64 > limit;
    items.truncate(limit as usize);
    let next_cursor = match items.last() {
        Some(last) if more => last.id.clone(),
        _ => String::new(),
    };
    Ok(HistoryPage { items, next_cursor })
}

/// Whether `id` can be the id of a card at all; those are uuids.
pub(crate) fn can_be_a_card(id: &str) -> bool {
    id.len() == CARD_ID_BYTES && id.bytes().all(|b| b == b'-' || b.is_ascii_hexdigit())
}

/// The movement a page ended with; `None` for the first page.
pub(crate) fn decode_cursor(cursor: &str) -> Result<Option<i64>, Error> {
    if cursor.is_empty() {
        return Ok(None);
    }
    if cursor.len() > MAX_CURSOR_BYTES {
        return Err(Error::invalid(format!("cursor exceeds {MAX_CURSOR_BYTES} bytes")));
    }
    let id = cursor.parse::<i64>().ok();
    id.filter(|id| *id > 0 && id.to_string() == cursor)
        .map(Some)
        .ok_or_else(|| Error::invalid(MALFORMED_CURSOR))
}

pub(crate) fn page_limit(limit: i64) -> Result<i64, Error> {
    match limit {
        i64::MIN..=-1 => Err(Error::invalid("limit must not be negative")),
        0 => Ok(DEFAULT_PAGE_LIMIT),
        _ => Ok(limit.min(MAX_PAGE_LIMIT)),
    }
}

pub(crate) fn unavailable(e: sqlx::Error) -> Error {
    tracing::error!(error = %e, "giftcards: the database did not answer");
    Error::unavailable("gift cards cannot be reached now, try again in a moment")
}

pub(crate) fn broken(e: serde_json::Error) -> Error {
    tracing::error!(error = %e, "giftcards: what is stored cannot be read");
    Error::internal("giftcards: what is stored cannot be read")
}

#[cfg(test)]
#[path = "reading_tests.rs"]
mod tests;
