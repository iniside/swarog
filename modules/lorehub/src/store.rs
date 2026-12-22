//! The SQL layer over `lorehub.repositories`. Each method is one statement, except
//! [`Store::mark_granted`] and [`Store::rename_granted`]; the rules live in `service.rs`. The
//! writes that announce a registration change, [`Store::mark_granted`], [`Store::rename_granted`]
//! and [`Store::delete_granted`], run on the caller's transaction, which emits
//! `lorehub.repository_changed` beside them. It also reads and deletes the `lorehub.repository_intents`
//! rows a user op writes before it calls loreserver with the bridge's token.

use sqlx::postgres::PgRow;
use sqlx::{PgConnection, PgExecutor, PgPool, Row as _};

/// A repository id: Lore's 16-byte `Partition`.
pub(crate) type RepositoryId = [u8; 16];

/// The `action` of a create intent.
pub(crate) const CREATE_INTENT: &str = "create";
/// The `action` of a delete intent.
pub(crate) const DELETE_INTENT: &str = "delete";

/// What [`Store::mark_granted`] found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Marked {
    /// This call marked the row granted; the repository's name.
    Now(String),
    /// The row `registered_by` inserted was granted already.
    Already,
    /// No row `registered_by` inserted is there.
    Gone,
}

/// What [`Store::rename_granted`] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Renamed {
    /// This call wrote the new name to the granted row it holds locked.
    Now,
    /// The granted row this call holds locked has that name already; nothing was written.
    Same,
    /// No granted row of the id was there for this call to lock.
    Gone,
}

/// What a create intent carries to the row its registration inserts.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Creating<'a> {
    pub(crate) name: &'a str,
    pub(crate) description: &'a str,
    pub(crate) default_branch: &'a str,
}

/// A granted repository as `lorehub.list` shows it: `last_push_at` is RFC3339 in UTC and `locks` the
/// number of its `lorehub.locks` rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Listing {
    pub(crate) id: RepositoryId,
    pub(crate) name: String,
    pub(crate) description: Option<String>,
    pub(crate) default_branch: Option<String>,
    pub(crate) last_push_at: Option<String>,
    pub(crate) last_push_by: Option<String>,
    pub(crate) locks: i64,
    pub(crate) topics: Vec<String>,
    /// RFC3339 in UTC.
    pub(crate) registered_at: String,
    pub(crate) stars: i64,
    pub(crate) watchers: i64,
}

/// The columns of [`Listing`], read from `lorehub.repositories r` by [`listing_of`].
macro_rules! listing_columns {
    () => {
        "r.id, r.name, r.description, r.default_branch, r.last_push_by, COALESCE(r.topics, '{}') AS topics,
         to_char(r.last_push_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS last_push_at,
         to_char(r.registered_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS registered_at,
         (SELECT count(*) FROM lorehub.locks l WHERE l.repository = r.id) AS locks,
         (SELECT count(*) FROM lorehub.repository_stars s WHERE s.repository = r.id) AS stars,
         (SELECT count(*) FROM lorehub.repository_watches w WHERE w.repository = r.id) AS watchers"
    };
}

fn listing_of(row: &PgRow) -> Result<Listing, sqlx::Error> {
    Ok(Listing {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        description: row.try_get("description")?,
        default_branch: row.try_get("default_branch")?,
        last_push_at: row.try_get("last_push_at")?,
        last_push_by: row.try_get("last_push_by")?,
        locks: row.try_get("locks")?,
        topics: row.try_get("topics")?,
        registered_at: row.try_get("registered_at")?,
        stars: row.try_get("stars")?,
        watchers: row.try_get("watchers")?,
    })
}

/// What [`Store::search`] matches: `query` a part of the name, description or a topic, `topic` a
/// whole topic, each empty for all; `readable` the repositories searched, every one for `None`.
pub(crate) struct Search<'a> {
    pub(crate) query: &'a str,
    pub(crate) topic: &'a str,
    pub(crate) readable: Option<&'a [RepositoryId]>,
}

/// A row's place in the search order: its last push in microseconds since the epoch, `None` when
/// never pushed, then its id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SearchKey {
    pub(crate) pushed_us: Option<i64>,
    pub(crate) id: RepositoryId,
}

/// A description and topics.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Details<'a> {
    pub(crate) description: Option<&'a str>,
    pub(crate) topics: &'a [String],
}

/// What [`Store::update_details`] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Edited {
    Now,
    /// The stored details are not the shown ones; nothing was written.
    Changed,
    /// No granted row of the id.
    Gone,
}

/// One registered repository. `granted` is set once `registered_by` holds the creator grant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Registration {
    pub(crate) name: String,
    pub(crate) registered_by: String,
    pub(crate) granted: bool,
}

