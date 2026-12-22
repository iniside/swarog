//! The password identities of one user.

use super::Store;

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
}
