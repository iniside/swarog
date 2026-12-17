//! The SQL the lorehub pages read: the Repositories tiles, table, nav counter and search, a
//! repository's page head, Branches tab and Protection form, the Locks tables, and the Events
//! timelines and counts, all from lorehub's own tables. Each function is one statement on the caller's connection and writes
//! nothing (the provider writes no lorehub table). Times and ages come from the database clock.

use lorehubevents::{BRANCH_CREATED, BRANCH_DELETED, BRANCH_PUSHED, LOCK_CHANGED};
use sqlx::{PgConnection, Row};

use crate::store::RepositoryId;

/// A lock older than this is stale; a lock with no `locked_at` never is. `lorehubapi::STALE_LOCK_DAYS`
/// days, which a test pins.
pub(crate) const STALE: &str = "interval '14 days'";

/// An event `e` of a granted repository: an unregistered repository's events outlive its row,
/// since `lorehub.events` has no foreign key.
const GRANTED_EVENT: &str = "EXISTS (SELECT 1 FROM lorehub.repositories r WHERE r.id = e.repository AND r.granted)";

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

/// None of these counts has an index to use: `lorehub.repositories` has none on `granted` or
/// `registered_at`, `lorehub.locks` none on `locked_at`, and no index on `lorehub.events` leads
/// with `topic` or covers every topic by `at`, so each is an exact `count(*)`.
pub(crate) async fn tiles(conn: &mut PgConnection, topic: &str) -> Result<Tiles, sqlx::Error> {
    let sql = format!(
        "SELECT \
           (SELECT count(*) FROM lorehub.repositories WHERE granted) AS repositories, \
           (SELECT count(*) FROM lorehub.repositories \
              WHERE granted AND registered_at >= date_trunc('month', now())) AS created, \
           (SELECT count(*) FROM lorehub.locks l \
              JOIN lorehub.repositories r ON r.id = l.repository AND r.granted) AS locks, \
           (SELECT count(*) FROM lorehub.locks l \
              JOIN lorehub.repositories r ON r.id = l.repository AND r.granted \
              WHERE l.locked_at < now() - {STALE}) AS stale, \
           (SELECT count(*) FROM lorehub.events e \
              WHERE e.topic = $1 AND e.at > now() - interval '24 hours' AND {GRANTED_EVENT}) AS pushes, \
           ARRAY( \
             SELECT count(e.id) FROM generate_series(7, 0, -1) AS b(n) \
             LEFT JOIN lorehub.events e ON e.topic = $1 AND {GRANTED_EVENT} \
               AND e.at > now() - (b.n + 1) * interval '3 hours' \
               AND e.at <= now() - b.n * interval '3 hours' \
             GROUP BY b.n ORDER BY b.n DESC \
           ) AS spark"
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(topic)
        .fetch_one(&mut *conn)
        .await?;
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
    sqlx::query_scalar("SELECT count(*) FROM lorehub.repositories WHERE granted")
        .fetch_one(&mut *conn)
        .await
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
    /// The user id the stream's push event named; `None` exactly when `last_push_ago_s` is.
    pub(crate) pusher: Option<String>,
    pub(crate) branches: i64,
    pub(crate) locks: i64,
    pub(crate) stale_locks: i64,
}

/// What the table asks for.
#[derive(Clone, Debug)]
pub(crate) struct RepoQuery<'a> {
    /// Text the name contains, case-insensitively.
    pub(crate) search: Option<&'a str>,
    pub(crate) locks: LockFilter,
    pub(crate) after: Option<&'a After>,
    pub(crate) limit: i64,
}

