//! The SQL the lore pages read: the Repositories tiles, table, nav counter and search, a
//! repository's page head, Branches tab and Protection form, and the Locks tables, all from lore's own tables. Each function is one statement on the caller's connection and writes
//! nothing (the provider writes no lore table). Times and ages come from the database clock.

use sqlx::{PgConnection, Row};

use crate::store::RepositoryId;

/// A lock older than this is stale; a lock with no `locked_at` never is.
const STALE: &str = "interval '14 days'";

/// An event `e` of a granted repository: an unregistered repository's events outlive its row,
/// since `lore.events` has no foreign key.
const GRANTED_EVENT: &str = "EXISTS (SELECT 1 FROM lore.repositories r WHERE r.id = e.repository AND r.granted)";

/// The Repositories tiles' numbers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Tiles {
    /// Granted repositories.
    pub(crate) repositories: i64,
    /// Granted repositories registered since the start of this month.
    pub(crate) created_this_month: i64,
    /// The locks of granted repositories.
    pub(crate) locks: i64,
    pub(crate) stale_locks: i64,
    /// `topic` events of granted repositories in the last 24 hours.
    pub(crate) pushes: i64,
    /// The same events in eight three-hour buckets, oldest first.
    pub(crate) spark: Vec<i64>,
}

/// None of these counts has an index to use: `lore.repositories` has none on `granted` or
/// `registered_at`, `lore.locks` none on `locked_at`, and no index on `lore.events` leads
/// with `topic` or covers every topic by `at`, so each is an exact `count(*)`.
pub(crate) async fn tiles(conn: &mut PgConnection, topic: &str) -> Result<Tiles, sqlx::Error> {
    let sql = format!(
        "SELECT \
           (SELECT count(*) FROM lore.repositories WHERE granted) AS repositories, \
           (SELECT count(*) FROM lore.repositories \
              WHERE granted AND registered_at >= date_trunc('month', now())) AS created, \
           (SELECT count(*) FROM lore.locks l \
              JOIN lore.repositories r ON r.id = l.repository AND r.granted) AS locks, \
           (SELECT count(*) FROM lore.locks l \
              JOIN lore.repositories r ON r.id = l.repository AND r.granted \
              WHERE l.locked_at < now() - {STALE}) AS stale, \
           (SELECT count(*) FROM lore.events e \
              WHERE e.topic = $1 AND e.at > now() - interval '24 hours' AND {GRANTED_EVENT}) AS pushes, \
           ARRAY( \
             SELECT count(e.id) FROM generate_series(7, 0, -1) AS b(n) \
             LEFT JOIN lore.events e ON e.topic = $1 AND {GRANTED_EVENT} \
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
            Ok(RepoRow {
                id: repository_id(row.try_get("id")?)?,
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

/// One granted repository's page head.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RepoDetail {
    pub(crate) name: String,
    /// The principal that registered it: a player id or a service client id.
    pub(crate) registered_by: String,
    /// `registered_at` in UTC, `YYYY-MM-DD HH:MM UTC`.
    pub(crate) registered_at: String,
    /// Seconds since the last push, by the database clock.
    pub(crate) last_push_ago_s: Option<i64>,
    /// Who made the last push, when its hint named a principal.
    pub(crate) pusher: Option<String>,
}

/// The granted repository `id`, its last push being its newest `pushed` event; `None` for an
/// unknown or pending one.
pub(crate) async fn repository(
    conn: &mut PgConnection,
    id: &RepositoryId,
    pushed: &str,
) -> Result<Option<RepoDetail>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT r.name, r.registered_by, \
           to_char(r.registered_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI \"UTC\"') AS registered_at, \
           p.ago_s, p.actor \
         FROM lore.repositories r \
         LEFT JOIN LATERAL ( \
           SELECT EXTRACT(EPOCH FROM now() - e.at)::bigint AS ago_s, e.actor \
           FROM lore.events e WHERE e.repository = r.id AND e.topic = $2 \
           ORDER BY e.at DESC, e.id DESC LIMIT 1 \
         ) p ON true \
         WHERE r.id = $1 AND r.granted",
    )
    .bind(&id[..])
    .bind(pushed)
    .fetch_optional(&mut *conn)
    .await?;
    row.map(|row| {
        Ok(RepoDetail {
            name: row.try_get("name")?,
            registered_by: row.try_get("registered_by")?,
            registered_at: row.try_get("registered_at")?,
            last_push_ago_s: row.try_get("ago_s")?,
            pusher: row.try_get("actor")?,
        })
    })
    .transpose()
}

/// The branches of repository `id`.
pub(crate) async fn branch_count(conn: &mut PgConnection, id: &RepositoryId) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM lore.branch_heads WHERE repository = $1")
        .bind(&id[..])
        .fetch_one(&mut *conn)
        .await
}

/// Where a Branches page starts: after the branch with these keys, in the table's order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BranchAfter {
    pub(crate) name: String,
    pub(crate) branch: Vec<u8>,
}

