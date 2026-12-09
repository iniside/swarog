//! The global role rows' writes and the read of one principal's global role.

use sqlx::PgConnection;

use super::{Store, NOT_PURGED};

impl Store {
    pub(crate) async fn upsert_global_role_tx(
        &self,
        conn: &mut PgConnection,
        kind: &str,
        principal_kind: &str,
        principal_id: &str,
        role: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO authz.global_roles (kind, principal_kind, principal_id, role) \
             VALUES ($1, $2, $3, $4) \
             ON CONFLICT (kind, principal_kind, principal_id) DO UPDATE SET role = EXCLUDED.role",
        )
        .bind(kind)
        .bind(principal_kind)
        .bind(principal_id)
        .bind(role)
        .execute(&mut *conn)
        .await?;
        Ok(())
    }

    /// Inserts the principal's global role only when it holds none on the kind, in the one
    /// statement; whether a row went in.
    pub(crate) async fn insert_global_role_absent_tx(
        &self,
        conn: &mut PgConnection,
        kind: &str,
        principal_kind: &str,
        principal_id: &str,
        role: &str,
    ) -> Result<bool, sqlx::Error> {
        let done = sqlx::query(
            "INSERT INTO authz.global_roles (kind, principal_kind, principal_id, role) \
             VALUES ($1, $2, $3, $4) \
             ON CONFLICT (kind, principal_kind, principal_id) DO NOTHING",
        )
        .bind(kind)
        .bind(principal_kind)
        .bind(principal_id)
        .bind(role)
        .execute(&mut *conn)
        .await?;
        Ok(done.rows_affected() > 0)
    }

    /// The principal's global role on the kind; none for a player or client recorded as deleted.
    pub(crate) async fn global_role_of(
        &self,
        kind: &str,
        principal_kind: &str,
        principal_id: &str,
    ) -> Result<Option<String>, sqlx::Error> {
        let sql = format!(
            "SELECT h.role FROM authz.global_roles h \
             WHERE h.kind = $1 AND h.principal_kind = $2 AND h.principal_id = $3 AND {NOT_PURGED}"
        );
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(kind)
            .bind(principal_kind)
            .bind(principal_id)
            .fetch_optional(&self.pool)
            .await
    }

    /// Sets the principal's global role to `role` only while it is `shown`, in the one
    /// statement; whether a row changed.
    pub(crate) async fn change_global_role_tx(
        &self,
        conn: &mut PgConnection,
        kind: &str,
        principal_kind: &str,
        principal_id: &str,
        shown: &str,
        role: &str,
    ) -> Result<bool, sqlx::Error> {
        let done = sqlx::query(
            "UPDATE authz.global_roles SET role = $5 \
             WHERE kind = $1 AND principal_kind = $2 AND principal_id = $3 AND role = $4",
        )
        .bind(kind)
        .bind(principal_kind)
        .bind(principal_id)
        .bind(shown)
        .bind(role)
        .execute(&mut *conn)
        .await?;
        Ok(done.rows_affected() > 0)
    }

    /// Deletes the principal's global role, or with `shown` only while it is `shown`, in the
    /// one statement; whether a row went.
    pub(crate) async fn delete_global_role(
        &self,
        kind: &str,
        principal_kind: &str,
        principal_id: &str,
        shown: Option<&str>,
    ) -> Result<bool, sqlx::Error> {
        let done = sqlx::query(
            "DELETE FROM authz.global_roles \
             WHERE kind = $1 AND principal_kind = $2 AND principal_id = $3 \
               AND ($4::text IS NULL OR role = $4)",
        )
        .bind(kind)
        .bind(principal_kind)
        .bind(principal_id)
        .bind(shown)
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected() > 0)
    }
}