/// Up to `limit` granted repositories ordered by the row's last push (newest first, never-pushed
/// last), then name, then id, after `after` in that order. The name search scans: no index serves
/// `ILIKE '%...%'` on `lorehub.repositories.name`.
pub(crate) async fn repositories(conn: &mut PgConnection, q: &RepoQuery<'_>) -> Result<Vec<RepoRow>, sqlx::Error> {
    let sql = format!(
        "SELECT q.id, q.name, q.last_us, q.ago_s, q.actor, q.branches, q.locks, q.stale FROM ( \
           SELECT r.id, r.name, \
             (EXTRACT(EPOCH FROM r.last_push_at) * 1000000)::bigint AS last_us, \
             EXTRACT(EPOCH FROM now() - r.last_push_at)::bigint AS ago_s, r.last_push_by AS actor, \
             (SELECT count(*) FROM lorehub.branch_heads b WHERE b.repository = r.id) AS branches, \
             (SELECT count(*) FROM lorehub.locks l WHERE l.repository = r.id) AS locks, \
             (SELECT count(*) FROM lorehub.locks l \
                WHERE l.repository = r.id AND l.locked_at < now() - {STALE}) AS stale \
           FROM lorehub.repositories r \
           WHERE r.granted AND ($1::text IS NULL OR r.name ILIKE $1) \
         ) q \
         WHERE ($2::text IS NULL OR ($2 = 'with' AND q.locks > 0) OR ($2 = 'without' AND q.locks = 0)) \
           AND (NOT $3::boolean \
             OR ($4::bigint IS NULL AND q.last_us IS NULL AND (q.name, q.id) > ($5::text, $6::bytea)) \
             OR ($4::bigint IS NOT NULL AND (q.last_us < $4 OR q.last_us IS NULL \
                   OR (q.last_us = $4 AND (q.name, q.id) > ($5::text, $6::bytea))))) \
         ORDER BY q.last_us DESC NULLS LAST, q.name, q.id \
         LIMIT $7"
    );
    let locks = match q.locks {
        LockFilter::Any => None,
        LockFilter::With => Some("with"),
        LockFilter::Without => Some("without"),
    };
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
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
    /// The principal that registered it: a user id or a service client id.
    pub(crate) registered_by: String,
    /// `registered_at` in UTC, `YYYY-MM-DD HH:MM UTC`.
    pub(crate) registered_at: String,
    /// Seconds since the last push, by the database clock.
    pub(crate) last_push_ago_s: Option<i64>,
    /// The user id the stream's push event named; `None` exactly when `last_push_ago_s` is.
    pub(crate) pusher: Option<String>,
}

/// The granted repository `id` with the last push its row keeps; `None` for an unknown or
/// pending one.
pub(crate) async fn repository(conn: &mut PgConnection, id: &RepositoryId) -> Result<Option<RepoDetail>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT r.name, r.registered_by, \
           to_char(r.registered_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI \"UTC\"') AS registered_at, \
           EXTRACT(EPOCH FROM now() - r.last_push_at)::bigint AS ago_s, r.last_push_by AS actor \
         FROM lorehub.repositories r \
         WHERE r.id = $1 AND r.granted",
    )
    .bind(&id[..])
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
    sqlx::query_scalar("SELECT count(*) FROM lorehub.branch_heads WHERE repository = $1")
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
    /// `lorehub.locks` rows on the branch.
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
        "lorehub.branch_pushed"
    };
}
macro_rules! created_topic {
    () => {
        "lorehub.branch_created"
    };
}

#[cfg(test)]
pub(crate) const PUSHED_TOPIC: &str = pushed_topic!();
#[cfg(test)]
pub(crate) const CREATED_TOPIC: &str = created_topic!();

/// Each branch's push and creation events in time order; `migrate` creates it.
pub(crate) const BRANCH_DATED_INDEX_DDL: &str = concat!(
    "CREATE INDEX events_branch_dated_idx ON lorehub.events (repository, branch, at, id) \
     WHERE topic IN ('",
    pushed_topic!(),
    "', '",
    created_topic!(),
    "')"
);

pub(crate) const BRANCHES_SQL: &str = concat!(
    "SELECT b.branch, b.name, b.head, u.ago_s, u.actor, \
       (SELECT count(*) FROM lorehub.locks l WHERE l.repository = b.repository AND l.branch = b.branch) AS locks \
     FROM lorehub.branch_heads b \
     LEFT JOIN LATERAL ( \
       SELECT EXTRACT(EPOCH FROM now() - e.at)::bigint AS ago_s, \
              CASE WHEN e.topic = '",
    pushed_topic!(),
    "' THEN e.actor END AS actor \
       FROM lorehub.events e \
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
/// `lorehub.branch_heads.name`. Each row's newest push or creation is the first entry of a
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
    sqlx::query_scalar("SELECT DISTINCT name FROM lorehub.branch_heads WHERE repository = $1 ORDER BY name")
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
        "SELECT name FROM lorehub.branch_heads WHERE repository = $1 \
         ORDER BY (name IS NOT DISTINCT FROM $2) DESC, name, branch LIMIT 1",
    )
    .bind(&id[..])
    .bind(wanted)
    .fetch_optional(&mut *conn)
    .await
}

