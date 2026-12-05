use opsapi::Error;
use pgpipe::deadpool_postgres::PoolError;
use pgpipe::tokio_postgres::error::{DbError, SqlState};
use pgpipe::tokio_postgres::types::Type;
use pgpipe::tokio_postgres::Row;
use pgpipe::Pipe;
use sqlx::{PgConnection, PgPool};
use storageapi::{
    ObjectSummary, StorageObject, ACL_PUBLIC_READ, MAX_COLLECTION_BYTES, MAX_KEY_BYTES,
    MAX_OBJECTS_PER_OWNER,
};

use crate::service::encode_admin_cursor;

/// The DDL below writes [`MAX_COLLECTION_BYTES`]/[`MAX_KEY_BYTES`] a second time, in SQL,
/// and [`db_verdict`] words a `23514` with the RUST cap: a const raised past its CHECK would
/// answer an over-cap input with a limit it never had.
const _: () = assert!(MAX_COLLECTION_BYTES == 64 && MAX_KEY_BYTES == 128);

/// Plain `uuid` owner column, no cross-module FK (constraint #10): the relation to
/// `accounts` is a bare id.
///
/// `storage_value_len_check` measures NORMALIZED jsonb text — whitespace dropped, keys
/// reordered, escapes and numbers rewritten — while `storageapi::MAX_VALUE_BYTES` measures
/// the caller's input string. They are different byte strings, so this CHECK is a BACKSTOP
/// at a deliberately different number, never a twin of the Rust cap, and it is deliberately
/// absent from [`COLUMN_CAPS`].
///
/// `collection` and `key` sit in the primary key, a btree, so an uncapped value raises
/// `54000` — an unmappable 500 where the contract promises 400. Their CHECKs pair with
/// [`COLLECTION_CAP`]/[`KEY_CAP`], which word the Rust and the DB verdict identically.
///
/// `storage.create_object` is create in one statement: owner lock, tombstone, count, insert,
/// in that order. It is VOLATILE, so each statement inside it takes a fresh READ COMMITTED
/// snapshot and the tombstone check and the count see what the sweep or an earlier create
/// committed before the lock was granted: an insert admitted past a committed tombstone is an
/// object nothing collects, because the sweep has no second pass. The cap is a parameter,
/// never a second literal.
pub(crate) const SCHEMA_DDL: &str = r#"
CREATE SCHEMA IF NOT EXISTS storage;
CREATE TABLE IF NOT EXISTS storage.objects (
    owner_id   uuid        NOT NULL,
    collection text        NOT NULL,
    key        text        NOT NULL,
    value      jsonb       NOT NULL,
    version    bigint      NOT NULL DEFAULT 1,
    acl        text        NOT NULL DEFAULT 'private',
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (owner_id, collection, key),
    CONSTRAINT storage_collection_len_check CHECK (octet_length(collection) <= 64),
    CONSTRAINT storage_key_len_check        CHECK (octet_length(key)        <= 128),
    CONSTRAINT storage_value_len_check      CHECK (octet_length(value::text) <= 131072),
    CONSTRAINT storage_acl_check            CHECK (acl IN ('private','public_read'))
);
CREATE TABLE IF NOT EXISTS storage.purged_players (
    player_id  uuid PRIMARY KEY,
    handle     text NOT NULL DEFAULT '',
    created_at timestamptz NOT NULL DEFAULT now(),
    swept_at   timestamptz
);
CREATE OR REPLACE FUNCTION storage.create_object(
    p_owner_key bigint, p_owner uuid, p_collection text, p_key text, p_value jsonb,
    p_acl text, p_cap bigint)
