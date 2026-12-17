//! The global vocabulary an operator edits: its caps, its kinds, the read of a kind's values and the
//! writes of `vocabulary_schema.rs`. A
//! kind maps to its own table, so a table name never comes from input. The name and description caps repeat the `CHECK`s of the
//! vocabulary tables (`schema.rs`); the count caps count archived rows too.

use std::time::{Duration, Instant};

use pgpipe::tokio_postgres::error::SqlState;
use pgpipe::tokio_postgres::types::{ToSql, Type};
use pgpipe::tokio_postgres::Row;
use pgpipe::{Error, Pipe};

/// At most this many types, archived ones included.
pub(crate) const MAX_TYPES: usize = 64;
/// At most this many flags, archived ones included.
pub(crate) const MAX_FLAGS: usize = 64;
/// At most this many priorities, archived ones included.
pub(crate) const MAX_PRIORITIES: usize = 16;
/// A name is 1 to this many bytes of `^[a-z0-9][a-z0-9-]*$`.
pub(crate) const MAX_NAME_BYTES: usize = 64;
/// A description is at most this many bytes.
pub(crate) const MAX_DESCRIPTION_BYTES: usize = 512;

/// One of the three vocabularies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Type,
    Flag,
    Priority,
}

impl Kind {
    pub(crate) const ALL: [Kind; 3] = [Kind::Type, Kind::Flag, Kind::Priority];

    /// The kind a form or a request names, `None` for any other text.
    pub(crate) fn parse(text: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|kind| kind.as_str() == text)
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Kind::Type => "type",
            Kind::Flag => "flag",
            Kind::Priority => "priority",
        }
    }

    /// The kind's table in schema `tracker`.
    pub(crate) fn table(self) -> &'static str {
        match self {
            Kind::Type => "tracker.types",
            Kind::Flag => "tracker.flags",
            Kind::Priority => "tracker.priorities",
        }
    }

    /// The kind's count cap.
    pub(crate) fn cap(self) -> usize {
        match self {
            Kind::Type => MAX_TYPES,
            Kind::Flag => MAX_FLAGS,
            Kind::Priority => MAX_PRIORITIES,
        }
    }
}

/// The Rust twin of the tables' name `CHECK`.
pub(crate) fn valid_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    let allowed = |b: &u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    bytes.len() <= MAX_NAME_BYTES
        && bytes.first().is_some_and(allowed)
        && bytes.iter().all(|b| allowed(b) || *b == b'-')
}

/// The Rust twin of the tables' description `CHECK`.
pub(crate) fn valid_description(description: &str) -> bool {
    description.len() <= MAX_DESCRIPTION_BYTES
}

/// One value of a kind, with the version a compare-and-set write names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ValueRow {
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) position: i16,
    pub(crate) archived: bool,
    pub(crate) version: i32,
}

impl ValueRow {
    fn from_row(row: &Row) -> ValueRow {
        ValueRow {
            name: row.get(0),
            description: row.get(1),
            position: row.get(2),
            archived: row.get(3),
            version: row.get(4),
        }
    }
}

/// Every value of `table`, archived ones included, ordered by position, then name.
async fn values_from(pipe: &Pipe, table: &str) -> Result<Vec<ValueRow>, Error> {
    let sql = format!(
        "SELECT name, description, position, archived, version FROM {table} ORDER BY position, name COLLATE \"C\""
    );
    let rows = pipe.query(&sql, &[]).await?;
    Ok(rows.iter().map(ValueRow::from_row).collect())
}

/// Every value of `kind`, archived ones included, ordered by position, then name.
pub(crate) async fn values(pipe: &Pipe, kind: Kind) -> Result<Vec<ValueRow>, Error> {
    values_from(pipe, kind.table()).await
}

/// Every document type in `tracker.doc_types`, archived ones included, ordered by position, then name.
pub(crate) async fn doc_types(pipe: &Pipe) -> Result<Vec<ValueRow>, Error> {
    values_from(pipe, "tracker.doc_types").await
}

