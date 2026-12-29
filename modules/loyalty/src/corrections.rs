//! What the operator corrects by hand, and the movements as the operator reads them.
//!
//! A correction is a movement like any other: it is never changed, and a wrong one is put right by another one.

use opsapi::Error;
use sqlx::PgPool;

use crate::reading::unavailable;

pub(crate) const MAX_POINTS: i64 = 1_000_000;
pub(crate) const MAX_REASON_CHARS: usize = 500;

/// A correction as the form gave it. `request_id` names the form, so one form makes one correction.
pub(crate) struct Correction<'a> {
    pub user_id: &'a str,
    pub request_id: &'a str,
    pub points: i64,
    pub reason: &'a str,
    pub made_by: &'a str,
    /// The number of the person's movements the operator saw.
    pub seen: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub(crate) enum Outcome {
    Made,
    /// The same correction was made before; nothing was added.
    Repeated,
    /// The form made another correction before.
    KeyTaken,
    /// The person's points moved since the operator saw them.
    Changed,
    Deleted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, sqlx::FromRow)]
pub(crate) struct Answer {
    pub outcome: Outcome,
    pub movements: i64,
    pub balance: i64,
}

pub(crate) async fn correct(pool: &PgPool, correction: &Correction<'_>) -> Result<Answer, Error> {
    sqlx::query_as(
        "SELECT outcome, movements, balance FROM loyalty.correct_points($1, 'correction/' || $2, $3, $4, $5, $6)",
    )
    .bind(correction.user_id)
    .bind(correction.request_id)
    .bind(correction.points)
    .bind(correction.reason)
    .bind(correction.made_by)
    .bind(correction.seen)
    .fetch_one(pool)
    .await
    .map_err(unavailable)
}

/// A movement with what only the operator is told of it.
#[derive(Clone, Debug, PartialEq, Eq, sqlx::FromRow)]
pub(crate) struct Entry {
    pub id: i64,
    pub at: String,
    pub kind: String,
    pub points: i64,
    pub order_id: Option<String>,
    pub reason: Option<String>,
    pub made_by: Option<String>,
}

/// At most `limit` movements of the person that are older than `before`, the newest first.
pub(crate) async fn entries(
    pool: &PgPool,
    user_id: &str,
    before: Option<i64>,
    limit: i64,
) -> Result<Vec<Entry>, Error> {
    sqlx::query_as(
        "SELECT id, to_char(at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS at, kind, points, order_id, reason, made_by \
           FROM loyalty.movements WHERE user_id = $1 AND id < $2 ORDER BY id DESC LIMIT $3",
    )
    .bind(user_id)
    .bind(before.unwrap_or(i64::MAX))
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(unavailable)
}