/// The ids of the branches of repository `id` named `name`, in id order.
pub(crate) async fn branch_ids(
    conn: &mut PgConnection,
    id: &RepositoryId,
    name: &str,
) -> Result<Vec<Vec<u8>>, sqlx::Error> {
    sqlx::query_scalar("SELECT branch FROM lorehub.branch_heads WHERE repository = $1 AND name = $2 ORDER BY branch")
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
           (SELECT count(*) FROM lorehub.branch_heads b WHERE b.repository = r.id) AS branches, \
           (SELECT count(*) FROM lorehub.locks l WHERE l.repository = r.id) AS locks \
         FROM lorehub.repositories r \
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
pub(crate) async fn names(
    conn: &mut PgConnection,
    ids: &[RepositoryId],
) -> Result<Vec<(RepositoryId, String)>, sqlx::Error> {
    let ids: Vec<Vec<u8>> = ids.iter().map(|id| id.to_vec()).collect();
    let rows = sqlx::query("SELECT id, name FROM lorehub.repositories WHERE granted AND id = ANY($1)")
        .bind(&ids)
        .fetch_all(&mut *conn)
        .await?;
    rows.iter()
        .map(|row| Ok((repository_id(row.try_get("id")?)?, row.try_get("name")?)))
        .collect()
}

/// Which locks of granted repositories a Locks table or its count covers.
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
    /// The locks of the branches with this name in `lorehub.branch_heads`, the user `lorehub.locks`
    /// filter; a lock whose branch has no row there is never in it.
    pub(crate) branch_name: Option<&'a str>,
    /// The locks this owner holds, the user `lorehub.myLocks` page's.
    pub(crate) owner: Option<&'a str>,
    /// The locks of these repositories only, the repositories the caller of `lorehub.myLocks` reads.
    pub(crate) repositories: Option<&'a [RepositoryId]>,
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
    /// `None` when `lorehub.branch_heads` has no row for the branch.
    pub(crate) branch_name: Option<String>,
    /// The page key, as `LockAfter::locked_us`.
    pub(crate) locked_us: Option<i64>,
    /// Seconds since `locked_at`, by the database clock.
    pub(crate) held_s: Option<i64>,
    /// `locked_at` as RFC3339 in UTC, to the microsecond.
    pub(crate) locked_at: Option<String>,
    pub(crate) stale: bool,
}

const LOCK_COLUMNS: &str =
    "l.repository, r.name AS repo_name, l.branch, l.hash, l.path, l.owner, b.name AS branch_name, \
     (EXTRACT(EPOCH FROM l.locked_at) * 1000000)::bigint AS locked_us, \
     EXTRACT(EPOCH FROM now() - l.locked_at)::bigint AS held_s, \
     to_char(l.locked_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS locked_at";

const LOCK_FROM: &str = "FROM lorehub.locks l \
     JOIN lorehub.repositories r ON r.id = l.repository AND r.granted \
     LEFT JOIN lorehub.branch_heads b ON b.repository = l.repository AND b.branch = l.branch";

/// `scope` as a condition on `$1` to `$7`, bound by [`bind_scope`], over [`LOCK_FROM`].
fn scope_sql() -> String {
    format!(
        "($1::bytea IS NULL OR l.repository = $1) AND ($2::text IS NULL OR r.name = $2) \
         AND (NOT $3::boolean OR l.locked_at < now() - {STALE}) AND ($4::text IS NULL OR l.path ILIKE $4) \
         AND ($5::text IS NULL OR b.name = $5) AND ($6::text IS NULL OR l.owner = $6) \
         AND ($7::bytea[] IS NULL OR l.repository = ANY($7))"
    )
}

/// Binds `scope` as `$1` to `$7` of [`scope_sql`].
fn bind_scope<'q>(
    query: sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments>,
    scope: &LockScope<'q>,
) -> sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments> {
    let repositories: Option<Vec<Vec<u8>>> = scope.repositories.map(|ids| ids.iter().map(|id| id.to_vec()).collect());
    query
        .bind(scope.repository.map(|id| &id[..]))
        .bind(scope.repo_name)
        .bind(scope.stale)
        .bind(scope.search.map(contains_pattern))
        .bind(scope.branch_name)
        .bind(scope.owner)
        .bind(repositories)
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
        locked_at: row.try_get("locked_at")?,
        stale: row.try_get("stale")?,
    })
}

