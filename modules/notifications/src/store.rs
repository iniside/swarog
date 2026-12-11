use notificationsapi::Notification;
use sqlx::{PgConnection, PgPool};

use crate::service::NewNotification;

/// "Invalid text representation": both id columns are `uuid` while the contract and the
/// event payloads carry `String`, so a malformed id arrives as this SQLSTATE from the
/// `$n::uuid` cast rather than as a match failure. Reads and the two owned mutations
/// answer "no such row"; `insert_tx` instead propagates it, and its caller answers
/// `Status::Invalid`.
pub(crate) fn is_invalid_uuid(e: &sqlx::Error) -> bool {
    matches!(e, sqlx::Error::Database(db) if db.code().as_deref() == Some("22P02"))
}

fn player_lock_key(player_id: &str) -> i64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let hex: Vec<u8> = player_id
        .bytes()
        .filter(u8::is_ascii_hexdigit)
        .map(|b| b.to_ascii_lowercase())
        .collect();
    let normalized: &[u8] = if hex.len() == 32 { &hex } else { player_id.as_bytes() };
    let mut h = OFFSET_BASIS;
    for b in b"notifications.player/".iter().copied().chain(normalized.iter().copied()) {
        h ^= b as u64;
        h = h.wrapping_mul(PRIME);
    }
    h as i64
}

/// `created_at`/`read_at` are rendered in SQL because the workspace's `sqlx` carries no
/// date/time feature: the columns arrive as text already in the contract's RFC3339 shape,
/// and the cursor codec's shape check (`service::is_cursor_time`) is pinned to it.
/// An unread row's `read_at` is the EMPTY STRING, which is the contract's "unread".
const COLS: &str = r#"id::text AS id_text, kind, title, body,
	     to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS created_text,
	     COALESCE(to_char(read_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), '') AS read_text,
	     actor_handle, repository, subject, number, file, line"#;

/// [`COLS`] read back through the page's `LEFT JOIN LATERAL`, NULL on the one row an empty
/// page returns.
const PAGE_COLS: &str = "p.id_text, p.kind, p.title, p.body, p.created_text, p.read_text, \
                         p.actor_handle, p.repository, p.subject, p.number, p.file, p.line";

type PageRow = (
    i64,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<i64>,
    Option<String>,
    Option<i64>,
);

fn page_row_to_notification(row: PageRow) -> Option<Notification> {
    let (
        _,
        id,
        kind,
        title,
        body,
        created_at,
        read_at,
        actor_handle,
        repository,
        subject,
        number,
        file,
        line,
    ) = row;
    Some(Notification {
        id: id?,
        kind: kind?,
        title: title?,
        body: body?,
        created_at: created_at?,
        read_at: read_at?,
        actor_handle: actor_handle?,
        repository: repository?,
        subject: subject?,
        number: number?,
        file: file?,
        line: line?,
    })
}

/// The `list` filters; the default filters nothing.
#[derive(Default)]
pub(crate) struct ListFilter<'a> {
    pub(crate) unread_only: bool,
    pub(crate) repository: &'a str,
    pub(crate) kind: &'a str,
}

/// The [`ListFilter`] predicate over `notifications.messages`, binding `$2` unread_only,
/// `$3` repository and `$4` kind (an empty string filters nothing). The list and
/// `mark_all_read` both splice it, so a screen marks exactly the rows it lists.
const LIST_FILTER_SQL: &str = "AND (NOT $2::boolean OR read_at IS NULL) \
                               AND ($3::text = '' OR repository = $3::text) \
                               AND ($4::text = '' OR kind = $4::text)";

/// Every write takes `&mut PgConnection`, never the pool, so one implementation serves a
/// pool-owned transaction and the event plane's HANDED delivery transaction alike; reads
/// use the pool.
pub(crate) struct Store {
    pub(crate) pool: PgPool,
}

