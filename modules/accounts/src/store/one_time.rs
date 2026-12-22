//! One-time tokens sent by mail (`accounts.one_time_tokens`) and how many such mails one address, one asking
//! account and the whole deployment may cause (`accounts.address_quotas`, see [`Quota`]).

use sha2::{Digest, Sha256};
use sqlx::PgConnection;

use super::agents::suspended_sql;
use super::Store;

/// What a one-time token may be spent on.
#[derive(Clone, Copy)]
pub(crate) enum Purpose {
    PasswordReset,
    EmailVerification,
}

impl Purpose {
    const fn name(self) -> &'static str {
        match self {
            Purpose::PasswordReset => "password_reset",
            Purpose::EmailVerification => "email_verification",
        }
    }

    pub(crate) const fn ttl_minutes(self) -> i32 {
        match self {
            Purpose::PasswordReset => 30,
            Purpose::EmailVerification => 24 * 60,
        }
    }

    /// Up to how many mails of a window one of this purpose may be. A verification leaves the last place to a
    /// reset, so nobody can spend an address's quota without a reset link reaching its owner.
    pub(crate) const fn quota(self) -> i32 {
        match self {
            Purpose::PasswordReset => QUOTA,
            Purpose::EmailVerification => QUOTA - 1,
        }
    }
}

/// How many mails an address may be asked for per [`QUOTA_WINDOW_MINUTES`], every purpose together.
pub(crate) const QUOTA: i32 = 3;

/// No longer than a reset token lives: someone else spending an address's quota leaves its owner a mail
/// whose link still works.
pub(crate) const QUOTA_WINDOW_MINUTES: i32 = Purpose::PasswordReset.ttl_minutes();

/// How many verification mails one account may ask for per [`ACCOUNT_WINDOW_MINUTES`], whatever the address.
pub(crate) const ACCOUNT_QUOTA: i32 = 5;
pub(crate) const ACCOUNT_WINDOW_MINUTES: i32 = 24 * 60;

const DEPLOYMENT_WINDOW_MINUTES: i32 = 60;

/// The prune knows a quota row's age but not its kind, so it keeps every row this long.
const LONGEST_WINDOW_MINUTES: i32 = ACCOUNT_WINDOW_MINUTES;

/// The primary key of the tokens leaves a user one per purpose, so a new one replaces the older. A quota row
/// is about any address, known or not, so it holds only a digest of it; `address_digest` is [`Quota::key`],
/// which for an account or the deployment is a digest of another kind.
pub(crate) const ONE_TIME_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS accounts.one_time_tokens (
	user_id      uuid        NOT NULL REFERENCES accounts.users(id) ON DELETE CASCADE,
	purpose      text        NOT NULL CHECK (purpose IN ('password_reset', 'email_verification')),
	token_digest bytea       NOT NULL UNIQUE,
	email        text        NOT NULL,
	created_at   timestamptz NOT NULL DEFAULT now(),
	expires_at   timestamptz NOT NULL,
	PRIMARY KEY (user_id, purpose)
);

CREATE TABLE IF NOT EXISTS accounts.address_quotas (
	address_digest    bytea       PRIMARY KEY,
	window_started_at timestamptz NOT NULL,
	requests          integer     NOT NULL
);"#;

/// Ends the user's older token of the same purpose.
const REPLACE_TOKEN_SQL: &str = "ON CONFLICT (user_id, purpose) DO UPDATE \
    SET token_digest = EXCLUDED.token_digest, email = EXCLUDED.email, \
        created_at = now(), expires_at = EXCLUDED.expires_at";