RETURNS TABLE(out_outcome text, out_version bigint)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_version bigint;
BEGIN
    PERFORM pg_advisory_xact_lock(p_owner_key);
    IF EXISTS (SELECT 1 FROM storage.purged_players WHERE player_id = p_owner) THEN
        RETURN QUERY SELECT 'purged'::text, NULL::bigint;
        RETURN;
    END IF;
    IF (SELECT count(*) FROM storage.objects WHERE owner_id = p_owner) >= p_cap THEN
        RETURN QUERY SELECT 'cap'::text, NULL::bigint;
        RETURN;
    END IF;
    INSERT INTO storage.objects AS o (owner_id, collection, key, value, acl)
    VALUES (p_owner, p_collection, p_key, p_value, p_acl)
    ON CONFLICT DO NOTHING
    RETURNING o.version INTO v_version;
    IF NOT FOUND THEN
        RETURN QUERY SELECT 'taken'::text, NULL::bigint;
        RETURN;
    END IF;
    RETURN QUERY SELECT 'created'::text, v_version;
END;
$$;"#;

/// One caller-authored text column: the caller-facing name, the byte ceiling checked in
/// Rust before the statement, and the named column CHECK that backstops it. ONE table
/// feeds both the pre-check and [`db_verdict`]'s 23514 mapping, so the Rust verdict and
/// the DB's cannot word one limit two ways.
pub(crate) struct ColumnCap {
    pub(crate) what: &'static str,
    pub(crate) max_bytes: usize,
    pub(crate) constraint: &'static str,
}

pub(crate) const COLLECTION_CAP: ColumnCap = ColumnCap {
    what: "collection",
    max_bytes: MAX_COLLECTION_BYTES,
    constraint: "storage_collection_len_check",
};
pub(crate) const KEY_CAP: ColumnCap = ColumnCap {
    what: "key",
    max_bytes: MAX_KEY_BYTES,
    constraint: "storage_key_len_check",
};

/// `storage_value_len_check` is deliberately NOT here: it counts a different byte string
/// (normalized jsonb) than `storageapi::MAX_VALUE_BYTES` does, so pairing the two numbers
/// would state a limit the caller's input never had.
pub(crate) const COLUMN_CAPS: &[&ColumnCap] = &[&COLLECTION_CAP, &KEY_CAP];

/// Reachable with a `value` UNDER `storageapi::MAX_VALUE_BYTES`, because jsonb
/// normalization can expand what the caller sent (a large exponent literal, for one), so
/// it is a caller-input verdict (400) and never store trouble.
const VALUE_LEN_CHECK: &str = "storage_value_len_check";

impl ColumnCap {
    /// The one over-cap verdict, worded identically whether Rust caught it or the column
    /// CHECK did.
    pub(crate) fn rejected(&self) -> Error {
        Error::invalid(format!("{} exceeds {} bytes", self.what, self.max_bytes))
    }

    pub(crate) fn check(&self, value: &str) -> Result<(), Error> {
        if value.len() > self.max_bytes {
            return Err(self.rejected());
        }
        Ok(())
    }

    fn by_constraint(name: &str) -> Option<&'static ColumnCap> {
        COLUMN_CAPS.iter().copied().find(|cap| cap.constraint == name)
    }
}

/// The ONE SQLSTATE verdict, which every write reaches through [`pipe_error`]; `None` is
/// store trouble. A named CHECK that guards
/// caller input is the caller's 400. `storage_acl_check` is absent on purpose:
/// `service::validate_acl` decides the same closed set ahead of every statement, so the
/// CHECK firing means the two disagree, which is a bug, not input. A row-lock or owner-lock
/// wait cut off by the shared clients' `lock_timeout` is Unavailable, as in authz.
fn db_verdict(code: &str, constraint: Option<&str>) -> Option<Error> {
    if code == SqlState::CHECK_VIOLATION.code() {
        let name = constraint?;
        if let Some(cap) = ColumnCap::by_constraint(name) {
            return Some(cap.rejected());
        }
        if name == VALUE_LEN_CHECK {
            return Some(Error::invalid("value is too large once normalized as json"));
        }
        return None;
    }
    if code == SqlState::LOCK_NOT_AVAILABLE.code() {
        return Some(Error::unavailable("storage: object busy"));
    }
    None
}

pub(crate) fn pipe_error(err: pgpipe::Error) -> Error {
    if let Some(verdict) = pipe_db_error(&err).and_then(|db| db_verdict(db.code().code(), db.constraint())) {
        return verdict;
    }
    crate::internal(err)
}