/// How many items hold each value of `kind`, by value name; a value no item holds is absent. An exact
/// `count(*)` over `tracker.items` per value: no index serves it, so it scans the items table.
pub(crate) async fn holder_counts(pipe: &Pipe, kind: Kind) -> Result<std::collections::HashMap<String, i64>, Error> {
    let sql = match kind {
        Kind::Type => "SELECT type, count(*) FROM tracker.items GROUP BY type",
        Kind::Priority => "SELECT priority, count(*) FROM tracker.items WHERE priority IS NOT NULL GROUP BY priority",
        Kind::Flag => "SELECT f, count(*) FROM tracker.items, unnest(flags) AS f GROUP BY f",
    };
    let rows = pipe.query(sql, &[]).await?;
    Ok(rows
        .iter()
        .map(|row| (row.get::<_, String>(0), row.get::<_, i64>(1)))
        .collect())
}

/// What a vocabulary write answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Ok,
    /// An add of a name the kind already has, archived or not.
    Taken,
    /// An add to a kind already at its count cap.
    CapReached,
    /// The value is at this version, not the one the write names.
    Stale(i32),
    /// No such value.
    Gone,
    /// The value is already as the write asks.
    NoOp,
    /// A delete of a value an item holds.
    InUse,
    /// A delete of a value not archived.
    Live,
    /// A remap rewrote this many items.
    Remapped(i64),
    /// A remap of a value not archived.
    NotArchived,
    /// A remap onto an unknown or archived value, or a type onto none.
    BadTarget,
    /// A remap of a value onto itself.
    SameValue,
    /// A remap or a rename that ran out of its budget or its lock wait before it wrote anything
    /// ("items busy, retry").
    Busy,
    /// A rename of an archived value (unarchive it first).
    Archived,
    /// A rename moved this many items and deleted the old name.
    Renamed(i64),
    /// A rename whose first transaction committed (the old value archived, the new one live) but
    /// whose remap (`remapped` `None`) or delete did not finish, for `cause`. The operator finishes
    /// it with Remap (old to new) then Delete.
    RenameUnfinished {
        remapped: Option<i64>,
        cause: Box<Outcome>,
    },
    Unexpected(String),
}

fn outcome(row: &Row) -> Outcome {
    let status: String = row.get(0);
    let version: Option<i32> = row.get(1);
    match (status.as_str(), version) {
        ("ok", _) => Outcome::Ok,
        ("taken", _) => Outcome::Taken,
        ("cap", _) => Outcome::CapReached,
        ("stale", Some(version)) => Outcome::Stale(version),
        ("gone", _) => Outcome::Gone,
        ("noop", _) => Outcome::NoOp,
        ("in-use", _) => Outcome::InUse,
        ("live", _) => Outcome::Live,
        ("not-archived", _) => Outcome::NotArchived,
        ("target", _) => Outcome::BadTarget,
        ("same", _) => Outcome::SameValue,
        ("archived", _) => Outcome::Archived,
        _ => Outcome::Unexpected(status),
    }
}

/// Adds a live value to `kind` at version 1, refused at the kind's count cap.
pub(crate) async fn add(
    pipe: &Pipe,
    kind: Kind,
    name: &str,
    description: &str,
    position: i16,
) -> Result<Outcome, Error> {
    let cap = kind.cap() as i32;
    let row = pipe
        .query_one(
            "SELECT * FROM tracker.add_value($1, $2, $3, $4, $5)",
            &[
                (&kind.as_str(), Type::TEXT),
                (&name, Type::TEXT),
                (&description, Type::TEXT),
                (&position, Type::INT2),
                (&cap, Type::INT4),
            ],
        )
        .await?;
    Ok(outcome(&row))
}

/// Sets the description and position of a value at `version`.
pub(crate) async fn edit(
    pipe: &Pipe,
    kind: Kind,
    name: &str,
    version: i32,
    description: &str,
    position: i16,
) -> Result<Outcome, Error> {
    let row = pipe
        .query_one(
            "SELECT * FROM tracker.edit_value($1, $2, $3, $4, $5)",
            &[
                (&kind.as_str(), Type::TEXT),
                (&name, Type::TEXT),
                (&version, Type::INT4),
                (&description, Type::TEXT),
                (&position, Type::INT2),
            ],
        )
        .await?;
    Ok(outcome(&row))
}