#[derive(Clone)]
pub(crate) struct Store {
    pub(crate) pool: PgPool,
}

impl Store {
    pub(crate) fn new(pool: PgPool) -> Store {
        Store { pool }
    }

    /// Inserts the repository, not yet granted, unless its id is registered; true when this call
    /// inserted it. The description and default branch come from `registered_by`'s create intent
    /// for `id` under `name`, read by the same statement; without one (a create through Lore's
    /// CLI) they are `NULL`.
    pub(crate) async fn insert(&self, id: &RepositoryId, name: &str, registered_by: &str) -> Result<bool, sqlx::Error> {
        let inserted: Option<Vec<u8>> = sqlx::query_scalar(
            "INSERT INTO lorehub.repositories (id, name, registered_by, description, default_branch)
             SELECT $1::bytea, $2::text, $3::text, i.description, i.default_branch
               FROM (VALUES (1)) AS one (x)
               LEFT JOIN lorehub.repository_intents i
                      ON i.repository_id = $1 AND i.action = 'create' AND i.name = $2 AND i.user_id = $3
             ON CONFLICT (id) DO NOTHING RETURNING id",
        )
        .bind(&id[..])
        .bind(name)
        .bind(registered_by)
        .fetch_optional(&self.pool)
        .await?;
        Ok(inserted.is_some())
    }

    /// The registration of `id`, `None` when it is not registered.
    pub(crate) async fn registration(&self, id: &RepositoryId) -> Result<Option<Registration>, sqlx::Error> {
        registration_on(&self.pool, id).await
    }

    /// Marks the row `registered_by` inserted granted, on `conn`. Only a row not granted yet is
    /// updated, so of two concurrent marks one answers [`Marked::Now`]: the other waits on the
    /// row lock, then finds it granted.
    pub(crate) async fn mark_granted(
        &self,
        conn: &mut PgConnection,
        id: &RepositoryId,
        registered_by: &str,
    ) -> Result<Marked, sqlx::Error> {
        let name: Option<String> = sqlx::query_scalar(
            "UPDATE lorehub.repositories SET granted = true
             WHERE id = $1 AND registered_by = $2 AND NOT granted RETURNING name",
        )
        .bind(&id[..])
        .bind(registered_by)
        .fetch_optional(&mut *conn)
        .await?;
        if let Some(name) = name {
            return Ok(Marked::Now(name));
        }
        let granted: Option<bool> =
            sqlx::query_scalar("SELECT granted FROM lorehub.repositories WHERE id = $1 AND registered_by = $2")
                .bind(&id[..])
                .bind(registered_by)
                .fetch_optional(&mut *conn)
                .await?;
        Ok(match granted {
            Some(true) => Marked::Already,
            _ => Marked::Gone,
        })
    }

    /// Deletes the row `registered_by` inserted while it is not granted; true when it was deleted.
    pub(crate) async fn delete_pending(&self, id: &RepositoryId, registered_by: &str) -> Result<bool, sqlx::Error> {
        let done = sqlx::query("DELETE FROM lorehub.repositories WHERE id = $1 AND registered_by = $2 AND NOT granted")
            .bind(&id[..])
            .bind(registered_by)
            .execute(&self.pool)
            .await?;
        Ok(done.rows_affected() > 0)
    }

    /// Deletes the repository while it is not granted, whoever inserted it; true when it was
    /// deleted.
    pub(crate) async fn delete_unsettled(&self, id: &RepositoryId) -> Result<bool, sqlx::Error> {
        let done = sqlx::query("DELETE FROM lorehub.repositories WHERE id = $1 AND NOT granted")
            .bind(&id[..])
            .execute(&self.pool)
            .await?;
        Ok(done.rows_affected() > 0)
    }

    /// Deletes the repository while it is granted, on `conn`; its name when it was deleted.
    pub(crate) async fn delete_granted(
        &self,
        conn: &mut PgConnection,
        id: &RepositoryId,
    ) -> Result<Option<String>, sqlx::Error> {
        sqlx::query_scalar("DELETE FROM lorehub.repositories WHERE id = $1 AND granted RETURNING name")
            .bind(&id[..])
            .fetch_optional(&mut *conn)
            .await
    }