impl Store {
    /// One page of a player's inbox, newest first, and the player's unread count over the
    /// whole inbox. `after` is the previous page's last
    /// `(created_at, id)`; the KEYSET tuple comparison — not `OFFSET` — is what keeps paging
    /// correct while rows are deleted underneath the client, and `(created_at, id)` breaks
    /// the tie on rows sharing a timestamp, which a bare `created_at <` would skip or repeat.
    ///
    /// The caller asks for `limit + 1`: the surplus row is how the page decides whether a
    /// `next_cursor` exists, with no second COUNT over a table that grows per player. The
    /// unread count rides the same statement: the page is a `LEFT JOIN LATERAL` on it, so an
    /// empty page still returns the one count row.
    ///
    /// A `player_id` that is not a uuid is an EMPTY inbox, not a 500 (wallet's
    /// `list_balances` convention): a dev/non-uuid identity owns no rows, which is the same
    /// answer the statement would give if it could run. The cursor halves cannot raise a cast
    /// error — [`crate::service::decode_cursor`] admits only a real calendar timestamp and
    /// the canonical uuid spelling — so this arm can only be `$1`.
    pub(crate) async fn page_by_player(
        &self,
        player_id: &str,
        filter: &ListFilter<'_>,
        after: Option<(&str, &str)>,
        limit: i64,
    ) -> Result<(Vec<Notification>, i64), sqlx::Error> {
        let keyset = if after.is_some() {
            "AND (created_at, id) < ($6::timestamptz, $7::uuid)"
        } else {
            ""
        };
        let sql = format!(
            "SELECT u.unread, {PAGE_COLS} \
               FROM (SELECT count(*) AS unread FROM notifications.messages \
                      WHERE player_id = $1::uuid AND read_at IS NULL) u \
               LEFT JOIN LATERAL ( \
                 SELECT created_at AS sort_at, id AS sort_id, {COLS} FROM notifications.messages \
                  WHERE player_id = $1::uuid \
                    {LIST_FILTER_SQL} \
                    {keyset} \
                  ORDER BY created_at DESC, id DESC LIMIT $5) p ON true \
              ORDER BY p.sort_at DESC, p.sort_id DESC"
        );
        let mut query = sqlx::query_as::<_, PageRow>(sqlx::AssertSqlSafe(sql))
            .bind(player_id)
            .bind(filter.unread_only)
            .bind(filter.repository)
            .bind(filter.kind)
            .bind(limit);
        if let Some((created_at, id)) = after {
            query = query.bind(created_at).bind(id);
        }
        match query.fetch_all(&self.pool).await {
            Ok(rows) => {
                let unread = rows.first().map_or(0, |row| row.0);
                Ok((rows.into_iter().filter_map(page_row_to_notification).collect(), unread))
            }
            Err(e) if is_invalid_uuid(&e) => Ok((Vec::new(), 0)),
            Err(e) => Err(e),
        }
    }