fn pipe_db_error(err: &pgpipe::Error) -> Option<&DbError> {
    match err {
        pgpipe::Error::Db(e) | pgpipe::Error::Pool(PoolError::Backend(e)) => e.as_db_error(),
        _ => None,
    }
}

/// The purge sweep's half of the owner lock (sqlx), keyed by [`owner_lock_key`]. Create's
/// half is the `pg_advisory_xact_lock` inside `storage.create_object` (see [`SCHEMA_DDL`]),
/// fed by the same key through [`CREATE_SQL`].
const OWNER_LOCK_SQL: &str = "SELECT pg_advisory_xact_lock($1)";

/// Per-OWNER lock key: `MAX_OBJECTS_PER_OWNER` cannot be enforced by one statement, because
/// `INSERT … WHERE (SELECT count(*)) < 10000` is a count-then-insert however it is spelled —
/// under READ COMMITTED two concurrent creates both read `cap - 1` (neither committed yet)
/// and both land past the cap.
///
/// The namespace prefix keeps it from colliding with another module's key space; a
/// collision would only over-serialize. The id is normalized to Postgres's uuid-EQUALITY
/// form before hashing, because the row SQL is `$1::uuid`: a differently-spelled but
/// DB-equal id must yield the SAME lock.
pub(crate) fn owner_lock_key(owner_id: &str) -> i64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let hex: Vec<u8> = owner_id
        .bytes()
        .filter(u8::is_ascii_hexdigit)
        .map(|b| b.to_ascii_lowercase())
        .collect();
    let normalized: &[u8] = if hex.len() == 32 { &hex } else { owner_id.as_bytes() };
    let mut h = OFFSET_BASIS;
    for b in b"storage.owner/".iter().copied().chain(normalized.iter().copied()) {
        h ^= b as u64;
        h = h.wrapping_mul(PRIME);
    }
    h as i64
}

/// Create as one statement. The explicit casts let the same text run on the pipe (every
/// parameter typed `TEXT` or `INT8`) and on a sqlx bind.
pub(crate) const CREATE_SQL: &str = "SELECT out_outcome, out_version FROM storage.create_object(\
     $1::bigint, $2::uuid, $3::text, $4::text, $5::jsonb, $6::text, $7::bigint)";

/// What `storage.create_object` answers.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CreateOutcome {
    /// The version the new object was written at.
    Created(i64),
    /// The owner's deletion tombstone is committed.
    Purged,
    /// The owner already holds `MAX_OBJECTS_PER_OWNER` objects.
    AtCap,
    /// The address already holds an object.
    Taken,
    /// An answer this build does not know: the function and the Rust disagree.
    Unknown(String),
}

impl CreateOutcome {
    pub(crate) fn from_row(outcome: String, version: Option<i64>) -> CreateOutcome {
        match (outcome.as_str(), version) {
            ("created", Some(version)) => CreateOutcome::Created(version),
            ("purged", None) => CreateOutcome::Purged,
            ("cap", None) => CreateOutcome::AtCap,
            ("taken", None) => CreateOutcome::Taken,
            _ => CreateOutcome::Unknown(format!("{outcome}/{version:?}")),
        }
    }
}

/// What the CAS statement answers, from ONE snapshot of the address.
pub(crate) enum CasOutcome {
    /// The version the write committed at.
    Updated(i64),
    /// The address holds an object whose version is not the one the caller expected.
    Stale,
    /// The address holds nothing the caller owns.
    Missing,
}

/// The write predicate names the OWNER alone. A `public_read` object is readable by
/// anyone who can name it and writable only by its owner, so this string must never gain
/// the read's acl disjunction — sharing it would make `public_read` mean public WRITE.
///
/// One statement BOUNDS the stale-vs-deleted ambiguity to a delete committing during this
/// very write: the `EXISTS` half reads the command snapshot, so a concurrent `DELETE` that
/// commits while the UPDATE waits on its row lock still answers `Stale`, and the caller
/// re-reads into a 404. A two-statement "update, then look" leaves that window open across
/// two independent READ COMMITTED snapshots.
const CAS_SQL: &str = r#"
WITH upd AS (
    UPDATE storage.objects
       SET value = $4::jsonb,
           acl = COALESCE($6::text, acl),
           version = version + 1,
           updated_at = now()
     WHERE owner_id = $1::uuid AND collection = $2 AND key = $3 AND version = $5
    RETURNING version
)
SELECT (SELECT version FROM upd),
       EXISTS (SELECT 1 FROM storage.objects
                WHERE owner_id = $1::uuid AND collection = $2 AND key = $3)"#;

