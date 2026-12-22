use sqlx::PgConnection;

use super::agents::suspended_sql;
use super::{is_canonical_uuid, render_handle, rfc3339, Revocation, Store, ACCESS_EXPIRES_AT_VERIFIES};

pub(crate) struct NewPat<'a> {
    pub(crate) user_id: &'a str,
    pub(crate) name: &'a str,
    pub(crate) prefix: &'a str,
    pub(crate) secret_hash: &'a [u8],
    pub(crate) scope_access: &'a str,
    pub(crate) scope_resource: Option<&'a str>,
    pub(crate) expires_in_days: i32,
    pub(crate) report: bool,
}

pub(crate) struct ActivePat {
    pub(crate) id: String,
    pub(crate) user_id: String,
    pub(crate) scope_access: String,
    pub(crate) scope_resource: Option<String>,
}

type PatColumns = (
    String,
    String,
    String,
    String,
    Option<String>,
    bool,
    String,
    String,
    Option<String>,
);

fn pat_summary_of(row: PatColumns) -> accountsapi::PatSummary {
    let (id, name, prefix, access, resource, report, created_at, expires_at, last_used_at) = row;
    accountsapi::PatSummary {
        id,
        name,
        prefix,
        access,
        resource,
        report,
        created_at,
        expires_at,
        last_used_at,
    }
}

impl Store {
    pub(crate) async fn create_pat_tx(
        &self,
        conn: &mut PgConnection,
        pat: NewPat<'_>,
    ) -> Result<Option<accountsapi::PatSummary>, sqlx::Error> {
        let sql = format!(
            "INSERT INTO accounts.personal_access_tokens \
                (user_id, name, prefix, secret_hash, scope_access, scope_resource, expires_at, report) \
             SELECT $1::uuid, $2, $3, $4, $5, $6, now() + make_interval(days => $7), $9 \
              WHERE (SELECT count(*) FROM accounts.personal_access_tokens \
                      WHERE user_id = $1::uuid AND revoked_at IS NULL AND expires_at > now()) < $8 \
             RETURNING id::text, name, prefix, scope_access, scope_resource, report, {}, {}, NULL::text",
            rfc3339("created_at"),
            rfc3339("expires_at"),
        );
        let row: Option<PatColumns> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(pat.user_id)
            .bind(pat.name)
            .bind(pat.prefix)
            .bind(pat.secret_hash)
            .bind(pat.scope_access)
            .bind(pat.scope_resource)
            .bind(pat.expires_in_days)
            .bind(accountsapi::MAX_PATS_PER_USER as i64)
            .bind(pat.report)
            .fetch_optional(&mut *conn)
            .await?;
        Ok(row.map(pat_summary_of))
    }

