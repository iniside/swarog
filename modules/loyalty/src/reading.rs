//! What a person is told of their points.
//!
//! Every call is one statement, so what it tells comes from one snapshot: the balance and the waiting points together are
//! always the whole ledger of the person.

use loyaltyapi::{
    HistoryPage, Movement, MyPoints, OrderAnswer, OrderPoints, Standing, WaitingPoints, DEFAULT_PAGE_LIMIT,
    MAX_CURSOR_BYTES, MAX_PAGE_LIMIT,
};
use opsapi::Error;
use sqlx::{PgConnection, PgPool};

use crate::settings::{self, Settings};

pub(crate) const MALFORMED_CURSOR: &str = "malformed cursor";

const ORDER_ID_BYTES: usize = 36;

/// The settings, the points of the last 12 months, the balance and the waiting points as JSON. A movement of an order
/// waits as long as the order says so; one without an order is usable at once. The join names the order alone: with the
/// person in it too, a generic plan can read all orders of the person again for each movement.
macro_rules! standing_sql {
    () => {
        "\
WITH mine AS ( \
    SELECT m.points, o.usable_from, m.order_id IS NULL OR loyalty.is_usable(o.usable_from, now()) AS usable \
      FROM loyalty.movements m \
      LEFT JOIN loyalty.orders o ON o.order_id = m.order_id \
     WHERE m.user_id = $2 \
), waiting AS ( \
    SELECT usable_from, sum(points) AS points FROM mine WHERE NOT usable GROUP BY usable_from HAVING sum(points) <> 0 \
) \
SELECT (SELECT value::text FROM loyalty.settings WHERE name = $1), \
       loyalty.year_points($2, now()), \
       (SELECT COALESCE(sum(points), 0)::bigint FROM mine WHERE usable), \
       (SELECT COALESCE(json_agg(json_build_object( \
                   'points', points, 'usable_from', to_char(usable_from::timestamp, 'YYYY-MM-DD')) \
                   ORDER BY usable_from NULLS LAST)::text, '[]') FROM waiting)"
    };
}

const STANDING_SQL: &str = standing_sql!();

/// [`STANDING_SQL`] with the number of the person's movements and whether the account was deleted.
const PERSON_SQL: &str = concat!(
    "SELECT s.*, (SELECT count(*) FROM loyalty.movements WHERE user_id = $2), \
            EXISTS (SELECT 1 FROM loyalty.purged_users WHERE user_id = $2) \
       FROM (",
    standing_sql!(),
    ") s"
);

/// The settings and the movements before one of them, the newest first, as JSON.
const HISTORY_SQL: &str = "\
SELECT (SELECT value::text FROM loyalty.settings WHERE name = $1), \
       (SELECT COALESCE(json_agg(json_build_object( \
                   'id', p.id::text, 'at', to_char(p.at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"'), \
                   'kind', p.kind, 'points', p.points, 'order_id', p.order_id) ORDER BY p.id DESC)::text, '[]') \
          FROM (SELECT id, at, kind, points, order_id FROM loyalty.movements \
                 WHERE user_id = $2 AND id < $3 ORDER BY id DESC LIMIT $4) p)";

/// The settings, and what the order brings when it is the person's and brought anything.
const ORDER_SQL: &str = "\
SELECT (SELECT value::text FROM loyalty.settings WHERE name = $1), p.points, p.taken_back, p.usable, p.usable_from \
  FROM (SELECT 1) one LEFT JOIN ( \
       SELECT sum(m.points)::bigint AS points, \
              COALESCE(-sum(m.points) FILTER (WHERE m.kind IN ('taken_back', 'given_back')), 0)::bigint AS taken_back, \
              loyalty.is_usable(o.usable_from, now()) AS usable, \
              to_char(o.usable_from::timestamp, 'YYYY-MM-DD') AS usable_from \
         FROM loyalty.orders o JOIN loyalty.movements m ON m.order_id = o.order_id \
        WHERE o.order_id = $3 AND o.user_id = $2 \
        GROUP BY o.order_id) p ON true";