/// "Invalid text representation": `owner_id` is a `uuid` column while the contract carries
/// a `String`, so a malformed id arrives as this SQLSTATE from the `$n::uuid` cast rather
/// than as a match failure.
///
/// ONE bind in this file can legitimately carry it: [`VISIBLE_SQL`]'s `$1`, the only
/// CALLER-SUPPLIED owner id, where it answers "no such row" and so stays indistinguishable
/// from a real id the caller may not see. Every other statement here binds the caller's own
/// identity, whose shape [`crate::service::Service::caller`] settles before any of them
/// runs, so a `22P02` on those is store trouble and propagates.
fn is_invalid_uuid(code: Option<&str>) -> bool {
    code == Some(SqlState::INVALID_TEXT_REPRESENTATION.code())
}

fn sqlx_code(e: &sqlx::Error) -> Option<std::borrow::Cow<'_, str>> {
    match e {
        sqlx::Error::Database(db) => db.code(),
        _ => None,
    }
}

fn pipe_code(e: &pgpipe::Error) -> Option<&str> {
    pipe_db_error(e).map(|db| db.code().code())
}

/// The listing's columns, rendered as text in SQL because the workspace's `sqlx` carries no
/// date/time feature: the timestamps arrive already in the contract's RFC3339 shape, which
/// is the shape [`crate::service::is_cursor_time`] validates a cursor's keyset against.
const SUMMARY_COLS: &str = r#"collection, key, version, acl,
       to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),
       to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"')"#;

fn to_object(row: &Row) -> StorageObject {
    StorageObject {
        owner_id: row.get(0),
        collection: row.get(1),
        key: row.get(2),
        value: row.get(3),
        version: row.get(4),
        acl: row.get(5),
        created_at: row.get(6),
        updated_at: row.get(7),
    }
}

fn to_summary(row: &Row) -> ObjectSummary {
    ObjectSummary {
        collection: row.get(0),
        key: row.get(1),
        version: row.get(2),
        acl: row.get(3),
        created_at: row.get(4),
        updated_at: row.get(5),
    }
}

/// The READ predicate, and a SEPARATE string from [`CAS_SQL`] and `storage.create_object`'s
/// INSERT for one
/// reason: this one is widened by the acl disjunction. A write path that ever shared it
/// would make `public_read` mean public WRITE, with nothing anywhere raising an error.
///
/// Ownership is decided by Postgres uuid EQUALITY inside the statement, never by comparing
/// two Rust strings, so a caller naming its own object with a differently-spelled but
/// DB-equal id still reads its own private object.
///
/// A nonexistent address, another owner's private object and a malformed `$1` all answer
/// the same `None`: three "no" answers, one verdict, so the response cannot confirm that an
/// address names a real object. `$4` cannot be malformed here — it is the caller's own
/// identity, already shaped by [`crate::service::Service::caller`].
const VISIBLE_SQL: &str = r#"
SELECT owner_id::text, collection, key, value::text, version, acl,
       to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),
       to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"')
  FROM storage.objects
 WHERE owner_id = $1::uuid AND collection = $2 AND key = $3
   AND (owner_id = $4::uuid OR acl = $5)"#;

pub(crate) struct Store {
    pub(crate) pool: PgPool,
    pub(crate) pipe: Pipe,
}

impl Store {
    pub(crate) async fn migrate(&self) -> anyhow::Result<()> {
        lifecycle::Ddl::new(&self.pool)
            .sql(SCHEMA_DDL)
            .index(
                "storage.storage_list_idx",
                "CREATE INDEX storage_list_idx \
                 ON storage.objects (owner_id, collection, created_at DESC, key DESC)",
            )
            .index(
                "storage.purged_players_pending_idx",
                "CREATE INDEX purged_players_pending_idx \
                 ON storage.purged_players (player_id) WHERE swept_at IS NULL",
            )
            .run()
            .await?;
        Ok(())
    }

