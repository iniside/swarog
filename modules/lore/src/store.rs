//! The SQL layer over `lore.repositories`. Each method is one statement; the rules live in
//! `service.rs`.

use sqlx::PgPool;

/// A repository id: Lore's 16-byte `Partition`.
pub(crate) type RepositoryId = [u8; 16];

#[derive(Clone)]
pub(crate) struct Store {
    pub(crate) pool: PgPool,
}

impl Store {
    pub(crate) fn new(pool: PgPool) -> Store {
        Store { pool }
    }

    /// Inserts the repository unless its id is registered; true when this call inserted it.
    pub(crate) async fn insert(&self, id: &RepositoryId, name: &str) -> Result<bool, sqlx::Error> {
        let inserted: Option<Vec<u8>> = sqlx::query_scalar(
            "INSERT INTO lore.repositories (id, name) VALUES ($1, $2)
             ON CONFLICT (id) DO NOTHING RETURNING id",
        )
        .bind(&id[..])
        .bind(name)
        .fetch_optional(&self.pool)
        .await?;
        Ok(inserted.is_some())
    }

    /// The name `id` is registered under, `None` when it is not registered.
    pub(crate) async fn name_of(&self, id: &RepositoryId) -> Result<Option<String>, sqlx::Error> {
        sqlx::query_scalar("SELECT name FROM lore.repositories WHERE id = $1")
            .bind(&id[..])
            .fetch_optional(&self.pool)
            .await
    }

    /// Deletes the repository; true when a row was deleted. With `name`, only a row registered
    /// under that name.
    pub(crate) async fn delete(&self, id: &RepositoryId, name: Option<&str>) -> Result<bool, sqlx::Error> {
        let done = sqlx::query("DELETE FROM lore.repositories WHERE id = $1 AND ($2::text IS NULL OR name = $2)")
            .bind(&id[..])
            .bind(name)
            .execute(&self.pool)
            .await?;
        Ok(done.rows_affected() > 0)
    }

    /// Up to `limit` ids in id order, after `after` when given.
    pub(crate) async fn page(&self, after: Option<&RepositoryId>, limit: i64) -> Result<Vec<RepositoryId>, sqlx::Error> {
        let rows: Vec<Vec<u8>> = sqlx::query_scalar(
            "SELECT id FROM lore.repositories WHERE $1::bytea IS NULL OR id > $1 ORDER BY id LIMIT $2",
        )
        .bind(after.map(|id| &id[..]))
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().filter_map(|id| id.try_into().ok()).collect())
    }

    /// The ids of `ids` that are registered.
    pub(crate) async fn registered(&self, ids: &[RepositoryId]) -> Result<Vec<RepositoryId>, sqlx::Error> {
        let ids: Vec<Vec<u8>> = ids.iter().map(|id| id.to_vec()).collect();
        let rows: Vec<Vec<u8>> = sqlx::query_scalar("SELECT id FROM lore.repositories WHERE id = ANY($1)")
            .bind(ids)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows.into_iter().filter_map(|id| id.try_into().ok()).collect())
    }
}