    /// Renames the repository while it is granted, on `conn`: locks the granted row `FOR UPDATE`
    /// in the caller's transaction and decides on that one locked version, writing only a name
    /// that differs. A rename that commits first is waited for and its name is what this call
    /// compares, so of two concurrent renames to one name one answers [`Renamed::Now`] and the
    /// other [`Renamed::Same`]. A row deleted (even if re-inserted) while this call waits is
    /// [`Renamed::Gone`]: the lock follows only the row's own versions.
    pub(crate) async fn rename_granted(
        &self,
        conn: &mut PgConnection,
        id: &RepositoryId,
        name: &str,
    ) -> Result<Renamed, sqlx::Error> {
        let held: Option<String> =
            sqlx::query_scalar("SELECT name FROM lorehub.repositories WHERE id = $1 AND granted FOR UPDATE")
                .bind(&id[..])
                .fetch_optional(&mut *conn)
                .await?;
        match held {
            None => Ok(Renamed::Gone),
            Some(held) if held == name => Ok(Renamed::Same),
            Some(_) => {
                sqlx::query("UPDATE lorehub.repositories SET name = $2 WHERE id = $1")
                    .bind(&id[..])
                    .bind(name)
                    .execute(&mut *conn)
                    .await?;
                Ok(Renamed::Now)
            }
        }
    }