/// One Branches row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BranchRow {
    /// The branch's 16-byte id.
    pub(crate) branch: Vec<u8>,
    pub(crate) name: String,
    pub(crate) head: Vec<u8>,
    /// Seconds since the branch's newest push or creation event, by the database clock.
    pub(crate) updated_ago_s: Option<i64>,
    /// Who made that push; `None` when the newest event is the creation or names no principal.
    pub(crate) pusher: Option<String>,
    /// `lore.locks` rows on the branch.
    pub(crate) locks: i64,
}

/// What the Branches table asks for.
#[derive(Clone, Debug)]
pub(crate) struct BranchQuery<'a> {
    pub(crate) repository: &'a RepositoryId,
    /// Text the name contains, case-insensitively.
    pub(crate) search: Option<&'a str>,
    pub(crate) after: Option<&'a BranchAfter>,
    pub(crate) limit: i64,
}

// The topics that date a branch, spelled as SQL literals: a partial index's predicate is proven
// only from constants, never from a bound parameter of a generic plan.
macro_rules! pushed_topic {
    () => {
        "lore.branch_pushed"
    };
}
macro_rules! created_topic {
    () => {
        "lore.branch_created"
    };
}

#[cfg(test)]
pub(crate) const PUSHED_TOPIC: &str = pushed_topic!();
#[cfg(test)]
pub(crate) const CREATED_TOPIC: &str = created_topic!();

/// Each branch's push and creation events in time order; `migrate` creates it.
pub(crate) const BRANCH_DATED_INDEX: &str = concat!(
    "CREATE INDEX events_branch_dated_idx ON lore.events (repository, branch, at, id) \
     WHERE topic IN ('",
    pushed_topic!(),
    "', '",
    created_topic!(),
    "')"
);

pub(crate) const BRANCHES_SQL: &str = concat!(
    "SELECT b.branch, b.name, b.head, u.ago_s, u.actor, \
       (SELECT count(*) FROM lore.locks l WHERE l.repository = b.repository AND l.branch = b.branch) AS locks \
     FROM lore.branch_heads b \
     LEFT JOIN LATERAL ( \
       SELECT EXTRACT(EPOCH FROM now() - e.at)::bigint AS ago_s, \
              CASE WHEN e.topic = '",
    pushed_topic!(),
    "' THEN e.actor END AS actor \
       FROM lore.events e \
       WHERE e.repository = b.repository AND e.branch = b.branch AND e.topic IN ('",
    pushed_topic!(),
    "', '",
    created_topic!(),
    "') \
       ORDER BY e.at DESC, e.id DESC LIMIT 1 \
     ) u ON true \
     WHERE b.repository = $1 AND ($2::text IS NULL OR b.name ILIKE $2) \
       AND ($3::text IS NULL OR (b.name, b.branch) > ($3, $4::bytea)) \
     ORDER BY b.name, b.branch \
     LIMIT $5"
);

/// Up to `limit` branches of the repository ordered by name, then id, after `after`. The name
/// search scans the repository's rows: no index serves `ILIKE '%...%'` on
/// `lore.branch_heads.name`. Each row's newest push or creation is the first entry of a
/// backward scan of `events_branch_dated_idx`, which holds no other topic, so a row costs one
/// index probe however many lock events the branch has.
pub(crate) async fn branches(conn: &mut PgConnection, q: &BranchQuery<'_>) -> Result<Vec<BranchRow>, sqlx::Error> {
    let rows = sqlx::query(BRANCHES_SQL)
        .bind(&q.repository[..])
        .bind(q.search.map(contains_pattern))
        .bind(q.after.map(|a| a.name.as_str()))
        .bind(q.after.map(|a| &a.branch[..]))
        .bind(q.limit)
        .fetch_all(&mut *conn)
        .await?;
    rows.iter()
        .map(|row| {
            Ok(BranchRow {
                branch: row.try_get("branch")?,
                name: row.try_get("name")?,
                head: row.try_get("head")?,
                updated_ago_s: row.try_get("ago_s")?,
                pusher: row.try_get("actor")?,
                locks: row.try_get("locks")?,
            })
        })
        .collect()
}

/// The distinct branch names of repository `id` in name order.
pub(crate) async fn branch_names(conn: &mut PgConnection, id: &RepositoryId) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT DISTINCT name FROM lore.branch_heads WHERE repository = $1 ORDER BY name")
        .bind(&id[..])
        .fetch_all(&mut *conn)
        .await
}

