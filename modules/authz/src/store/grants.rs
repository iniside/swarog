//! The grant rows' writes, and the count of players a `keep`-guarded write checks.

use sqlx::PgConnection;

use super::{Store, NOT_PURGED, ROLE_ANSWER};

impl Store {
    pub(crate) async fn upsert_grant_tx(
        &self,
        conn: &mut PgConnection,
        kind: &str,
        resource: &str,
        principal_kind: &str,
        principal_id: &str,
        role: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO authz.grants (kind, resource, principal_kind, principal_id, role) \
             VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT (kind, resource, principal_kind, principal_id) DO UPDATE SET role = EXCLUDED.role",
        )
        .bind(kind)
        .bind(resource)
        .bind(principal_kind)
        .bind(principal_id)
        .bind(role)
        .execute(&mut *conn)
        .await?;
        Ok(())
    }

    /// Inserts the grant only when the principal holds no role on the resource, in the one
    /// statement; whether a row went in.
    pub(crate) async fn insert_grant_absent_tx(
        &self,
        conn: &mut PgConnection,
        kind: &str,
        resource: &str,
        principal_kind: &str,
        principal_id: &str,
        role: &str,
    ) -> Result<bool, sqlx::Error> {
        let done = sqlx::query(
            "INSERT INTO authz.grants (kind, resource, principal_kind, principal_id, role) \
             VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT (kind, resource, principal_kind, principal_id) DO NOTHING",
        )
        .bind(kind)
        .bind(resource)
        .bind(principal_kind)
        .bind(principal_id)
        .bind(role)
        .execute(&mut *conn)
        .await?;
        Ok(done.rows_affected() > 0)
    }

    /// Sets the grant's role to `role` only while it is `shown`, in the one statement; whether a
    /// row changed.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn change_grant_tx(
        &self,
        conn: &mut PgConnection,
        kind: &str,
        resource: &str,
        principal_kind: &str,
        principal_id: &str,
        shown: &str,
        role: &str,
    ) -> Result<bool, sqlx::Error> {
        let done = sqlx::query(
            "UPDATE authz.grants SET role = $6 \
             WHERE kind = $1 AND resource = $2 AND principal_kind = $3 AND principal_id = $4 AND role = $5",
        )
        .bind(kind)
        .bind(resource)
        .bind(principal_kind)
        .bind(principal_id)
        .bind(shown)
        .bind(role)
        .execute(&mut *conn)
        .await?;
        Ok(done.rows_affected() > 0)
    }

    /// Deletes the grant, or with `shown` only while its role is `shown`, in the one
    /// statement; whether a row went.
    pub(crate) async fn delete_grant_tx(
        &self,
        conn: &mut PgConnection,
        kind: &str,
        resource: &str,
        principal_kind: &str,
        principal_id: &str,
        shown: Option<&str>,
    ) -> Result<bool, sqlx::Error> {
        let done = sqlx::query(
            "DELETE FROM authz.grants \
             WHERE kind = $1 AND resource = $2 AND principal_kind = $3 AND principal_id = $4 \
               AND ($5::text IS NULL OR role = $5)",
        )
        .bind(kind)
        .bind(resource)
        .bind(principal_kind)
        .bind(principal_id)
        .bind(shown)
        .execute(&mut *conn)
        .await?;
        Ok(done.rows_affected() > 0)
    }

    /// The players holding on the resource a role whose answer has `action`; clients, global
    /// roles and players authz recorded as deleted never count.
    pub(crate) async fn keepers_tx(
        &self,
        conn: &mut PgConnection,
        kind: &str,
        resource: &str,
        action: &str,
    ) -> Result<i64, sqlx::Error> {
        let sql = format!(
            "SELECT count(*) FROM authz.grants h \
             JOIN authz.roles r ON r.kind = h.kind AND r.name = h.role \
             JOIN authz.kinds k ON k.kind = h.kind \
             WHERE h.kind = $1 AND h.resource = $2 AND h.principal_kind = 'user' AND {NOT_PURGED} \
             AND $3::text = ANY({ROLE_ANSWER})"
        );
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(kind)
            .bind(resource)
            .bind(action)
            .fetch_one(&mut *conn)
            .await
    }
}
