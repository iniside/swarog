//! The SQL layer over `lore.repositories`. Each method is one statement, except
//! [`Store::mark_granted`] and [`Store::rename_granted`]; the rules live in `service.rs`. The
//! writes that announce a registration change, [`Store::mark_granted`], [`Store::rename_granted`]
//! and [`Store::delete_granted`], run on the caller's transaction, which emits
//! `lore.repository_changed` beside them.

use sqlx::{PgConnection, PgPool};

/// A repository id: Lore's 16-byte `Partition`.
pub(crate) type RepositoryId = [u8; 16];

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
    /// This call wrote the new name.
    Now,
    /// The granted row held that name when the write looked; a concurrent rename may have
    /// changed it since, so the row being still granted is all this answer claims.
    Same,
    /// No granted row of the id is there.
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
    /// inserted it.
    pub(crate) async fn insert(&self, id: &RepositoryId, name: &str, registered_by: &str) -> Result<bool, sqlx::Error> {
        let inserted: Option<Vec<u8>> = sqlx::query_scalar(
            "INSERT INTO lore.repositories (id, name, registered_by) VALUES ($1, $2, $3)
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
        let row: Option<(String, String, bool)> =
            sqlx::query_as("SELECT name, registered_by, granted FROM lore.repositories WHERE id = $1")
                .bind(&id[..])
                .fetch_optional(&self.pool)
                .await?;
        Ok(row.map(|(name, registered_by, granted)| Registration {
            name,
            registered_by,
            granted,
        }))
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
            "UPDATE lore.repositories SET granted = true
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
            sqlx::query_scalar("SELECT granted FROM lore.repositories WHERE id = $1 AND registered_by = $2")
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
        let done = sqlx::query("DELETE FROM lore.repositories WHERE id = $1 AND registered_by = $2 AND NOT granted")
            .bind(&id[..])
            .bind(registered_by)
            .execute(&self.pool)
            .await?;
        Ok(done.rows_affected() > 0)
    }

    /// Deletes the repository while it is not granted, whoever inserted it; true when it was
    /// deleted.
    pub(crate) async fn delete_unsettled(&self, id: &RepositoryId) -> Result<bool, sqlx::Error> {
        let done = sqlx::query("DELETE FROM lore.repositories WHERE id = $1 AND NOT granted")
            .bind(&id[..])
            .execute(&self.pool)
            .await?;
        Ok(done.rows_affected() > 0)
    }

    /// Deletes the repository while it is granted, on `conn`; its name when it was deleted.
    pub(crate) async fn delete_granted(&self, conn: &mut PgConnection, id: &RepositoryId) -> Result<Option<String>, sqlx::Error> {
        sqlx::query_scalar("DELETE FROM lore.repositories WHERE id = $1 AND granted RETURNING name")
            .bind(&id[..])
            .fetch_optional(&mut *conn)
            .await
    }

    /// Renames the repository while it is granted, on `conn`. Only a name that differs is
    /// written, so of two concurrent renames to one name one answers [`Renamed::Now`]: the other
    /// waits on the row lock, then finds the name.
    pub(crate) async fn rename_granted(
        &self,
        conn: &mut PgConnection,
        id: &RepositoryId,
        name: &str,
    ) -> Result<Renamed, sqlx::Error> {
        let renamed: Option<Vec<u8>> = sqlx::query_scalar(
            "UPDATE lore.repositories SET name = $2 WHERE id = $1 AND granted AND name <> $2 RETURNING id",
        )
        .bind(&id[..])
        .bind(name)
        .fetch_optional(&mut *conn)
        .await?;
        if renamed.is_some() {
            return Ok(Renamed::Now);
        }
        // The write skipped the row, so it was gone, ungranted or held `name`. A rename committed
        // since may have changed the name again, so the name is not compared here: a granted row
        // that is still there is never Gone.
        let granted: Option<bool> = sqlx::query_scalar("SELECT granted FROM lore.repositories WHERE id = $1 AND granted")
            .bind(&id[..])
            .fetch_optional(&mut *conn)
            .await?;
        Ok(match granted {
            Some(_) => Renamed::Same,
            None => Renamed::Gone,
        })
    }

    /// Up to `limit` granted ids in id order, after `after` when given.
    pub(crate) async fn page(&self, after: Option<&RepositoryId>, limit: i64) -> Result<Vec<RepositoryId>, sqlx::Error> {
        let rows: Vec<Vec<u8>> = sqlx::query_scalar(
            "SELECT id FROM lore.repositories WHERE granted AND ($1::bytea IS NULL OR id > $1) ORDER BY id LIMIT $2",
        )
        .bind(after.map(|id| &id[..]))
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().filter_map(|id| id.try_into().ok()).collect())
    }

    /// The ids of `ids` that are registered and granted.
    pub(crate) async fn registered(&self, ids: &[RepositoryId]) -> Result<Vec<RepositoryId>, sqlx::Error> {
        let ids: Vec<Vec<u8>> = ids.iter().map(|id| id.to_vec()).collect();
        let rows: Vec<Vec<u8>> = sqlx::query_scalar("SELECT id FROM lore.repositories WHERE granted AND id = ANY($1)")
            .bind(ids)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows.into_iter().filter_map(|id| id.try_into().ok()).collect())
    }
}