    /// The sweep's half of the owner lock, on the delivery tx connection, released when that
    /// transaction ends.
    pub(crate) async fn lock_owner_delivery(
        &self,
        conn: &mut PgConnection,
        owner_id: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(OWNER_LOCK_SQL)
            .bind(owner_lock_key(owner_id))
            .execute(&mut *conn)
            .await?;
        Ok(())
    }

    /// Runs [`CREATE_SQL`] as one autocommit statement on a shared client, so the owner lock
    /// is held for that statement only.
    pub(crate) async fn create_object(
        &self,
        owner_id: &str,
        collection: &str,
        key: &str,
        value: &str,
        acl: &str,
    ) -> Result<CreateOutcome, pgpipe::Error> {
        let row = self
            .pipe
            .query_one(
                CREATE_SQL,
                &[
                    (&owner_lock_key(owner_id), Type::INT8),
                    (&owner_id, Type::TEXT),
                    (&collection, Type::TEXT),
                    (&key, Type::TEXT),
                    (&value, Type::TEXT),
                    (&acl, Type::TEXT),
                    (&MAX_OBJECTS_PER_OWNER, Type::INT8),
                ],
            )
            .await?;
        Ok(CreateOutcome::from_row(row.get(0), row.get(1)))
    }

    /// The CAS write. No advisory lock: a loser blocking on the winner's ROW lock
    /// re-applies its own `version = $5` qualifier to the newly committed row and matches
    /// nothing, which is the entire guarantee.
    ///
    /// `acl` is `None` for "leave it unchanged".
    pub(crate) async fn cas_object(
        &self,
        owner_id: &str,
        collection: &str,
        key: &str,
        value: &str,
        expected_version: i64,
        acl: Option<&str>,
    ) -> Result<CasOutcome, pgpipe::Error> {
        let row = self
            .pipe
            .query_one(
                CAS_SQL,
                &[
                    (&owner_id, Type::TEXT),
                    (&collection, Type::TEXT),
                    (&key, Type::TEXT),
                    (&value, Type::TEXT),
                    (&expected_version, Type::INT8),
                    (&acl, Type::TEXT),
                ],
            )
            .await?;
        let (updated, exists): (Option<i64>, bool) = (row.get(0), row.get(1));
        Ok(match (updated, exists) {
            (Some(version), _) => CasOutcome::Updated(version),
            (None, true) => CasOutcome::Stale,
            (None, false) => CasOutcome::Missing,
        })
    }