    /// The user of the create intent for `id` under `name`: one not expired, or one of any age
    /// whose user's row of `id` is pending, so an interrupted grant is settled by a later repeat.
    pub(crate) async fn create_intent(&self, id: &RepositoryId, name: &str) -> Result<Option<String>, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT i.user_id FROM lorehub.repository_intents i
             WHERE i.repository_id = $1 AND i.action = 'create' AND i.name = $2
               AND (i.expires_at > now() OR EXISTS (
                    SELECT 1 FROM lorehub.repositories r
                    WHERE r.id = i.repository_id AND r.registered_by = i.user_id AND NOT r.granted))",
        )
        .bind(&id[..])
        .bind(name)
        .fetch_optional(&self.pool)
        .await
    }

    /// The user of the delete intent for `id` that has not expired; without one the bridge client
    /// may not unregister `id`.
    pub(crate) async fn delete_intent(&self, id: &RepositoryId) -> Result<Option<String>, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT user_id FROM lorehub.repository_intents
             WHERE repository_id = $1 AND action = 'delete' AND expires_at > now()",
        )
        .bind(&id[..])
        .fetch_optional(&self.pool)
        .await
    }

    /// Deletes the `action` intent for `id`, whatever its age.
    pub(crate) async fn drop_intent<'c>(
        &self,
        conn: impl PgExecutor<'c>,
        id: &RepositoryId,
        action: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM lorehub.repository_intents WHERE repository_id = $1 AND action = $2")
            .bind(&id[..])
            .bind(action)
            .execute(conn)
            .await?;
        Ok(())
    }

    /// Up to `limit` granted ids in id order, after `after` when given.
    pub(crate) async fn page(
        &self,
        after: Option<&RepositoryId>,
        limit: i64,
    ) -> Result<Vec<RepositoryId>, sqlx::Error> {
        let rows: Vec<Vec<u8>> = sqlx::query_scalar(
            "SELECT id FROM lorehub.repositories WHERE granted AND ($1::bytea IS NULL OR id > $1) ORDER BY id LIMIT $2",
        )
        .bind(after.map(|id| &id[..]))
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().filter_map(|id| id.try_into().ok()).collect())
    }

    /// What `lorehub.list` shows of the granted rows among `ids`, with the count of their
    /// `lorehub.locks` rows, in one statement.
    pub(crate) async fn listing(&self, ids: &[RepositoryId]) -> Result<Vec<Listing>, sqlx::Error> {
        let ids: Vec<Vec<u8>> = ids.iter().map(|id| id.to_vec()).collect();
        let rows = sqlx::query(concat!(
            "SELECT ",
            listing_columns!(),
            " FROM lorehub.repositories r WHERE r.granted AND r.id = ANY($1)"
        ))
        .bind(ids)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(listing_of).collect()
    }

    /// Up to `limit` granted rows `search` matches after `after`, the latest push first, those never
    /// pushed last, in one statement. `strpos` compares literally, where `LIKE` would read `%` and `_`.
    pub(crate) async fn search(
        &self,
        search: &Search<'_>,
        after: Option<&SearchKey>,
        limit: i64,
    ) -> Result<Vec<(SearchKey, Listing)>, sqlx::Error> {
        let readable: Option<Vec<Vec<u8>>> = search.readable.map(|ids| ids.iter().map(|id| id.to_vec()).collect());
        let rows = sqlx::query(concat!(
            "SELECT k.pushed_us, ",
            listing_columns!(),
            " FROM lorehub.repositories r
              CROSS JOIN LATERAL (SELECT (EXTRACT(EPOCH FROM r.last_push_at) * 1000000)::bigint AS pushed_us) k
              WHERE r.granted AND ($1::bytea[] IS NULL OR r.id = ANY($1))
                AND ($2::text = ''
                     OR strpos(lower(r.name), lower($2)) > 0
                     OR strpos(lower(r.description), lower($2)) > 0
                     OR EXISTS (SELECT 1 FROM unnest(r.topics) AS t (topic) WHERE strpos(t.topic, lower($2)) > 0))
                AND ($3::text = '' OR $3 = ANY(r.topics))
                AND ($4::bytea IS NULL
                     OR CASE WHEN $5::bigint IS NULL THEN k.pushed_us IS NULL AND r.id > $4
                             ELSE k.pushed_us IS NULL OR k.pushed_us < $5 OR (k.pushed_us = $5 AND r.id > $4) END)
              ORDER BY k.pushed_us DESC NULLS LAST, r.id LIMIT $6"
        ))
        .bind(readable)
        .bind(search.query)
        .bind(search.topic)
        .bind(after.map(|key| &key.id[..]))
        .bind(after.and_then(|key| key.pushed_us))
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                let listing = listing_of(row)?;
                let key = SearchKey {
                    pushed_us: row.try_get("pushed_us")?,
                    id: listing.id,
                };
                Ok((key, listing))
            })
            .collect()
    }

    /// Writes `new` to the granted row `id` while it still holds `shown`, a stored line ending read
    /// as LF. The comparison is the UPDATE's own, so of two edits over the same details the one that
    /// waits on the row lock compares the first one's values and answers [`Edited::Changed`].
    pub(crate) async fn update_details(
        &self,
        id: &RepositoryId,
        shown: Details<'_>,
        new: Details<'_>,
    ) -> Result<Edited, sqlx::Error> {
        let (found, edited): (bool, bool) = sqlx::query_as(
            "WITH edited AS (
                 UPDATE lorehub.repositories SET description = $2, topics = $3
                  WHERE id = $1 AND granted AND COALESCE(topics, '{}') = $5
                    AND replace(replace(description, E'\\r\\n', E'\\n'), E'\\r', E'\\n') IS NOT DISTINCT FROM $4
                 RETURNING id)
             SELECT EXISTS (SELECT 1 FROM lorehub.repositories WHERE id = $1 AND granted), EXISTS (SELECT 1 FROM edited)",
        )
        .bind(&id[..])
        .bind(new.description)
        .bind(new.topics)
        .bind(shown.description)
        .bind(shown.topics)
        .fetch_one(&self.pool)
        .await?;
        Ok(match (found, edited) {
            (_, true) => Edited::Now,
            (true, false) => Edited::Changed,
            (false, false) => Edited::Gone,
        })
    }

    /// Writes `user`'s `action` intent for `id`, live for ten minutes. A repeat replaces the
    /// earlier one, so a retry after a lost loreserver answer renews it under the user just checked.
    /// `created` is what a create intent carries; a delete intent has none.
    pub(crate) async fn write_intent(
        &self,
        id: &RepositoryId,
        action: &str,
        user: &str,
        created: Option<Creating<'_>>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO lorehub.repository_intents
                    (repository_id, action, user_id, name, description, default_branch, expires_at)
             VALUES ($1, $2, $3, $4, $5, $6, now() + interval '10 minutes')
             ON CONFLICT (repository_id, action) DO UPDATE
             SET user_id = EXCLUDED.user_id, name = EXCLUDED.name, description = EXCLUDED.description,
                 default_branch = EXCLUDED.default_branch, expires_at = EXCLUDED.expires_at",
        )
        .bind(&id[..])
        .bind(action)
        .bind(user)
        .bind(created.map(|c| c.name))
        .bind(created.map(|c| c.description))
        .bind(created.map(|c| c.default_branch))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The ids of `ids` that are registered and granted.
    pub(crate) async fn registered(&self, ids: &[RepositoryId]) -> Result<Vec<RepositoryId>, sqlx::Error> {
        let ids: Vec<Vec<u8>> = ids.iter().map(|id| id.to_vec()).collect();
        let rows: Vec<Vec<u8>> =
            sqlx::query_scalar("SELECT id FROM lorehub.repositories WHERE granted AND id = ANY($1)")
                .bind(ids)
                .fetch_all(&self.pool)
                .await?;
        Ok(rows.into_iter().filter_map(|id| id.try_into().ok()).collect())
    }
}

async fn registration_on<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    id: &RepositoryId,
) -> Result<Option<Registration>, sqlx::Error> {
    let row: Option<(String, String, bool)> =
        sqlx::query_as("SELECT name, registered_by, granted FROM lorehub.repositories WHERE id = $1")
            .bind(&id[..])
            .fetch_optional(executor)
            .await?;
    Ok(row.map(|(name, registered_by, granted)| Registration {
        name,
        registered_by,
        granted,
    }))
}
