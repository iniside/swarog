//! The password identities of one user.

use sqlx::PgConnection;

use super::{is_unique_violation, Store, StoreError};

impl Store {
    /// The email and stored hash of every `password` identity of a user that has one, oldest first.
    pub async fn password_hashes(&self, user_id: &str) -> Result<Vec<(String, String)>, sqlx::Error> {
        sqlx::query_as(
            "SELECT subject, secret_hash FROM accounts.identities \
              WHERE provider = $1 AND user_id = $2::uuid AND secret_hash IS NOT NULL \
              ORDER BY created_at, subject",
        )
        .bind(crate::providers::PASSWORD)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Replaces every `guest` identity of a user, whose row the caller has locked, with the password identity
    /// `email`, already used by the session the caller mints. The user's one-time and personal access tokens end,
    /// and their profile takes the email and `language`, keeping its other fields. Answers whether the email is
    /// verified, which it stays when it was the verified contact email. [`StoreError::Taken`] when `email` signs
    /// in another user.
    pub async fn replace_guest_login_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
        email: &str,
        secret_hash: &str,
        language: &str,
    ) -> Result<bool, StoreError> {
        let verified = sqlx::query_scalar(
            "WITH guests AS ( \
                 DELETE FROM accounts.identities WHERE user_id = $1::uuid AND provider = $2), \
             mailed AS (DELETE FROM accounts.one_time_tokens WHERE user_id = $1::uuid), \
             pats AS ( \
                 UPDATE accounts.personal_access_tokens SET revoked_at = now() \
                  WHERE user_id = $1::uuid AND revoked_at IS NULL), \
             login AS ( \
                 INSERT INTO accounts.identities (provider, subject, user_id, secret_hash, last_used_at) \
                 VALUES ($3, $4, $1::uuid, $5, now())) \
             INSERT INTO accounts.customer_profiles AS c (user_id, contact_email, language) \
             VALUES ($1::uuid, $4, $6) \
             ON CONFLICT (user_id) DO UPDATE \
                SET contact_email = EXCLUDED.contact_email, \
                    email_verified_at = CASE WHEN c.contact_email = EXCLUDED.contact_email \
                                             THEN c.email_verified_at END, \
                    language = EXCLUDED.language, updated_at = now() \
             RETURNING c.email_verified_at IS NOT NULL",
        )
        .bind(user_id)
        .bind(crate::providers::GUEST)
        .bind(crate::providers::PASSWORD)
        .bind(email)
        .bind(secret_hash)
        .bind(language)
        .fetch_one(conn)
        .await;
        verified.map_err(|e| {
            if is_unique_violation(&e) {
                StoreError::Taken
            } else {
                e.into()
            }
        })
    }
}
