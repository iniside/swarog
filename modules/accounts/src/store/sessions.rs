use std::time::Duration;

use sqlx::PgConnection;

use super::agents::suspended_sql;
use super::{is_canonical_uuid, rfc3339, Revocation, Store, LIVE_FAMILY};

type SessionRow = (
    String,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    String,
    String,
    String,
);

impl Store {
    pub async fn list_sessions(&self, user_id: &str) -> Result<Vec<accountsapi::SessionSummary>, sqlx::Error> {
        if !is_canonical_uuid(user_id) {
            return Ok(Vec::new());
        }
        let sql = format!(
            "SELECT f.id::text, f.client_id, c.display_name, f.grant_kind, f.user_agent, f.ip, \
                    {}, {}, {} \
               FROM accounts.token_families f \
               JOIN accounts.oidc_clients c ON c.client_id = f.client_id \
              WHERE f.user_id = $1::uuid AND {LIVE_FAMILY} \
              ORDER BY f.last_used_at DESC, f.created_at DESC",
            rfc3339("f.created_at"),
            rfc3339("f.last_used_at"),
            rfc3339("f.access_expires_at"),
        );
        let rows: Vec<SessionRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(user_id)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .map(
                |(
                    id,
                    client_id,
                    client_name,
                    grant_kind,
                    user_agent,
                    ip,
                    created_at,
                    last_used_at,
                    access_expires_at,
                )| accountsapi::SessionSummary {
                    id,
                    client_id,
                    client_name,
                    grant_kind,
                    user_agent,
                    ip,
                    created_at,
                    last_used_at,
                    access_expires_at,
                },
            )
            .collect())
    }

    /// Whether `user_id` is suspended ([`suspended_sql`]), and whether their newest user revocation is at most
    /// `age` old.
    pub(crate) async fn lasting_refusals_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
        age: Duration,
    ) -> Result<(bool, bool), sqlx::Error> {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {}, EXISTS (SELECT 1 FROM accounts.token_revocations \
                                 WHERE user_id = $1::uuid \
                                   AND revoked_at >= clock_timestamp() - make_interval(secs => $2))",
            suspended_sql("$1::uuid")
        )))
        .bind(user_id)
        .bind(age.as_secs_f64())
        .fetch_one(&mut *conn)
        .await
    }

    pub async fn kill_own_family_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
        family_id: &str,
    ) -> Result<bool, sqlx::Error> {
        let deleted = sqlx::query("DELETE FROM accounts.token_families WHERE id = $1::uuid AND user_id = $2::uuid")
            .bind(family_id)
            .bind(user_id)
            .execute(&mut *conn)
            .await?;
        if deleted.rows_affected() == 0 {
            return Ok(false);
        }
        self.insert_revocation_tx(conn, Revocation::Family(family_id)).await?;
        Ok(true)
    }
}