/// The selected branch of repository `id`: `wanted` when a branch has that name, else the first
/// by name; `None` when it has no branch.
pub(crate) async fn selected_branch(
    conn: &mut PgConnection,
    id: &RepositoryId,
    wanted: Option<&str>,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT name FROM lore.branch_heads WHERE repository = $1 \
         ORDER BY (name IS NOT DISTINCT FROM $2) DESC, name, branch LIMIT 1",
    )
    .bind(&id[..])
    .bind(wanted)
    .fetch_optional(&mut *conn)
    .await
}

/// The ids of the branches of repository `id` named `name`, in id order.
pub(crate) async fn branch_ids(conn: &mut PgConnection, id: &RepositoryId, name: &str) -> Result<Vec<Vec<u8>>, sqlx::Error> {
    sqlx::query_scalar("SELECT branch FROM lore.branch_heads WHERE repository = $1 AND name = $2 ORDER BY branch")
        .bind(&id[..])
        .bind(name)
        .fetch_all(&mut *conn)
        .await
}

/// One search hit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RepoHit {
    pub(crate) id: RepositoryId,
    pub(crate) name: String,
    pub(crate) branches: i64,
    pub(crate) locks: i64,
}

/// Up to `limit` granted repositories whose name contains `text`, case-insensitively, in name
/// then id order. A scan, as the table's search.
pub(crate) async fn search(conn: &mut PgConnection, text: &str, limit: i64) -> Result<Vec<RepoHit>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT r.id, r.name, \
           (SELECT count(*) FROM lore.branch_heads b WHERE b.repository = r.id) AS branches, \
           (SELECT count(*) FROM lore.locks l WHERE l.repository = r.id) AS locks \
         FROM lore.repositories r \
         WHERE r.granted AND r.name ILIKE $1 \
         ORDER BY r.name, r.id \
         LIMIT $2",
    )
    .bind(contains_pattern(text))
    .bind(limit)
    .fetch_all(&mut *conn)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(RepoHit {
                id: repository_id(row.try_get("id")?)?,
                name: row.try_get("name")?,
                branches: row.try_get("branches")?,
                locks: row.try_get("locks")?,
            })
        })
        .collect()
}

/// The names of the granted repositories among `ids`; an id naming none is left out.
pub(crate) async fn names(conn: &mut PgConnection, ids: &[RepositoryId]) -> Result<Vec<(RepositoryId, String)>, sqlx::Error> {
    let ids: Vec<Vec<u8>> = ids.iter().map(|id| id.to_vec()).collect();
    let rows = sqlx::query("SELECT id, name FROM lore.repositories WHERE granted AND id = ANY($1)")
        .bind(&ids)
        .fetch_all(&mut *conn)
        .await?;
    rows.iter().map(|row| Ok((repository_id(row.try_get("id")?)?, row.try_get("name")?))).collect()
}

/// Which locks of granted repositories a Locks table, its count or a bulk unlock covers.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct LockScope<'a> {
    /// One repository's locks, the repository Locks tab's.
    pub(crate) repository: Option<&'a RepositoryId>,
    /// The locks of the repositories with this name.
    pub(crate) repo_name: Option<&'a str>,
    /// Stale locks only.
    pub(crate) stale: bool,
    /// Text the path contains, case-insensitively.
    pub(crate) search: Option<&'a str>,
}

/// Where a Locks page starts: after the lock with these keys, in the table's order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LockAfter {
    /// `locked_at` in microseconds since the epoch; `None` for a lock with no time.
    pub(crate) locked_us: Option<i64>,
    pub(crate) repository: RepositoryId,
    pub(crate) branch: Vec<u8>,
    pub(crate) hash: Vec<u8>,
}

/// One lock with its repository's name and its branch's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LockRow {
    pub(crate) repository: RepositoryId,
    pub(crate) repo_name: String,
    pub(crate) branch: Vec<u8>,
    pub(crate) hash: Vec<u8>,
    pub(crate) path: String,
    pub(crate) owner: String,
    /// `None` when `lore.branch_heads` has no row for the branch.
    pub(crate) branch_name: Option<String>,
    /// The page key, as `LockAfter::locked_us`.
    pub(crate) locked_us: Option<i64>,
    /// Seconds since `locked_at`, by the database clock.
    pub(crate) held_s: Option<i64>,
    pub(crate) stale: bool,
}

const LOCK_COLUMNS: &str = "l.repository, r.name AS repo_name, l.branch, l.hash, l.path, l.owner, b.name AS branch_name, \
     (EXTRACT(EPOCH FROM l.locked_at) * 1000000)::bigint AS locked_us, \
     EXTRACT(EPOCH FROM now() - l.locked_at)::bigint AS held_s";

const LOCK_FROM: &str = "FROM lore.locks l \
     JOIN lore.repositories r ON r.id = l.repository AND r.granted \
     LEFT JOIN lore.branch_heads b ON b.repository = l.repository AND b.branch = l.branch";

