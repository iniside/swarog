//! Customer profiles (`accounts.customer_profiles`).

use std::sync::LazyLock;

use accountsapi::CustomerDetails;
use sqlx::PgConnection;

use super::agents::suspended_sql;
use super::{is_canonical_uuid, rfc3339, Store};

/// One row per user who saved a profile; none reads as an empty profile. `email_verified_at` is about
/// the `contact_email` of the same row, which for an account with a sign-in email is a copy of it.
pub(crate) static CUSTOMER_PROFILES_DDL: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"
CREATE TABLE IF NOT EXISTS accounts.customer_profiles (
	user_id           uuid PRIMARY KEY REFERENCES accounts.users(id) ON DELETE CASCADE,
	contact_email     text        NOT NULL DEFAULT '' CHECK (octet_length(contact_email) <= {MAX_EMAIL}),
	email_verified_at timestamptz,
	first_name        text        NOT NULL DEFAULT '' CHECK (octet_length(first_name) <= {MAX_NAME}),
	last_name         text        NOT NULL DEFAULT '' CHECK (octet_length(last_name) <= {MAX_NAME}),
	phone             text        NOT NULL DEFAULT '' CHECK (octet_length(phone) <= {MAX_PHONE}),
	language          text        NOT NULL DEFAULT '' CHECK (octet_length(language) <= 35),
	updated_at        timestamptz NOT NULL DEFAULT now(),
	CHECK (email_verified_at IS NULL OR contact_email <> '')
);"#,
        MAX_EMAIL = accountsapi::MAX_EMAIL_BYTES,
        MAX_NAME = accountsapi::MAX_PERSON_NAME_BYTES,
        MAX_PHONE = accountsapi::MAX_PHONE_BYTES,
    )
});

/// A user as the profile operations need it, with the saved profile (empty when there is none).
#[derive(sqlx::FromRow)]
pub(crate) struct CustomerRow {
    pub is_agent: bool,
    pub suspended: bool,
    /// Whether every identity of the user is a guest's. A user without any, who cannot sign in, is none.
    pub is_guest: bool,
    /// The subjects of the user's password identities, oldest first; not every one is an email.
    pub sign_in_subjects: Vec<String>,
    pub contact_email: String,
    pub email_verified_at: Option<String>,
    pub first_name: String,
    pub last_name: String,
    pub phone: String,
    pub language: String,
}

impl Store {
    /// `None` when no user has this id.
    pub async fn customer(
        &self,
        db: impl sqlx::PgExecutor<'_>,
        user_id: &str,
    ) -> Result<Option<CustomerRow>, sqlx::Error> {
        if !is_canonical_uuid(user_id) {
            return Ok(None);
        }
        let sql = format!(
            "SELECT EXISTS (SELECT 1 FROM accounts.agents a WHERE a.agent_id = p.id) AS is_agent, \
                    {suspended} AS suspended, \
                    coalesce((SELECT bool_and(i.provider = $3) FROM accounts.identities i \
                               WHERE i.user_id = p.id), false) AS is_guest, \
                    coalesce((SELECT array_agg(i.subject ORDER BY i.created_at, i.subject) \
                                FROM accounts.identities i \
                               WHERE i.user_id = p.id AND i.provider = $2), '{{}}') AS sign_in_subjects, \
                    coalesce(c.contact_email, '') AS contact_email, \
                    {verified_at} AS email_verified_at, \
                    coalesce(c.first_name, '') AS first_name, \
                    coalesce(c.last_name, '') AS last_name, \
                    coalesce(c.phone, '') AS phone, \
                    coalesce(c.language, '') AS language \
               FROM accounts.users p \
               LEFT JOIN accounts.customer_profiles c ON c.user_id = p.id \
              WHERE p.id = $1::uuid",
            suspended = suspended_sql("p.id"),
            verified_at = rfc3339("c.email_verified_at"),
        );
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(user_id)
            .bind(crate::providers::PASSWORD)
            .bind(crate::providers::GUEST)
            .fetch_optional(db)
            .await
    }

    /// Records that the user proved `email`, which the caller read as their contact email under the user row
    /// lock. An address verified before keeps its time.
    pub async fn verify_contact_email_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
        email: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO accounts.customer_profiles AS c (user_id, contact_email, email_verified_at) \
             VALUES ($1::uuid, $2, now()) \
             ON CONFLICT (user_id) DO UPDATE \
                SET email_verified_at = CASE WHEN c.contact_email = EXCLUDED.contact_email \
                                             THEN coalesce(c.email_verified_at, now()) ELSE now() END, \
                    contact_email = EXCLUDED.contact_email, updated_at = now()",
        )
        .bind(user_id)
        .bind(email)
        .execute(conn)
        .await?;
        Ok(())
    }

    /// Creates the profile of a user inserted in this transaction with the sign-in email `email`.
    pub async fn insert_customer_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
        email: &str,
        language: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO accounts.customer_profiles (user_id, contact_email, language) VALUES ($1::uuid, $2, $3)",
        )
        .bind(user_id)
        .bind(email)
        .bind(language)
        .execute(conn)
        .await?;
        Ok(())
    }

    /// Saves `details` as the whole profile of a user whose row the caller has locked, answering when its
    /// contact email was verified: a changed one is not.
    pub async fn save_customer_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
        details: &CustomerDetails,
    ) -> Result<Option<String>, sqlx::Error> {
        let sql = format!(
            "INSERT INTO accounts.customer_profiles AS c \
                    (user_id, contact_email, first_name, last_name, phone, language) \
             VALUES ($1::uuid, $2, $3, $4, $5, $6) \
             ON CONFLICT (user_id) DO UPDATE \
                SET contact_email = EXCLUDED.contact_email, \
                    email_verified_at = CASE WHEN c.contact_email = EXCLUDED.contact_email \
                                             THEN c.email_verified_at END, \
                    first_name = EXCLUDED.first_name, last_name = EXCLUDED.last_name, \
                    phone = EXCLUDED.phone, language = EXCLUDED.language, updated_at = now() \
             RETURNING {}",
            rfc3339("c.email_verified_at"),
        );
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(user_id)
            .bind(&details.contact_email)
            .bind(&details.first_name)
            .bind(&details.last_name)
            .bind(&details.phone)
            .bind(&details.language)
            .fetch_one(conn)
            .await
    }
}