/// Archives or unarchives a value at `version`.
pub(crate) async fn set_archived(
    pipe: &Pipe,
    kind: Kind,
    name: &str,
    version: i32,
    archived: bool,
) -> Result<Outcome, Error> {
    let row = pipe
        .query_one(
            "SELECT * FROM tracker.set_value_archived($1, $2, $3, $4)",
            &[
                (&kind.as_str(), Type::TEXT),
                (&name, Type::TEXT),
                (&version, Type::INT4),
                (&archived, Type::BOOL),
            ],
        )
        .await?;
    Ok(outcome(&row))
}

/// Deletes an archived value at `version` that no item holds.
pub(crate) async fn delete(pipe: &Pipe, kind: Kind, name: &str, version: i32) -> Result<Outcome, Error> {
    let row = pipe
        .query_one(
            DELETE_VALUE_SQL,
            &[
                (&kind.as_str(), Type::TEXT),
                (&name, Type::TEXT),
                (&version, Type::INT4),
            ],
        )
        .await?;
    Ok(outcome(&row))
}

/// How long a remap or a rename step waits for a lock, past which it rolls back and answers
/// [`Outcome::Busy`].
pub(crate) const REMAP_LOCK_TIMEOUT: Duration = Duration::from_secs(2);
/// The time a remap has, measured from its start: the wait for a pool connection, its lock waits and
/// its statement. Past it the remap rolls back and answers [`Outcome::Busy`].
pub(crate) const REMAP_BUDGET: Duration = Duration::from_secs(8);
/// The time a rename's three transactions share, measured from its start, the waits for pool
/// connections included.
pub(crate) const RENAME_BUDGET: Duration = Duration::from_secs(8);
/// What a budget leaves of `controlplane::INVOKE_DEADLINE` for the round trips outside it: the
/// `cp.*` call, `BEGIN`, `SET LOCAL`, `COMMIT` and the answer.
const ROUND_TRIP_HEADROOM: Duration = Duration::from_secs(2);

// The portal gives a provider action `controlplane::INVOKE_DEADLINE` (10 s) and answers a later one
// "timeout", so a remap and a rename must answer Busy or RenameUnfinished before it.
const _: () =
    assert!(REMAP_BUDGET.as_millis() + ROUND_TRIP_HEADROOM.as_millis() <= controlplane::INVOKE_DEADLINE.as_millis());
const _: () =
    assert!(RENAME_BUDGET.as_millis() + ROUND_TRIP_HEADROOM.as_millis() <= controlplane::INVOKE_DEADLINE.as_millis());

/// The `tracker.delete_value` call of [`delete`] and of a rename's last transaction.
const DELETE_VALUE_SQL: &str = "SELECT * FROM tracker.delete_value($1, $2, $3)";

/// Runs `sql` in a `Pipe::transaction` of its own and commits it before `deadline`; `None` when the
/// deadline passed first: while it waited for a pool connection, or at its `lock_timeout`
/// (`REMAP_LOCK_TIMEOUT` or the time left, the shorter) or `statement_timeout` (the time left), both
/// set once the connection is held. Either timeout rolls it back.
async fn query_within(
    pipe: &Pipe,
    deadline: Instant,
    sql: &str,
    params: &[&(dyn ToSql + Sync)],
) -> Result<Option<Row>, Error> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    let mut conn = match tokio::time::timeout(remaining, pipe.transaction()).await {
        Ok(conn) => conn?,
        Err(_) => return Ok(None),
    };
    let remaining = deadline.saturating_duration_since(Instant::now());
    // A zero statement_timeout is no timeout at all.
    if remaining < Duration::from_millis(1) {
        return Ok(None);
    }
    let tx = conn.transaction().await.map_err(Error::Db)?;
    let set = format!(
        "SET LOCAL lock_timeout = '{}ms'; SET LOCAL statement_timeout = '{}ms'",
        remaining.min(REMAP_LOCK_TIMEOUT).as_millis().max(1),
        remaining.as_millis().max(1)
    );
    tx.batch_execute(&set).await.map_err(Error::Db)?;
    let row = match tx.query_one(sql, params).await {
        Ok(row) => row,
        Err(e) if matches!(e.code(), Some(code) if *code == SqlState::LOCK_NOT_AVAILABLE || *code == SqlState::QUERY_CANCELED) =>
        {
            return Ok(None);
        }
        Err(e) => return Err(Error::Db(e)),
    };
    tx.commit().await.map_err(Error::Db)?;
    Ok(Some(row))
}