fn token_digest(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

pub(crate) fn address_digest(email: &str) -> Vec<u8> {
    Sha256::new()
        .chain_update(b"accounts.address-quota.v1\0")
        .chain_update(email.as_bytes())
        .finalize()
        .to_vec()
}

/// At most `limit` counts of `key` in a window that starts with its first one.
pub(crate) struct Quota {
    pub key: Vec<u8>,
    pub limit: i32,
    pub window_minutes: i32,
}

impl Quota {
    fn of_address(purpose: Purpose, email: &str) -> Quota {
        Quota {
            key: address_digest(email),
            limit: purpose.quota(),
            window_minutes: QUOTA_WINDOW_MINUTES,
        }
    }

    pub(crate) fn of_account(user_id: &str) -> Quota {
        Quota {
            key: Sha256::new()
                .chain_update(b"accounts.verification-account-quota.v1\0")
                .chain_update(user_id.as_bytes())
                .finalize()
                .to_vec(),
            limit: ACCOUNT_QUOTA,
            window_minutes: ACCOUNT_WINDOW_MINUTES,
        }
    }

    /// The verification mails of every account together.
    pub(crate) fn of_deployment(per_hour: i32) -> Quota {
        Quota {
            key: Sha256::digest(b"accounts.verification-deployment-quota.v1").to_vec(),
            limit: per_hour,
            window_minutes: DEPLOYMENT_WINDOW_MINUTES,
        }
    }
}

/// Counts one of the quota `$1` with limit `$2` and window `$3`; no row when none is left.
const COUNT_SQL: &str = "INSERT INTO accounts.address_quotas AS q (address_digest, window_started_at, requests) \
     VALUES ($1, now(), 1) \
     ON CONFLICT (address_digest) DO UPDATE \
        SET requests = CASE WHEN q.window_started_at <= now() - make_interval(mins => $3) \
                            THEN 1 ELSE q.requests + 1 END, \
            window_started_at = CASE WHEN q.window_started_at <= now() - make_interval(mins => $3) \
                                     THEN now() ELSE q.window_started_at END \
      WHERE q.requests < $2 OR q.window_started_at <= now() - make_interval(mins => $3)";

/// A request the quota let through.
pub(crate) struct Admitted {
    /// Whether any module subscribes to the mail command.
    pub mail_is_read: bool,
}

impl Store {
    /// Counts one request for a mail to `email` (normalised); `None` when `purpose` has no quota left. The row stays
    /// locked until the caller's transaction ends, so requests for one address run one by one. It is the first
    /// lock of that transaction, before any user row.
    pub async fn admit_mail_tx(
        &self,
        conn: &mut PgConnection,
        purpose: Purpose,
        email: &str,
    ) -> Result<Option<Admitted>, sqlx::Error> {
        let contract = mailevents::SEND_REQUESTED.contract();
        let quota = Quota::of_address(purpose, email);
        let mail_is_read: Option<bool> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "{COUNT_SQL} RETURNING asyncevents.has_subscriber($4, $5)"
        )))
        .bind(quota.key)
        .bind(quota.limit)
        .bind(quota.window_minutes)
        .bind(contract.topic)
        .bind(contract.version as i32)
        .fetch_optional(conn)
        .await?;
        Ok(mail_is_read.map(|mail_is_read| Admitted { mail_is_read }))
    }

    /// Counts one of `quota`, or answers `false` when none is left. In a transaction its row stays locked until the
    /// end, also when refused.
    pub async fn count(&self, db: impl sqlx::PgExecutor<'_>, quota: &Quota) -> Result<bool, sqlx::Error> {
        let done = sqlx::query(COUNT_SQL)
            .bind(&quota.key)
            .bind(quota.limit)
            .bind(quota.window_minutes)
            .execute(db)
            .await?;
        Ok(done.rows_affected() == 1)
    }

    /// Stores `token` as the reset token of the account that signs in with `email` and a password, answering
    /// the language of its customer profile (empty when unset). `None`, and nothing stored, when there is no
    /// such account or it is suspended.
    pub async fn put_reset_token_tx(
        &self,
        conn: &mut PgConnection,
        email: &str,
        token: &str,
    ) -> Result<Option<String>, sqlx::Error> {
        let sql = format!(
            "WITH account AS ( \
                 SELECT u.id FROM accounts.identities i JOIN accounts.users u ON u.id = i.user_id \
                  WHERE i.provider = $1 AND i.subject = $2 AND i.secret_hash IS NOT NULL AND NOT {suspended} \
                    FOR KEY SHARE OF u) \
             INSERT INTO accounts.one_time_tokens AS t (user_id, purpose, token_digest, email, expires_at) \
             SELECT id, $3, $4, $2, now() + make_interval(mins => $5) FROM account \
             {REPLACE_TOKEN_SQL} \
             RETURNING coalesce((SELECT c.language FROM accounts.customer_profiles c \
                                  WHERE c.user_id = t.user_id), '')",
            suspended = suspended_sql("u.id"),
        );
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(crate::providers::PASSWORD)
            .bind(email)
            .bind(Purpose::PasswordReset.name())
            .bind(token_digest(token))
            .bind(Purpose::PasswordReset.ttl_minutes())
            .fetch_optional(conn)
            .await
    }

    /// Stores `token` as the one that verifies `email` for `user_id`, whose row the caller has locked.
    pub async fn put_verification_token_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
        email: &str,
        token: &str,
    ) -> Result<(), sqlx::Error> {
        let sql = format!(
            "INSERT INTO accounts.one_time_tokens (user_id, purpose, token_digest, email, expires_at) \
             VALUES ($1::uuid, $2, $3, $4, now() + make_interval(mins => $5)) {REPLACE_TOKEN_SQL}"
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(user_id)
            .bind(Purpose::EmailVerification.name())
            .bind(token_digest(token))
            .bind(email)
            .bind(Purpose::EmailVerification.ttl_minutes())
            .execute(conn)
            .await?;
        Ok(())
    }

    /// Whose live token this is, with the emails that user signs in with, spending nothing.
    pub async fn one_time_token(
        &self,
        purpose: Purpose,
        token: &str,
    ) -> Result<Option<(String, Vec<String>)>, sqlx::Error> {
        let sql = format!(
            "SELECT t.user_id::text, \
                    ARRAY(SELECT i.subject FROM accounts.identities i \
                           WHERE i.user_id = t.user_id AND i.provider = $3) \
               FROM accounts.one_time_tokens t \
              WHERE t.token_digest = $1 AND t.purpose = $2 AND t.expires_at > now() AND NOT {}",
            suspended_sql("t.user_id"),
        );
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(token_digest(token))
            .bind(purpose.name())
            .bind(crate::providers::PASSWORD)
            .fetch_optional(&self.pool)
            .await
    }

    /// Spends a live token of `user_id`, whose row the caller has locked, answering the address it was mailed
    /// to; `None` when it is spent, replaced or expired, or the user is suspended.
    pub async fn take_one_time_token_tx(
        &self,
        conn: &mut PgConnection,
        purpose: Purpose,
        user_id: &str,
        token: &str,
    ) -> Result<Option<String>, sqlx::Error> {
        let sql = format!(
            "DELETE FROM accounts.one_time_tokens t \
              WHERE t.user_id = $1::uuid AND t.purpose = $2 AND t.token_digest = $3 AND t.expires_at > now() \
                AND NOT {} \
             RETURNING t.email",
            suspended_sql("t.user_id"),
        );
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(user_id)
            .bind(purpose.name())
            .bind(token_digest(token))
            .fetch_optional(conn)
            .await
    }

    /// Deletes the expired tokens and the quota rows whose window is over whatever their kind. It skips a row a mail
    /// is being written under, so it never waits for one while holding the others.
    pub async fn prune_one_time(&self, conn: &mut PgConnection) -> Result<(), sqlx::Error> {
        sqlx::query(
            "WITH tokens AS ( \
                 DELETE FROM accounts.one_time_tokens WHERE (user_id, purpose) IN ( \
                     SELECT user_id, purpose FROM accounts.one_time_tokens WHERE expires_at <= now() \
                        FOR UPDATE SKIP LOCKED)) \
             DELETE FROM accounts.address_quotas WHERE address_digest IN ( \
                 SELECT address_digest FROM accounts.address_quotas \
                  WHERE window_started_at <= now() - make_interval(mins => $1) \
                    FOR UPDATE SKIP LOCKED)",
        )
        .bind(LONGEST_WINDOW_MINUTES)
        .execute(conn)
        .await?;
        Ok(())
    }
}
