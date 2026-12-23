//! The author's read of their own review.

use opinionsapi::{MyReview, ReviewVersion, SentState, SentVersion};
use opsapi::{Error, Identity};
use sqlx::postgres::PgRow;
use sqlx::Row;

use crate::service::{caller, internal, product_key, Service};

macro_rules! version_columns {
    ($v:literal) => {
        concat!(
            $v,
            ".version AS ",
            $v,
            "_version, ",
            $v,
            ".stars::bigint AS ",
            $v,
            "_stars, ",
            $v,
            ".body AS ",
            $v,
            "_body, ",
            $v,
            ".signature AS ",
            $v,
            "_signature, ",
            $v,
            ".language AS ",
            $v,
            "_language, to_char(",
            $v,
            ".sent_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS ",
            $v,
            "_sent_at"
        )
    };
}

const MY_REVIEW_SQL: &str = concat!(
    "SELECT r.verified, r.hidden_at IS NOT NULL AS hidden, r.hidden_reason, a.body AS reply, s.state, s.reason, ",
    version_columns!("p"),
    ", ",
    version_columns!("s"),
    " FROM opinions.reviews r \
       LEFT JOIN opinions.review_versions p ON p.review_id = r.id AND p.state = 'published' \
       LEFT JOIN opinions.review_versions s ON s.review_id = r.id AND s.state <> 'published' \
       LEFT JOIN opinions.replies a ON a.review_id = r.id \
      WHERE r.user_id = $1 AND r.product_id = $2 \
        AND NOT EXISTS (SELECT 1 FROM opinions.purged_users WHERE user_id = $1)"
);

impl Service {
    pub(crate) async fn read_my_review(
        &self,
        identity: &Identity,
        product_id: String,
    ) -> Result<Option<MyReview>, Error> {
        let user = caller(identity, "my review")?;
        let Some(product_id) = product_key(&product_id) else {
            return Ok(None);
        };
        let row = sqlx::query(MY_REVIEW_SQL)
            .bind(user)
            .bind(&product_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        row.map(|row| my_review(&row, product_id)).transpose()
    }
}

fn my_review(row: &PgRow, product_id: String) -> Result<MyReview, Error> {
    let sent = match version(row, "s").map_err(internal)? {
        Some(content) => Some(SentVersion {
            state: sent_state(row.try_get("state").map_err(internal)?)?,
            reason: row.try_get("reason").map_err(internal)?,
            content,
        }),
        None => None,
    };
    Ok(MyReview {
        product_id,
        published: version(row, "p").map_err(internal)?,
        sent,
        hidden: row.try_get("hidden").map_err(internal)?,
        hidden_reason: row.try_get("hidden_reason").map_err(internal)?,
        verified: row.try_get("verified").map_err(internal)?,
        reply: row.try_get("reply").map_err(internal)?,
    })
}

/// The version read under `alias`; `None` when the join found none.
fn version(row: &PgRow, alias: &str) -> Result<Option<ReviewVersion>, sqlx::Error> {
    let column = |name: &str| format!("{alias}_{name}");
    let Some(version) = row.try_get(column("version").as_str())? else {
        return Ok(None);
    };
    Ok(Some(ReviewVersion {
        version,
        stars: row.try_get(column("stars").as_str())?,
        text: row.try_get(column("body").as_str())?,
        signature: row.try_get(column("signature").as_str())?,
        language: row.try_get(column("language").as_str())?,
        sent_at: row.try_get(column("sent_at").as_str())?,
    }))
}

fn sent_state(state: &str) -> Result<SentState, Error> {
    match state {
        "waiting" => Ok(SentState::Waiting),
        "rejected" => Ok(SentState::Rejected),
        other => Err(internal(format!("unknown state {other:?} of a sent version"))),
    }
}
