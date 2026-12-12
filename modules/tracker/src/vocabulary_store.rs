//! The global vocabulary an operator edits: its caps, its kinds and the read of a kind's values. A
//! kind maps to its own table, so a table name never comes from input. The name and description caps repeat the `CHECK`s of the
//! vocabulary tables (`schema.rs`); the count caps count archived rows too.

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
        ValueRow { name: row.get(0), description: row.get(1), position: row.get(2), archived: row.get(3), version: row.get(4) }
    }
}

/// Every value of `kind`, archived ones included, ordered by position, then name.
pub(crate) async fn values(pipe: &Pipe, kind: Kind) -> Result<Vec<ValueRow>, Error> {
    let sql = format!(
        "SELECT name, description, position, archived, version FROM {} ORDER BY position, name COLLATE \"C\"",
        kind.table()
    );
    let rows = pipe.query(&sql, &[]).await?;
    Ok(rows.iter().map(ValueRow::from_row).collect())
}
