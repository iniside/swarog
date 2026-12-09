//! The SQL layer over `lore.repositories`. Each method is one statement, except
//! [`Store::mark_granted`] and [`Store::rename_granted`]; the rules live in `service.rs`. The
//! writes that announce a registration change, [`Store::mark_granted`], [`Store::rename_granted`]
//! and [`Store::delete_granted`], run on the caller's transaction, which emits
//! `lore.repository_changed` beside them. It also reads and deletes the `lore.repository_intents`
//! rows a player op writes before it calls loreserver with the bridge's token, and takes a
//! repository's members lock ([`Store::lock_members_tx`]).

use sqlx::{PgConnection, PgExecutor, PgPool};

/// A repository id: Lore's 16-byte `Partition`.
pub(crate) type RepositoryId = [u8; 16];

/// The `action` of a create intent.
pub(crate) const CREATE_INTENT: &str = "create";
/// The `action` of a delete intent.
pub(crate) const DELETE_INTENT: &str = "delete";

/// The advisory-lock namespace of a repository's members lock (`pg_advisory_xact_lock(ns, key)`);
/// the key is `hashtext(repository)`. Apart from the bridge leader's class, so no repository's
/// key meets the leader's session lock.
pub(crate) const MEMBERS_LOCK_NS: i32 = 0x6c6f_726d;
const _: () = assert!(MEMBERS_LOCK_NS != crate::leader::LOCK_CLASS);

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

    /// The repository's members lock, held to the end of the transaction, as review's
    /// `lock_repository_tx` holds its repository lock. A transaction lock rather than a session
    /// one: a call cancelled while holding it drops the transaction, which releases it, where a
    /// session lock would ride the connection back into the pool.
    pub(crate) async fn lock_members_tx(&self, conn: &mut PgConnection, repository: &str) -> Result<(), sqlx::Error> {
        sqlx::query("SELECT pg_advisory_xact_lock($1, hashtext($2))")
            .bind(MEMBERS_LOCK_NS)
            .bind(repository)
            .execute(conn)
            .await?;
        Ok(())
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
        registration_on(&self.pool, id).await
    }

    /// As [`Store::registration`], on `conn`.
    pub(crate) async fn registration_tx(
        &self,
        conn: &mut PgConnection,
        id: &RepositoryId,
    ) -> Result<Option<Registration>, sqlx::Error> {
        registration_on(conn, id).await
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
            sqlx::query_scalar("SELECT name FROM lore.repositories WHERE id = $1 AND granted FOR UPDATE")
                .bind(&id[..])
                .fetch_optional(&mut *conn)
                .await?;
        match held {
            None => Ok(Renamed::Gone),
            Some(held) if held == name => Ok(Renamed::Same),
            Some(_) => {
                sqlx::query("UPDATE lore.repositories SET name = $2 WHERE id = $1")
                    .bind(&id[..])
                    .bind(name)
                    .execute(&mut *conn)
                    .await?;
                Ok(Renamed::Now)
            }
        }
    }

    /// The player of the create intent for `id` under `name`: one not expired, or one of any age
    /// whose player's row of `id` is pending, so an interrupted grant is settled by a later repeat.
    pub(crate) async fn create_intent(&self, id: &RepositoryId, name: &str) -> Result<Option<String>, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT i.player_id FROM lore.repository_intents i
             WHERE i.repository_id = $1 AND i.action = 'create' AND i.name = $2
               AND (i.expires_at > now() OR EXISTS (
                    SELECT 1 FROM lore.repositories r
                    WHERE r.id = i.repository_id AND r.registered_by = i.player_id AND NOT r.granted))",
        )
        .bind(&id[..])
        .bind(name)
        .fetch_optional(&self.pool)
        .await
    }

    /// The player of the delete intent for `id` that has not expired; without one the bridge client
    /// may not unregister `id`.
    pub(crate) async fn delete_intent(&self, id: &RepositoryId) -> Result<Option<String>, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT player_id FROM lore.repository_intents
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
        sqlx::query("DELETE FROM lore.repository_intents WHERE repository_id = $1 AND action = $2")
            .bind(&id[..])
            .bind(action)
            .execute(conn)
            .await?;
        Ok(())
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

    /// The names of the granted rows among `ids`.
    pub(crate) async fn names(&self, ids: &[RepositoryId]) -> Result<Vec<(RepositoryId, String)>, sqlx::Error> {
        let ids: Vec<Vec<u8>> = ids.iter().map(|id| id.to_vec()).collect();
        let rows: Vec<(Vec<u8>, String)> =
            sqlx::query_as("SELECT id, name FROM lore.repositories WHERE granted AND id = ANY($1)")
                .bind(ids)
                .fetch_all(&self.pool)
                .await?;
        Ok(rows.into_iter().filter_map(|(id, name)| Some((id.try_into().ok()?, name))).collect())
    }

    /// Writes `player`'s `action` intent for `id`, live for ten minutes. A repeat replaces the
    /// earlier one, so a retry after a lost loreserver answer renews it under the player just checked.
    pub(crate) async fn write_intent(
        &self,
        id: &RepositoryId,
        action: &str,
        player: &str,
        name: Option<&str>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO lore.repository_intents (repository_id, action, player_id, name, expires_at)
             VALUES ($1, $2, $3, $4, now() + interval '10 minutes')
             ON CONFLICT (repository_id, action) DO UPDATE
             SET player_id = EXCLUDED.player_id, name = EXCLUDED.name, expires_at = EXCLUDED.expires_at",
        )
        .bind(&id[..])
        .bind(action)
        .bind(player)
        .bind(name)
        .execute(&self.pool)
        .await?;
        Ok(())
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

async fn registration_on<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    id: &RepositoryId,
) -> Result<Option<Registration>, sqlx::Error> {
    let row: Option<(String, String, bool)> =
        sqlx::query_as("SELECT name, registered_by, granted FROM lore.repositories WHERE id = $1")
            .bind(&id[..])
            .fetch_optional(executor)
            .await?;
    Ok(row.map(|(name, registered_by, granted)| Registration { name, registered_by, granted }))
}