/// `scope` as a condition on `$1` to `$4`.
fn scope_sql() -> String {
    format!(
        "($1::bytea IS NULL OR l.repository = $1) AND ($2::text IS NULL OR r.name = $2) \
         AND (NOT $3::boolean OR l.locked_at < now() - {STALE}) AND ($4::text IS NULL OR l.path ILIKE $4)"
    )
}

fn lock_row(row: &sqlx::postgres::PgRow) -> Result<LockRow, sqlx::Error> {
    Ok(LockRow {
        repository: repository_id(row.try_get("repository")?)?,
        repo_name: row.try_get("repo_name")?,
        branch: row.try_get("branch")?,
        hash: row.try_get("hash")?,
        path: row.try_get("path")?,
        owner: row.try_get("owner")?,
        branch_name: row.try_get("branch_name")?,
        locked_us: row.try_get("locked_us")?,
        held_s: row.try_get("held_s")?,
        stale: row.try_get("stale")?,
    })
}

/// Up to `limit` locks in `scope`, longest held first and those with no time last, then by
/// repository, branch and hash, after `after` in that order. No index on `lore.locks.locked_at`
/// or `path`: the order and the path search scan the scope's locks.
pub(crate) async fn locks(
    conn: &mut PgConnection,
    scope: &LockScope<'_>,
    after: Option<&LockAfter>,
    limit: i64,
) -> Result<Vec<LockRow>, sqlx::Error> {
    let sql = format!(
        "SELECT q.* FROM ( \
           SELECT {LOCK_COLUMNS}, COALESCE(l.locked_at < now() - {STALE}, false) AS stale \
           {LOCK_FROM} WHERE {} \
         ) q \
         WHERE (NOT $5::boolean \
           OR ($6::bigint IS NULL AND q.locked_us IS NULL \
                 AND (q.repository, q.branch, q.hash) > ($7::bytea, $8::bytea, $9::bytea)) \
           OR ($6::bigint IS NOT NULL AND (q.locked_us > $6 OR q.locked_us IS NULL \
                 OR (q.locked_us = $6 AND (q.repository, q.branch, q.hash) > ($7, $8, $9))))) \
         ORDER BY q.locked_us ASC NULLS LAST, q.repository, q.branch, q.hash \
         LIMIT $10",
        scope_sql()
    );
    let rows = sqlx::query(&sql)
        .bind(scope.repository.map(|id| &id[..]))
        .bind(scope.repo_name)
        .bind(scope.stale)
        .bind(scope.search.map(contains_pattern))
        .bind(after.is_some())
        .bind(after.and_then(|a| a.locked_us))
        .bind(after.map(|a| &a.repository[..]))
        .bind(after.map(|a| &a.branch[..]))
        .bind(after.map(|a| &a.hash[..]))
        .bind(limit)
        .fetch_all(&mut *conn)
        .await?;
    rows.iter().map(lock_row).collect()
}

/// The locks in `scope`, an exact `count(*)` as `locks` scans.
pub(crate) async fn lock_count(conn: &mut PgConnection, scope: &LockScope<'_>) -> Result<i64, sqlx::Error> {
    let sql = format!(
        "SELECT count(*) FROM lore.locks l JOIN lore.repositories r ON r.id = l.repository AND r.granted WHERE {}",
        scope_sql()
    );
    sqlx::query_scalar(&sql)
        .bind(scope.repository.map(|id| &id[..]))
        .bind(scope.repo_name)
        .bind(scope.stale)
        .bind(scope.search.map(contains_pattern))
        .fetch_one(&mut *conn)
        .await
}

/// The lock of a granted repository with these keys; `None` when there is none.
pub(crate) async fn lock(
    conn: &mut PgConnection,
    repository: &RepositoryId,
    branch: &[u8],
    hash: &[u8],
) -> Result<Option<LockRow>, sqlx::Error> {
    let sql = format!(
        "SELECT {LOCK_COLUMNS}, COALESCE(l.locked_at < now() - {STALE}, false) AS stale \
         {LOCK_FROM} WHERE l.repository = $1 AND l.branch = $2 AND l.hash = $3"
    );
    let row = sqlx::query(&sql).bind(&repository[..]).bind(branch).bind(hash).fetch_optional(&mut *conn).await?;
    row.as_ref().map(lock_row).transpose()
}

/// The distinct names of the granted repositories in name order, the Locks page's repository
/// filter options.
pub(crate) async fn granted_names(conn: &mut PgConnection) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT DISTINCT name FROM lore.repositories WHERE granted ORDER BY name").fetch_all(&mut *conn).await
}

fn repository_id(raw: Vec<u8>) -> Result<RepositoryId, sqlx::Error> {
    raw.try_into().map_err(|_| sqlx::Error::Decode("lore.repositories.id is not 16 bytes".into()))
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
