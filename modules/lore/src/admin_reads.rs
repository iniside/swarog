//! The SQL the Repositories page reads: its tiles, its table and its nav counter, all from
//! lore's own tables. Each function is one statement on the caller's connection and writes
//! nothing (the provider writes no lore table). Times and ages come from the database clock.

use sqlx::{PgConnection, Row};

use crate::store::RepositoryId;

/// A lock older than this is stale; a lock with no `locked_at` never is.
const STALE: &str = "interval '14 days'";

/// The Repositories tiles' numbers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Tiles {
    /// Granted repositories.
    pub(crate) repositories: i64,
    /// Granted repositories registered since the start of this month.
    pub(crate) created_this_month: i64,
    /// Every row of `lore.locks`.
    pub(crate) locks: i64,
    pub(crate) stale_locks: i64,
    /// `topic` events of the last 24 hours.
    pub(crate) pushes: i64,
    /// The same events in eight three-hour buckets, oldest first.
    pub(crate) spark: Vec<i64>,
}

/// None of these counts has an index to use: `lore.repositories` has none on `granted` or
/// `registered_at`, `lore.locks` none on `locked_at`, and `lore.events` is indexed on `at`
/// alone, not on `(topic, at)`, so each is an exact `count(*)`.
pub(crate) async fn tiles(conn: &mut PgConnection, topic: &str) -> Result<Tiles, sqlx::Error> {
    let sql = format!(
        "SELECT \
           (SELECT count(*) FROM lore.repositories WHERE granted) AS repositories, \
           (SELECT count(*) FROM lore.repositories \
              WHERE granted AND registered_at >= date_trunc('month', now())) AS created, \
           (SELECT count(*) FROM lore.locks) AS locks, \
           (SELECT count(*) FROM lore.locks WHERE locked_at < now() - {STALE}) AS stale, \
           (SELECT count(*) FROM lore.events \
              WHERE topic = $1 AND at > now() - interval '24 hours') AS pushes, \
           ARRAY( \
             SELECT count(e.id) FROM generate_series(7, 0, -1) AS b(n) \
             LEFT JOIN lore.events e ON e.topic = $1 \
               AND e.at > now() - (b.n + 1) * interval '3 hours' \
               AND e.at <= now() - b.n * interval '3 hours' \
             GROUP BY b.n ORDER BY b.n DESC \
           ) AS spark"
    );
    let row = sqlx::query(&sql).bind(topic).fetch_one(&mut *conn).await?;
    Ok(Tiles {
        repositories: row.try_get("repositories")?,
        created_this_month: row.try_get("created")?,
        locks: row.try_get("locks")?,
        stale_locks: row.try_get("stale")?,
        pushes: row.try_get("pushes")?,
        spark: row.try_get("spark")?,
    })
}

/// The granted repositories; the nav counter. No index on `granted`: an exact `count(*)`.
pub(crate) async fn granted_count(conn: &mut PgConnection) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM lore.repositories WHERE granted").fetch_one(&mut *conn).await
}

/// Which repositories the table keeps by their lock count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LockFilter {
    Any,
    With,
    Without,
}

/// Where a table page starts: after the row with these keys, in the table's order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct After {
    /// The row's last push in microseconds since the epoch; `None` for a row never pushed.
    pub(crate) last_push_us: Option<i64>,
    pub(crate) name: String,
    pub(crate) id: RepositoryId,
}

/// One table row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RepoRow {
    pub(crate) id: RepositoryId,
    pub(crate) name: String,
    /// The last push in microseconds since the epoch, the page key.
    pub(crate) last_push_us: Option<i64>,
    /// Seconds since the last push, by the database clock.
    pub(crate) last_push_ago_s: Option<i64>,
    /// Who made the last push, when its hint named a principal.
    pub(crate) pusher: Option<String>,
    pub(crate) branches: i64,
    pub(crate) locks: i64,
    pub(crate) stale_locks: i64,
}