pub(crate) async fn my_points(conn: &mut PgConnection, user_id: &str) -> Result<MyPoints, Error> {
    let (settings, year_points, balance, waiting): (Option<String>, i64, i64, String) = sqlx::query_as(STANDING_SQL)
        .bind(settings::NAME)
        .bind(user_id)
        .fetch_one(conn)
        .await
        .map_err(unavailable)?;
    let Some(settings) = switched_on(settings)? else {
        return Ok(MyPoints::default());
    };
    let waiting: Vec<WaitingPoints> = serde_json::from_str(&waiting).map_err(broken)?;
    let level = settings.level_at(year_points);
    let next = settings.levels.get(level + 1);
    Ok(MyPoints {
        standing: Some(Standing {
            balance,
            waiting,
            days_after_delivery: settings.days_after_delivery,
            to_next_level: next.map(|l| l.from_points - year_points),
            level: level as i64,
            levels: settings.levels,
            year_points,
        }),
    })
}

/// How a person stands, for the operator: also while points are switched off or the settings make no sense.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Person {
    pub settings: Option<String>,
    pub year_points: i64,
    pub balance: i64,
    pub waiting: Vec<WaitingPoints>,
    pub movements: i64,
    pub deleted: bool,
}

pub(crate) async fn person(pool: &PgPool, user_id: &str) -> Result<Person, Error> {
    type Read = (Option<String>, i64, i64, String, i64, bool);
    let (settings, year_points, balance, waiting, movements, deleted): Read = sqlx::query_as(PERSON_SQL)
        .bind(settings::NAME)
        .bind(user_id)
        .fetch_one(pool)
        .await
        .map_err(unavailable)?;
    Ok(Person {
        settings,
        year_points,
        balance,
        waiting: serde_json::from_str(&waiting).map_err(broken)?,
        movements,
        deleted,
    })
}

/// One page of at most `limit` movements that are older than `before`.
pub(crate) async fn my_history(
    conn: &mut PgConnection,
    user_id: &str,
    before: Option<i64>,
    limit: i64,
) -> Result<HistoryPage, Error> {
    let (settings, items): (Option<String>, String) = sqlx::query_as(HISTORY_SQL)
        .bind(settings::NAME)
        .bind(user_id)
        .bind(before.unwrap_or(i64::MAX))
        .bind(limit + 1)
        .fetch_one(conn)
        .await
        .map_err(unavailable)?;
    if switched_on(settings)?.is_none() {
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

pub(crate) async fn order_points(conn: &mut PgConnection, user_id: &str, order_id: &str) -> Result<OrderAnswer, Error> {
    type Row = (Option<String>, Option<i64>, Option<i64>, Option<bool>, Option<String>);
    let (settings, points, taken_back, usable, usable_from): Row = sqlx::query_as(ORDER_SQL)
        .bind(settings::NAME)
        .bind(user_id)
        .bind(order_id)
        .fetch_one(conn)
        .await
        .map_err(unavailable)?;
    let Some(settings) = switched_on(settings)? else {
        return Ok(OrderAnswer::default());
    };
    let (Some(points), Some(taken_back), Some(usable)) = (points, taken_back, usable) else {
        return Ok(OrderAnswer::default());
    };
    Ok(OrderAnswer {
        points: Some(OrderPoints {
            points,
            taken_back,
            usable,
            usable_from,
            days_after_delivery: settings.days_after_delivery,
        }),
    })
}

fn switched_on(stored: Option<String>) -> Result<Option<Settings>, Error> {
    let settings = settings::parse(stored.as_deref()).map_err(broken)?;
    Ok(settings.enabled.then_some(settings))
}

/// Whether `id` can be an order of `store` at all, whose ids are uuids.
pub(crate) fn can_be_an_order(id: &str) -> bool {
    id.len() == ORDER_ID_BYTES && id.bytes().all(|b| b == b'-' || b.is_ascii_hexdigit())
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
    tracing::error!(error = %e, "loyalty: the points were not read");
    Error::unavailable("the points cannot be read now, try again in a moment")
}

/// The settings of the operator make no sense, or the database answered something else than asked.
fn broken(e: serde_json::Error) -> Error {
    tracing::error!(error = %e, "loyalty: what is stored cannot be read");
    Error::internal("loyalty: what is stored cannot be read")
}

#[cfg(test)]
#[path = "reading_tests.rs"]
mod tests;