/// Up to `limit` locks in `scope`, longest held first and those with no time last, then by
/// repository, branch and hash, after `after` in that order. No index on `lorehub.locks.locked_at`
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
         WHERE (NOT $8::boolean \
           OR ($9::bigint IS NULL AND q.locked_us IS NULL \
                 AND (q.repository, q.branch, q.hash) > ($10::bytea, $11::bytea, $12::bytea)) \
           OR ($9::bigint IS NOT NULL AND (q.locked_us > $9 OR q.locked_us IS NULL \
                 OR (q.locked_us = $9 AND (q.repository, q.branch, q.hash) > ($10, $11, $12))))) \
         ORDER BY q.locked_us ASC NULLS LAST, q.repository, q.branch, q.hash \
         LIMIT $13",
        scope_sql()
    );
    let rows = bind_scope(sqlx::query(sqlx::AssertSqlSafe(sql)), scope)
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
    let sql = format!("SELECT count(*) {LOCK_FROM} WHERE {}", scope_sql());
    let row = bind_scope(sqlx::query(sqlx::AssertSqlSafe(sql)), scope)
        .fetch_one(&mut *conn)
        .await?;
    row.try_get(0)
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
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(&repository[..])
        .bind(branch)
        .bind(hash)
        .fetch_optional(&mut *conn)
        .await?;
    row.as_ref().map(lock_row).transpose()
}

/// The rows of the locks `keys` name that a granted repository still holds, in no order.
pub(crate) async fn locks_by_key(
    conn: &mut PgConnection,
    keys: &[(RepositoryId, Vec<u8>, Vec<u8>)],
) -> Result<Vec<LockRow>, sqlx::Error> {
    let sql = format!(
        "SELECT {LOCK_COLUMNS}, COALESCE(l.locked_at < now() - {STALE}, false) AS stale {LOCK_FROM} \
         JOIN UNNEST($1::bytea[], $2::bytea[], $3::bytea[]) AS k(repository, branch, hash) \
         ON k.repository = l.repository AND k.branch = l.branch AND k.hash = l.hash"
    );
    let repositories: Vec<Vec<u8>> = keys.iter().map(|(repository, _, _)| repository.to_vec()).collect();
    let branches: Vec<Vec<u8>> = keys.iter().map(|(_, branch, _)| branch.clone()).collect();
    let hashes: Vec<Vec<u8>> = keys.iter().map(|(_, _, hash)| hash.clone()).collect();
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(repositories)
        .bind(branches)
        .bind(hashes)
        .fetch_all(&mut *conn)
        .await?;
    rows.iter().map(lock_row).collect()
}

/// The distinct names of the granted repositories in name order, the Locks page's repository
/// filter options.
pub(crate) async fn granted_names(conn: &mut PgConnection) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT DISTINCT name FROM lorehub.repositories WHERE granted ORDER BY name")
        .fetch_all(&mut *conn)
        .await
}

/// The Events timeline's type filter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EventKind {
    Push,
    /// A branch created or deleted.
    Branch,
    /// A lock taken.
    Lock,
    /// A lock released.
    Unlock,
}

impl EventKind {
    /// The topics it keeps and, for a lock change, whether the lock was taken.
    fn filter(self) -> (Vec<String>, Option<bool>) {
        let topics = |types: &[&str]| types.iter().map(|t| t.to_string()).collect();
        match self {
            EventKind::Push => (topics(&[BRANCH_PUSHED.topic()]), None),
            EventKind::Branch => (topics(&[BRANCH_CREATED.topic(), BRANCH_DELETED.topic()]), None),
            EventKind::Lock => (topics(&[LOCK_CHANGED.topic()]), Some(true)),
            EventKind::Unlock => (topics(&[LOCK_CHANGED.topic()]), Some(false)),
        }
    }
}

/// Where an older Events page starts: before the event with these keys, newest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EventBefore {
    /// `at` in microseconds since the epoch.
    pub(crate) at_us: i64,
    pub(crate) id: i64,
}

/// One `lorehub.events` row with the summary fields a timeline entry draws; a field the topic's
/// summary lacks is `None`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EventRow {
    pub(crate) id: i64,
    /// RFC 3339, UTC.
    pub(crate) at: String,
    /// The page key, as `EventBefore::at_us`.
    pub(crate) at_us: i64,
    pub(crate) repository: RepositoryId,
    pub(crate) topic: String,
    pub(crate) actor: Option<String>,
    pub(crate) branch: Option<Vec<u8>>,
    /// The summary's branch name, else the branch's name in `lorehub.branch_heads`.
    pub(crate) branch_name: Option<String>,
    pub(crate) path: Option<String>,
    pub(crate) owner: Option<String>,
    pub(crate) locked: Option<bool>,
    pub(crate) head: Option<String>,
    pub(crate) previous_head: Option<String>,
    pub(crate) last_head: Option<String>,
    pub(crate) change: Option<String>,
}