/// Moves every item holding the archived value `from` (at `from_version`) to the live value `to`,
/// or clears it for an empty `to` (a flag or a priority), in one transaction of its own within
/// [`REMAP_BUDGET`], each item recording `operator` as the writer.
pub(crate) async fn remap(
    pipe: &Pipe,
    kind: Kind,
    from: &str,
    to: &str,
    from_version: i32,
    operator: &str,
) -> Result<Outcome, Error> {
    remap_for(
        pipe,
        Instant::now() + REMAP_BUDGET,
        kind,
        from,
        to,
        from_version,
        operator,
        "remap",
    )
    .await
}

/// [`remap`] before `deadline` with the history rows' `reason`: `remap` or `rename`.
#[allow(clippy::too_many_arguments)]
async fn remap_for(
    pipe: &Pipe,
    deadline: Instant,
    kind: Kind,
    from: &str,
    to: &str,
    from_version: i32,
    operator: &str,
    reason: &str,
) -> Result<Outcome, Error> {
    let sql = "SELECT * FROM tracker.remap_value($1, $2, $3, $4, $5, $6)";
    let Some(row) = query_within(
        pipe,
        deadline,
        sql,
        &[&kind.as_str(), &from, &to, &from_version, &operator, &reason],
    )
    .await?
    else {
        return Ok(Outcome::Busy);
    };
    let status: String = row.get(0);
    Ok(match status.as_str() {
        "ok" => Outcome::Remapped(row.get(2)),
        _ => outcome(&row),
    })
}

/// Renames the live value `from` (at `version`) to `to` in three transactions sharing
/// [`RENAME_BUDGET`] (each step waiting at most [`REMAP_LOCK_TIMEOUT`] for a lock): the new name and the old one archived (refused as an add is: `Taken`,
/// `CapReached`, counting the old row; `Busy` past its timeouts), the remap of its items with reason
/// `rename`, then the delete of the old name. Past the first, a failure (the budget spent included)
/// answers [`Outcome::RenameUnfinished`], never an error, since the old value stays archived.
pub(crate) async fn rename(
    pipe: &Pipe,
    kind: Kind,
    from: &str,
    to: &str,
    version: i32,
    operator: &str,
) -> Result<Outcome, Error> {
    let deadline = Instant::now() + RENAME_BUDGET;
    let cap = kind.cap() as i32;
    let sql = "SELECT * FROM tracker.begin_rename($1, $2, $3, $4, $5)";
    let Some(row) = query_within(pipe, deadline, sql, &[&kind.as_str(), &from, &to, &version, &cap]).await? else {
        return Ok(Outcome::Busy);
    };
    let archived_version: i32 = match (outcome(&row), row.get(1)) {
        (Outcome::Ok, Some(archived_version)) => archived_version,
        (Outcome::Ok, None) => return Ok(Outcome::Unexpected("begin_rename answered no version".into())),
        (other, _) => return Ok(other),
    };
    let unfinished = |remapped, cause| Outcome::RenameUnfinished {
        remapped,
        cause: Box::new(cause),
    };
    let remapped = match remap_for(pipe, deadline, kind, from, to, archived_version, operator, "rename").await {
        Ok(Outcome::Remapped(count)) => count,
        Ok(other) => return Ok(unfinished(None, other)),
        Err(e) => return Ok(unfinished(None, Outcome::Unexpected(e.to_string()))),
    };
    Ok(
        match query_within(
            pipe,
            deadline,
            DELETE_VALUE_SQL,
            &[&kind.as_str(), &from, &archived_version],
        )
        .await
        {
            Ok(Some(row)) => match outcome(&row) {
                Outcome::Ok => Outcome::Renamed(remapped),
                other => unfinished(Some(remapped), other),
            },
            Ok(None) => unfinished(Some(remapped), Outcome::Busy),
            Err(e) => unfinished(Some(remapped), Outcome::Unexpected(e.to_string())),
        },
    )
}