    /// Stamps every unread row of the player that `filter` lists ([`LIST_FILTER_SQL`], the
    /// predicate of [`Self::page_by_player`], so `unread_only` changes nothing here) at or
    /// older than `up_to`, on the same `(created_at, id)` keyset; `read_at IS NULL` leaves a row
    /// already read with its FIRST timestamp. A `player_id` that is not a uuid owns no rows;
    /// `up_to` comes from [`crate::service::decode_cursor`], so its casts cannot fail.
    pub(crate) async fn mark_all_read(
        &self,
        player_id: &str,
        filter: &ListFilter<'_>,
        up_to: (&str, &str),
    ) -> Result<(), sqlx::Error> {
        let sql = format!(
            "UPDATE notifications.messages SET read_at = now() \
              WHERE player_id = $1::uuid AND read_at IS NULL \
                {LIST_FILTER_SQL} \
                AND (created_at, id) <= ($5::timestamptz, $6::uuid)"
        );
        let res = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(player_id)
            .bind(filter.unread_only)
            .bind(filter.repository)
            .bind(filter.kind)
            .bind(up_to.0)
            .bind(up_to.1)
            .execute(&self.pool)
            .await;
        match res {
            Ok(_) => Ok(()),
            Err(e) if is_invalid_uuid(&e) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// `COALESCE(read_at, now())` keeps the FIRST read timestamp, so a replay answers with
    /// the same state — that is what licenses `#[retry_safe]` on the contract method.
    ///
    /// `player_id` is part of the predicate, never checked afterwards: a row belonging to
    /// another player must be indistinguishable from an absent one (see
    /// [`crate::service::NOT_FOUND`]).
    pub(crate) async fn mark_read_owned_tx(
        &self,
        conn: &mut PgConnection,
        id: &str,
        player_id: &str,
    ) -> Result<bool, sqlx::Error> {
        let res = sqlx::query_scalar::<_, i32>(
            "UPDATE notifications.messages SET read_at = COALESCE(read_at, now()) \
              WHERE id = $1::uuid AND player_id = $2::uuid RETURNING 1",
        )
        .bind(id)
        .bind(player_id)
        .fetch_optional(&mut *conn)
        .await;
        match res {
            Ok(row) => Ok(row.is_some()),
            Err(e) if is_invalid_uuid(&e) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Ownership rides in the predicate, for the reason in [`Store::mark_read_owned_tx`].
    pub(crate) async fn delete_owned_tx(
        &self,
        conn: &mut PgConnection,
        id: &str,
        player_id: &str,
    ) -> Result<bool, sqlx::Error> {
        let res = sqlx::query_scalar::<_, i32>(
            "DELETE FROM notifications.messages \
              WHERE id = $1::uuid AND player_id = $2::uuid RETURNING 1",
        )
        .bind(id)
        .bind(player_id)
        .fetch_optional(&mut *conn)
        .await;
        match res {
            Ok(row) => Ok(row.is_some()),
            Err(e) if is_invalid_uuid(&e) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Appends one row and returns its DB-canonical `(id, player_id)`, or `None` when the
    /// partial unique index already holds `source_event_id`.
    ///
    /// `player_id` comes BACK from the statement rather than being echoed from the argument
    /// because `$1::uuid` is a tolerant cast: an uppercase, braced or unhyphenated spelling
    /// addresses the same row, and only the value the column holds is the canonical one
    /// every other process spells the player by.
    ///
    /// `ON CONFLICT` is not defensive: without it an operator re-drive raises 23505, the
    /// durable handler returns `Err`, and the plane backs off and PAUSES the subscription —
    /// every player's inbox goes offline rather than one duplicate row being skipped. The
    /// `WHERE` clause is repeated verbatim from the index because Postgres cannot infer a
    /// PARTIAL unique index without it.
    ///
    /// Both writers supply a key — the fan-in its `event_id`, the operator form its minted
    /// one — so two hand-sent messages are two rows because two renders mint two keys, not
    /// because either is keyless. `NULLIF` survives as the class fail-safe under
    /// [`crate::service::validate_new`], which REFUSES a keyless write: a NULL here would
    /// opt its row out of the partial index and dedup nothing at all. A `player_id` that is
    /// not a uuid is 22P02
    /// here, NOT a silently-written row; the caller
    /// ([`crate::service::Service::deliver_on`]) turns it into a data-quality rejection.
    ///
    /// `created_at` is stamped HERE, not by the column's `DEFAULT now()`: `now()` is the
    /// start of the inserting transaction, so a delivery that began before another one but
    /// committed after it would sort below a row a screen already listed, and
    /// `mark_all_read` and keyset paging would pass over it. The caller holds
    /// [`Store::lock_player_tx`], so every earlier row of the player is committed and seen
    /// here: `clock_timestamp()`, raised to one microsecond past the player's newest row,
    /// sorts each row above every row committed before it.
    pub(crate) async fn insert_tx(
        &self,
        conn: &mut PgConnection,
        n: &NewNotification<'_>,
    ) -> Result<Option<(String, String)>, sqlx::Error> {
        sqlx::query_as(
            "INSERT INTO notifications.messages \
                 (id, player_id, kind, title, body, source_event_id, \
                  actor_handle, repository, subject, number, file, line, created_at) \
             VALUES (gen_random_uuid(), $1::uuid, $2, $3, $4, NULLIF($5, ''), \
                     $6, $7, $8, $9, $10, $11, \
                     greatest(clock_timestamp(), \
                              (SELECT max(created_at) + interval '1 microsecond' \
                                 FROM notifications.messages WHERE player_id = $1::uuid))) \
             ON CONFLICT (source_event_id) WHERE source_event_id IS NOT NULL DO NOTHING \
             RETURNING id::text, player_id::text",
        )
        .bind(n.player_id)
        .bind(n.kind)
        .bind(n.title)
        .bind(n.body)
        .bind(n.source_event_id)
        .bind(n.actor_handle)
        .bind(n.repository)
        .bind(n.subject)
        .bind(n.number)
        .bind(n.file)
        .bind(n.line)
        .fetch_optional(&mut *conn)
        .await
    }

    pub(crate) async fn lock_player_tx(
        &self,
        conn: &mut PgConnection,
        player_id: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(player_lock_key(player_id))
            .execute(&mut *conn)
            .await?;
        Ok(())
    }

    /// `true` once this player's deletion tombstone is committed. A plain read: its caller
    /// holds [`Store::lock_player_tx`] first, so the sweep either committed before the read
    /// or waits for the caller's transaction.
    pub(crate) async fn is_player_purged_tx(
        &self,
        conn: &mut PgConnection,
        player_id: &str,
    ) -> Result<bool, sqlx::Error> {
        let found: Option<i32> = sqlx::query_scalar(
            "SELECT 1 FROM notifications.purged_players WHERE player_id = $1::uuid",
        )
        .bind(player_id)
        .fetch_optional(&mut *conn)
        .await?;
        Ok(found.is_some())
    }

    /// The purge backlog: tombstones the sweep still owes work
    /// on, and the oldest one's UTC day `YYYY-MM-DD` (`""` when nothing is outstanding).
    /// `purged_players_pending_idx` serves the predicate, so the cost tracks
    /// outstanding work rather than the permanent row per deleted player.
    pub(crate) async fn pending_purges(&self) -> Result<(i64, String), sqlx::Error> {
        let (count, oldest) = sqlx::query_as::<_, (i64, Option<String>)>(
            "SELECT count(*)::bigint, to_char(min(created_at) AT TIME ZONE 'UTC', 'YYYY-MM-DD') \
             FROM notifications.purged_players WHERE swept_at IS NULL",
        )
        .fetch_one(&self.pool)
        .await?;
        Ok((count, oldest.unwrap_or_default()))
    }

    pub(crate) async fn plant_purged_player_tx(
        &self,
        conn: &mut PgConnection,
        player_id: &str,
        handle: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO notifications.purged_players (player_id, handle) VALUES ($1::uuid, $2) \
             ON CONFLICT DO NOTHING",
        )
        .bind(player_id)
        .bind(handle)
        .execute(&mut *conn)
        .await?;
        Ok(())
    }

    /// `(messages, unread)` for one player: `notifications_inbox_idx` leads with
    /// `player_id`, so both aggregates read one player's rows.
    ///
    /// A `player_id` the cast rejects is an EMPTY inbox, as [`Store::page_by_player`] answers
    /// it, so the Inbox tab's meta and its entries agree.
    pub(crate) async fn player_stats(&self, player_id: &str) -> Result<(i64, i64), sqlx::Error> {
        let res = sqlx::query_as::<_, (i64, i64)>(
            "SELECT count(*), count(*) FILTER (WHERE read_at IS NULL) \
               FROM notifications.messages WHERE player_id = $1::uuid",
        )
        .bind(player_id)
        .fetch_one(&self.pool)
        .await;
        match res {
            Ok(pair) => Ok(pair),
            Err(e) if is_invalid_uuid(&e) => Ok((0, 0)),
            Err(e) => Err(e),
        }
    }

    /// True iff the row `source_event_id` already holds is the message the caller just tried
    /// to write. `player_id` is compared THROUGH the same `::uuid` cast the insert used, so a
    /// resubmit spelling the id differently still matches the row it produced.
    ///
    /// Answers the question `ON CONFLICT DO NOTHING` erases: a repeat of one form and an
    /// edited form resubmitted under its old key are the same SQL outcome and must not be
    /// the same operator outcome.
    pub(crate) async fn matches_tx(
        &self,
        conn: &mut PgConnection,
        player_id: &str,
        kind: &str,
        title: &str,
        body: &str,
        source_event_id: &str,
    ) -> Result<bool, sqlx::Error> {
        let row = sqlx::query_scalar::<_, i32>(
            "SELECT 1 FROM notifications.messages \
              WHERE source_event_id = $5 AND player_id = $1::uuid \
                AND kind = $2 AND title = $3 AND body = $4",
        )
        .bind(player_id)
        .bind(kind)
        .bind(title)
        .bind(body)
        .bind(source_event_id)
        .fetch_optional(&mut *conn)
        .await?;
        Ok(row.is_some())
    }
}