/// Up to `limit` events of granted repositories, newest first, of one repository or all, of
/// `kind` or every kind, before `before`.
pub(crate) async fn events(
    conn: &mut PgConnection,
    repository: Option<&RepositoryId>,
    kind: Option<EventKind>,
    before: Option<&EventBefore>,
    limit: i64,
) -> Result<Vec<EventRow>, sqlx::Error> {
    let (topics, locked) = match kind.map(EventKind::filter) {
        Some((topics, locked)) => (Some(topics), locked),
        None => (None, None),
    };
    let sql = format!(
        "SELECT e.id, to_char(e.at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS at, \
           (EXTRACT(EPOCH FROM e.at) * 1000000)::bigint AS at_us, e.repository, e.topic, e.actor, e.branch, \
           COALESCE(e.summary->>'branch_name', b.name) AS branch_name, e.summary->>'path' AS path, \
           e.summary->>'owner' AS owner, (e.summary->>'locked')::boolean AS locked, e.summary->>'head' AS head, \
           e.summary->>'previous_head' AS previous_head, e.summary->>'last_head' AS last_head, \
           e.summary->>'change' AS change \
         FROM lorehub.events e \
         LEFT JOIN lorehub.branch_heads b ON b.repository = e.repository AND b.branch = e.branch \
         WHERE {GRANTED_EVENT} AND ($1::bytea IS NULL OR e.repository = $1) \
           AND ($2::text[] IS NULL OR e.topic = ANY($2)) \
           AND ($3::boolean IS NULL OR (e.summary->>'locked')::boolean = $3) \
           AND ($4::bigint IS NULL \
             OR (e.at, e.id) < ('epoch'::timestamptz + $4::bigint * interval '1 microsecond', $5::bigint)) \
         ORDER BY e.at DESC, e.id DESC \
         LIMIT $6"
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(repository.map(|id| &id[..]))
        .bind(topics)
        .bind(locked)
        .bind(before.map(|b| b.at_us))
        .bind(before.map(|b| b.id))
        .bind(limit)
        .fetch_all(&mut *conn)
        .await?;
    rows.iter()
        .map(|row| {
            Ok(EventRow {
                id: row.try_get("id")?,
                at: row.try_get("at")?,
                at_us: row.try_get("at_us")?,
                repository: repository_id(row.try_get("repository")?)?,
                topic: row.try_get("topic")?,
                actor: row.try_get("actor")?,
                branch: row.try_get("branch")?,
                branch_name: row.try_get("branch_name")?,
                path: row.try_get("path")?,
                owner: row.try_get("owner")?,
                locked: row.try_get("locked")?,
                head: row.try_get("head")?,
                previous_head: row.try_get("previous_head")?,
                last_head: row.try_get("last_head")?,
                change: row.try_get("change")?,
            })
        })
        .collect()
}

/// The events of granted repositories in the last 24 hours, by kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct EventCounts {
    pub(crate) pushes: i64,
    pub(crate) created: i64,
    pub(crate) deleted: i64,
    /// Locks taken.
    pub(crate) taken: i64,
    /// Locks released.
    pub(crate) released: i64,
}

pub(crate) async fn event_counts(conn: &mut PgConnection) -> Result<EventCounts, sqlx::Error> {
    let sql = format!(
        "SELECT count(*) FILTER (WHERE e.topic = $1) AS pushes, \
           count(*) FILTER (WHERE e.topic = $2) AS created, \
           count(*) FILTER (WHERE e.topic = $3) AS deleted, \
           count(*) FILTER (WHERE e.topic = $4 AND (e.summary->>'locked')::boolean) AS taken, \
           count(*) FILTER (WHERE e.topic = $4 AND NOT (e.summary->>'locked')::boolean) AS released \
         FROM lorehub.events e WHERE e.at > now() - interval '24 hours' AND {GRANTED_EVENT}"
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(BRANCH_PUSHED.topic())
        .bind(BRANCH_CREATED.topic())
        .bind(BRANCH_DELETED.topic())
        .bind(LOCK_CHANGED.topic())
        .fetch_one(&mut *conn)
        .await?;
    Ok(EventCounts {
        pushes: row.try_get("pushes")?,
        created: row.try_get("created")?,
        deleted: row.try_get("deleted")?,
        taken: row.try_get("taken")?,
        released: row.try_get("released")?,
    })
}

fn repository_id(raw: Vec<u8>) -> Result<RepositoryId, sqlx::Error> {
    raw.try_into()
        .map_err(|_| sqlx::Error::Decode("lorehub.repositories.id is not 16 bytes".into()))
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