    pub async fn list_pats(&self, user_id: &str) -> Result<Vec<accountsapi::PatSummary>, sqlx::Error> {
        if !is_canonical_uuid(user_id) {
            return Ok(Vec::new());
        }
        let sql = format!(
            "SELECT id::text, name, prefix, scope_access, scope_resource, report, {}, {}, {} \
               FROM accounts.personal_access_tokens \
              WHERE user_id = $1::uuid AND revoked_at IS NULL \
              ORDER BY created_at DESC, id DESC",
            rfc3339("created_at"),
            rfc3339("expires_at"),
            rfc3339("last_used_at"),
        );
        let rows: Vec<PatColumns> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(user_id)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows.into_iter().map(pat_summary_of).collect())
    }

    pub(crate) async fn revoke_own_pat_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
        pat_id: &str,
    ) -> Result<bool, sqlx::Error> {
        let sql = format!(
            "UPDATE accounts.personal_access_tokens \
                SET revoked_at = COALESCE(revoked_at, now()) \
              WHERE id = $1::uuid AND user_id = $2::uuid AND revoked_at IS NULL \
             RETURNING coalesce({}, false)",
            ACCESS_EXPIRES_AT_VERIFIES,
        );
        let needs_revocation: Option<bool> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(pat_id)
            .bind(user_id)
            .fetch_optional(&mut *conn)
            .await?;
        let Some(needs_revocation) = needs_revocation else {
            return Ok(false);
        };
        if needs_revocation {
            self.insert_revocation_tx(conn, Revocation::Family(pat_id)).await?;
        }
        Ok(true)
    }

    pub(crate) async fn active_pat_by_hash(&self, secret_hash: &[u8]) -> Result<Option<ActivePat>, sqlx::Error> {
        let row: Option<(String, String, String, Option<String>)> = sqlx::query_as(
            "SELECT id::text, user_id::text, scope_access, scope_resource \
               FROM accounts.personal_access_tokens \
              WHERE secret_hash = $1 AND revoked_at IS NULL AND expires_at > now()",
        )
        .bind(secret_hash)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|(id, user_id, scope_access, scope_resource)| ActivePat {
            id,
            user_id,
            scope_access,
            scope_resource,
        }))
    }

    /// Stamps the use of the live PAT of `secret_hash` that may report on exactly `resource` and whose
    /// owner is not suspended, answering its owner; any other changes nothing and is `None`.
    pub(crate) async fn use_report_pat(
        &self,
        secret_hash: &[u8],
        resource: &str,
    ) -> Result<Option<String>, sqlx::Error> {
        let sql = format!(
            "UPDATE accounts.personal_access_tokens t \
                SET last_used_at = now() \
              WHERE t.secret_hash = $1 AND t.revoked_at IS NULL AND t.expires_at > now() \
                AND t.report AND t.scope_resource = $2 AND NOT {} \
             RETURNING t.user_id::text",
            suspended_sql("t.user_id"),
        );
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(secret_hash)
            .bind(resource)
            .fetch_optional(&self.pool)
            .await
    }

    pub(crate) async fn key_share_user_handle_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
    ) -> Result<Option<String>, sqlx::Error> {
        let row: Option<(String, String)> =
            sqlx::query_as("SELECT display_name, discriminator FROM accounts.users WHERE id = $1::uuid FOR KEY SHARE")
                .bind(user_id)
                .fetch_optional(&mut *conn)
                .await?;
        Ok(row.map(|(display_name, discriminator)| render_handle(&display_name, &discriminator)))
    }

    pub(crate) async fn lock_active_pat_tx(
        &self,
        conn: &mut PgConnection,
        pat_id: &str,
        user_id: &str,
        client_id: &str,
    ) -> Result<Option<(i64, i64)>, sqlx::Error> {
        sqlx::query_as(
            "SELECT floor(extract(epoch FROM expires_at))::int8, \
                    greatest( \
                      floor(extract(epoch FROM clock_timestamp())), \
                      (SELECT ceil(extract(epoch FROM max(r.revoked_at))) + 1 \
                         FROM accounts.token_revocations r \
                        WHERE r.user_id = $2::uuid AND r.expires_at > now()), \
                      (SELECT ceil(extract(epoch FROM max(r.revoked_at))) + 1 \
                         FROM accounts.token_revocations r \
                        WHERE r.client_id = $3 AND r.expires_at > now()) \
                    )::int8 \
               FROM accounts.personal_access_tokens \
              WHERE id = $1::uuid AND revoked_at IS NULL AND expires_at > now() \
                FOR UPDATE",
        )
        .bind(pat_id)
        .bind(user_id)
        .bind(client_id)
        .fetch_optional(&mut *conn)
        .await
    }

    pub(crate) async fn stamp_pat_used_tx(
        &self,
        conn: &mut PgConnection,
        pat_id: &str,
        access_expires_at_unix: i64,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE accounts.personal_access_tokens \
                SET last_used_at = now(), \
                    access_expires_at = GREATEST(COALESCE(access_expires_at, to_timestamp($2::bigint)), to_timestamp($2::bigint)) \
              WHERE id = $1::uuid",
        )
        .bind(pat_id)
        .bind(access_expires_at_unix)
        .execute(&mut *conn)
        .await?;
        Ok(())
    }
}