    /// One object as `caller_id` may see it: its own, or anybody's [`ACL_PUBLIC_READ`] one.
    /// `None` is the single answer to every reason the caller may not have it.
    pub(crate) async fn read_visible_object(
        &self,
        owner_id: &str,
        collection: &str,
        key: &str,
        caller_id: &str,
    ) -> Result<Option<StorageObject>, pgpipe::Error> {
        let row = self
            .pipe
            .query_opt(
                VISIBLE_SQL,
                &[
                    (&owner_id, Type::TEXT),
                    (&collection, Type::TEXT),
                    (&key, Type::TEXT),
                    (&caller_id, Type::TEXT),
                    (&ACL_PUBLIC_READ, Type::TEXT),
                ],
            )
            .await;
        match row {
            Ok(row) => Ok(row.as_ref().map(to_object)),
            Err(e) if is_invalid_uuid(pipe_code(&e)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// One page of `owner_id`'s own objects, newest first.
    ///
    /// The owner is its own parameter, taken from the caller's identity; `after` carries
    /// the keyset halves and nothing else, so a cursor minted by another session cannot move
    /// the `owner_id` predicate — there is no owner in it to bind.
    ///
    /// The acl disjunction of [`VISIBLE_SQL`] is deliberately absent: a `public_read` object
    /// is readable by whoever can name it and discoverable by nobody.
    ///
    /// `(created_at, key)` is a tuple comparison, not an `OFFSET`: it stays correct while
    /// rows are written and deleted underneath the client, and the `key` half breaks the tie
    /// between rows sharing a timestamp, which a bare `created_at <` would skip or repeat.
    /// The caller asks for one row past the page, which is how the page decides whether a
    /// `next_cursor` exists without a second count.
    ///
    /// No bind here can raise a cast error: `$1` is the caller's own identity, shaped by
    /// [`crate::service::Service::caller`], and [`crate::service::decode_cursor`] admits
    /// only a real calendar instant and a legal key segment into `$3`/`$4`.
    pub(crate) async fn page_objects(
        &self,
        owner_id: &str,
        collection: &str,
        after: Option<(&str, &str)>,
        limit: i64,
    ) -> Result<Vec<ObjectSummary>, pgpipe::Error> {
        let rows = match after {
            Some((created_at, key)) => {
                self.pipe
                    .query(
                        &format!(
                            "SELECT {SUMMARY_COLS} FROM storage.objects \
                              WHERE owner_id = $1::uuid AND collection = $2 \
                                AND (created_at, key) < ($3::timestamptz, $4) \
                              ORDER BY created_at DESC, key DESC LIMIT $5"
                        ),
                        &[
                            (&owner_id, Type::TEXT),
                            (&collection, Type::TEXT),
                            (&created_at, Type::TEXT),
                            (&key, Type::TEXT),
                            (&limit, Type::INT8),
                        ],
                    )
                    .await
            }
            None => {
                self.pipe
                    .query(
                        &format!(
                            "SELECT {SUMMARY_COLS} FROM storage.objects \
                              WHERE owner_id = $1::uuid AND collection = $2 \
                              ORDER BY created_at DESC, key DESC LIMIT $3"
                        ),
                        &[(&owner_id, Type::TEXT), (&collection, Type::TEXT), (&limit, Type::INT8)],
                    )
                    .await
            }
        }?;
        Ok(rows.iter().map(to_summary).collect())
    }

    /// Drops one of the caller's OWN objects; `false` when the address holds nothing it owns.
    /// The predicate names the owner alone, like every other write here.
    ///
    /// The address is free afterwards, and a recreated object starts at version 1.
    pub(crate) async fn delete_object(
        &self,
        owner_id: &str,
        collection: &str,
        key: &str,
    ) -> Result<bool, pgpipe::Error> {
        let done = self
            .pipe
            .execute(
                "DELETE FROM storage.objects \
                  WHERE owner_id = $1::uuid AND collection = $2 AND key = $3",
                &[(&owner_id, Type::TEXT), (&collection, Type::TEXT), (&key, Type::TEXT)],
            )
            .await?;
        Ok(done > 0)
    }


    /// The purge backlog: tombstones the sweep still owes work on, and
    /// the oldest one's UTC day `YYYY-MM-DD` (`""` when nothing is outstanding).
    /// `purged_players_pending_idx` serves the predicate, so the cost tracks outstanding work
    /// rather than the permanent row per deleted player.
    pub(crate) async fn pending_purges(&self) -> Result<(i64, String), sqlx::Error> {
        let (count, oldest) = sqlx::query_as::<_, (i64, Option<String>)>(
            "SELECT count(*)::bigint, to_char(min(created_at) AT TIME ZONE 'UTC', 'YYYY-MM-DD') \
             FROM storage.purged_players WHERE swept_at IS NULL",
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
            "INSERT INTO storage.purged_players (player_id, handle) VALUES ($1::uuid, $2) \
             ON CONFLICT DO NOTHING",
        )
        .bind(player_id)
        .bind(handle)
        .execute(&mut *conn)
        .await?;
        Ok(())
    }

    /// Every object the purged owner holds, in every collection: the purge is the one write
    /// with no consent question and no acl question. `MAX_OBJECTS_PER_OWNER` is what bounds
    /// this statement — the write path admits no more rows than that under the same lock the
    /// sweep holds here — so one owner's delete cannot outrun `ASYNCEVENTS_HANDLER_TIMEOUT`.
    pub(crate) async fn delete_owner_objects_tx(
        &self,
        conn: &mut PgConnection,
        owner_id: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM storage.objects WHERE owner_id = $1::uuid")
            .bind(owner_id)
            .execute(&mut *conn)
            .await?;
        Ok(())
    }

    /// Every stored byte across every owner, exact: the Cloud saves used tile's value.
    ///
    /// The cost is a full sequential scan of `storage.objects` that detoasts EVERY value
    /// on every call — no index or counter holds a byte total. That is why the tile caches
    /// it for 300 s rather than reading it on each dashboard load. The bytes are normalized
    /// jsonb text (see [`SCHEMA_DDL`]), not the bytes the clients sent.
    pub(crate) async fn admin_used_bytes(&self) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar::<_, i64>(
            "SELECT coalesce(sum(octet_length(value::text)), 0)::bigint FROM storage.objects",
        )
        .fetch_one(&self.pool)
        .await
    }

    /// The count and the stored bytes of every object `owner_id` holds: the Cloud saves
    /// tab's meta. The primary key's `owner_id` prefix serves the predicate; the byte sum
    /// detoasts each of the owner's values, at most `storageapi::MAX_OBJECTS_PER_OWNER`
    /// (10,000) on each tab load, since no counter holds a per-owner total. The bytes are
    /// normalized jsonb text, as in [`Self::admin_used_bytes`]. An `owner_id` that is not a
    /// uuid holds nothing: `(0, 0)`.
    pub(crate) async fn admin_owner_totals(&self, owner_id: &str) -> Result<(i64, i64), sqlx::Error> {
        let res = sqlx::query_as::<_, (i64, i64)>(
            "SELECT count(*)::bigint, coalesce(sum(octet_length(value::text)), 0)::bigint \
             FROM storage.objects WHERE owner_id = $1::uuid",
        )
        .bind(owner_id)
        .fetch_one(&self.pool)
        .await;
        match res {
            Ok(totals) => Ok(totals),
            Err(e) if is_invalid_uuid(sqlx_code(&e).as_deref()) => Ok((0, 0)),
            Err(e) => Err(e),
        }
    }

    /// One keyset page of `owner_id`'s objects for the admin Cloud saves tab, most recently
    /// written first, plus the cursor of the next page (`None` on the last one).
    ///
    /// Owner-scoped only: `after` carries the keyset `(updated_at, collection, key)` and
    /// nothing else, so no cursor can move the `owner_id` predicate. The keyset is the
    /// whole order, so rows sharing an `updated_at` (one statement's writes) are cut at the
    /// same row on every request. `updated_at` descends while `collection, key` ascend, so
    /// the cut is spelled out rather than a tuple comparison.
    ///
    /// No index has `updated_at`: the `owner_id` equality is served by the primary key's
    /// prefix and the planner then top-N sorts all that owner's rows, at most
    /// `storageapi::MAX_OBJECTS_PER_OWNER` (10,000). An `(owner_id, updated_at)` index
    /// would remove that sort; it is not added while the bound holds.
    ///
    /// The derived columns sit ABOVE the ordered subquery, not beside its `ORDER BY`:
    /// flattened, the planner computes `value::text` on the scan below the top-N sort and
    /// detoasts every row of the owner. Nested, the sort carries `value` as a toast pointer
    /// and only the rows that survive the `LIMIT` are detoasted.
    ///
    /// Asks for one row past `limit`: its presence IS the next cursor, so a full last page
    /// never hands out a cursor that would answer empty. An `owner_id` that is not a uuid
    /// holds no objects, so it is an empty page.
    pub(crate) async fn admin_page(
        &self,
        owner_id: &str,
        after: Option<(&str, &str, &str)>,
        limit: usize,
    ) -> Result<AdminPage, sqlx::Error> {
        let fetch = i64::try_from(limit.saturating_add(1)).unwrap_or(i64::MAX);
        let res = match after {
            Some((updated_at, collection, key)) => {
                sqlx::query_as::<_, AdminRow>(sqlx::AssertSqlSafe(admin_page_sql(
                    "AND (updated_at < $2::timestamptz \
                          OR (updated_at = $2::timestamptz AND (collection, key) > ($3, $4)))",
                    "$5",
                )))
                .bind(owner_id)
                .bind(updated_at)
                .bind(collection)
                .bind(key)
                .bind(fetch)
                .fetch_all(&self.pool)
                .await
            }
            None => {
                sqlx::query_as::<_, AdminRow>(sqlx::AssertSqlSafe(admin_page_sql("", "$2")))
                    .bind(owner_id)
                    .bind(fetch)
                    .fetch_all(&self.pool)
                    .await
            }
        };
        let mut rows = match res {
            Ok(rows) => rows,
            Err(e) if is_invalid_uuid(sqlx_code(&e).as_deref()) => Vec::new(),
            Err(e) => return Err(e),
        };
        let has_more = rows.len() > limit;
        rows.truncate(limit);
        let rows: Vec<AdminObjectRow> = rows.into_iter().map(to_admin_row).collect();
        let next_cursor = match rows.last() {
            Some(last) if has_more => Some(encode_admin_cursor(&last.updated_at, &last.collection, &last.key)),
            _ => None,
        };
        Ok(AdminPage { rows, next_cursor })
    }
}

/// `$1` is the owner; the keyed variant adds the cursor at `$2`-`$4`, which is why `limit`
/// moves. The outer `ORDER BY` repeats the inner one, because a subquery's order is not
/// promised to survive the join above it; it sorts at most `limit` rows.
pub(crate) fn admin_page_sql(cut: &str, limit: &str) -> String {
    let age = age_secs_sql("t.updated_at", "now()");
    format!(
        "SELECT t.collection, t.key, t.version, octet_length(t.value::text)::bigint, \
                to_char(t.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"'), \
                a.secs, \
                'sha256:' || encode(sha256(convert_to(t.value::text, 'UTF8')), 'hex') \
           FROM (SELECT collection, key, version, value, updated_at \
                   FROM storage.objects \
                  WHERE owner_id = $1::uuid {cut} \
                  ORDER BY updated_at DESC, collection, key LIMIT {limit}) t \
          CROSS JOIN LATERAL (SELECT {age} AS secs) a \
          ORDER BY t.updated_at DESC, t.collection, t.key"
    )
}

/// Whole seconds from `at` to `now`, both SQL expressions; a future `at` (clock skew
/// between writers) reads as 0, never a negative age. Computed in SQL so the age is the
/// database's clock, the one that wrote `updated_at`, not the reading process's.
pub(crate) fn age_secs_sql(at: &str, now: &str) -> String {
    format!("greatest(0, floor(extract(epoch FROM ({now}) - ({at}))))::bigint")
}

/// One page of the Cloud saves tab and the opaque cursor of the page after it.
pub(crate) struct AdminPage {
    pub(crate) rows: Vec<AdminObjectRow>,
    pub(crate) next_cursor: Option<String>,
}

/// One listed object as the Cloud saves tab draws it. The value itself is never carried,
/// only what is derived from it: its size and its checksum.
pub(crate) struct AdminObjectRow {
    pub(crate) collection: String,
    pub(crate) key: String,
    pub(crate) version: i64,
    /// `octet_length(value::text)`: the NORMALIZED jsonb text's bytes (see [`SCHEMA_DDL`]),
    /// not the bytes the client sent.
    pub(crate) bytes: i64,
    /// The keyset half, in the cursor codec's `YYYY-MM-DDTHH:MI:SS.USZ` shape.
    pub(crate) updated_at: String,
    /// `controlplane::ago` of [`age_secs_sql`] over the database's `now()`.
    pub(crate) updated_ago: String,
    /// `sha256:<64 hex>` of the normalized jsonb text, so it is not a hash of the client's
    /// bytes either.
    pub(crate) checksum: String,
}

type AdminRow = (String, String, i64, i64, String, i64, String);

fn to_admin_row(row: AdminRow) -> AdminObjectRow {
    let (collection, key, version, bytes, updated_at, age_secs, checksum) = row;
    AdminObjectRow {
        collection,
        key,
        version,
        bytes,
        updated_at,
        updated_ago: controlplane::ago(age_secs),
        checksum,
    }
}