/// What the table asks for.
#[derive(Clone, Debug)]
pub(crate) struct RepoQuery<'a> {
    /// The push topic whose events date a push.
    pub(crate) topic: &'a str,
    /// Text the name contains, case-insensitively.
    pub(crate) search: Option<&'a str>,
    pub(crate) locks: LockFilter,
    pub(crate) after: Option<&'a After>,
    pub(crate) limit: i64,
}

/// Up to `limit` granted repositories ordered by last push (newest first, never-pushed last),
/// then name, then id, after `after` in that order. The name search scans: no index serves
/// `ILIKE '%...%'` on `lore.repositories.name`.
pub(crate) async fn repositories(conn: &mut PgConnection, q: &RepoQuery<'_>) -> Result<Vec<RepoRow>, sqlx::Error> {
    let sql = format!(
        "SELECT q.id, q.name, q.last_us, q.ago_s, q.actor, q.branches, q.locks, q.stale FROM ( \
           SELECT r.id, r.name, p.last_us, p.ago_s, p.actor, \
             (SELECT count(*) FROM lore.branch_heads b WHERE b.repository = r.id) AS branches, \
             (SELECT count(*) FROM lore.locks l WHERE l.repository = r.id) AS locks, \
             (SELECT count(*) FROM lore.locks l \
                WHERE l.repository = r.id AND l.locked_at < now() - {STALE}) AS stale \
           FROM lore.repositories r \
           LEFT JOIN LATERAL ( \
             SELECT (EXTRACT(EPOCH FROM e.at) * 1000000)::bigint AS last_us, \
                    EXTRACT(EPOCH FROM now() - e.at)::bigint AS ago_s, e.actor \
             FROM lore.events e WHERE e.repository = r.id AND e.topic = $1 \
             ORDER BY e.at DESC, e.id DESC LIMIT 1 \
           ) p ON true \
           WHERE r.granted AND ($2::text IS NULL OR r.name ILIKE $2) \
         ) q \
         WHERE ($3::text IS NULL OR ($3 = 'with' AND q.locks > 0) OR ($3 = 'without' AND q.locks = 0)) \
           AND (NOT $4::boolean \
             OR ($5::bigint IS NULL AND q.last_us IS NULL AND (q.name, q.id) > ($6::text, $7::bytea)) \
             OR ($5::bigint IS NOT NULL AND (q.last_us < $5 OR q.last_us IS NULL \
                   OR (q.last_us = $5 AND (q.name, q.id) > ($6::text, $7::bytea))))) \
         ORDER BY q.last_us DESC NULLS LAST, q.name, q.id \
         LIMIT $8"
    );
    let locks = match q.locks {
        LockFilter::Any => None,
        LockFilter::With => Some("with"),
        LockFilter::Without => Some("without"),
    };
    let rows = sqlx::query(&sql)
        .bind(q.topic)
        .bind(q.search.map(contains_pattern))
        .bind(locks)
        .bind(q.after.is_some())
        .bind(q.after.and_then(|a| a.last_push_us))
        .bind(q.after.map(|a| a.name.as_str()))
        .bind(q.after.map(|a| &a.id[..]))
        .bind(q.limit)
        .fetch_all(&mut *conn)
        .await?;
    rows.iter()
        .map(|row| {
            let id: Vec<u8> = row.try_get("id")?;
            let id: RepositoryId = id
                .try_into()
                .map_err(|_| sqlx::Error::Decode("lore.repositories.id is not 16 bytes".into()))?;
            Ok(RepoRow {
                id,
                name: row.try_get("name")?,
                last_push_us: row.try_get("last_us")?,
                last_push_ago_s: row.try_get("ago_s")?,
                pusher: row.try_get("actor")?,
                branches: row.try_get("branches")?,
                locks: row.try_get("locks")?,
                stale_locks: row.try_get("stale")?,
            })
        })
        .collect()
}

/// An `ILIKE` pattern matching names that contain `text` literally: each backslash, `%` and `_`
/// in it is escaped with the default escape character.
fn contains_pattern(text: &str) -> String {
    let mut pattern = String::with_capacity(text.len() + 2);
    pattern.push('%');
    for c in text.chars() {
        if matches!(c, '\\' | '%' | '_') {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern.push('%');
    pattern
}
