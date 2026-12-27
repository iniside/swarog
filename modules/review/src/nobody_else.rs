//! Whether anybody but the author could approve a merge request, as lorehub answers it.

use lorehubapi::Revisions;
use tokio::time::Instant;

use crate::service::Service;

impl Service {
    /// Whether lorehub says before `until` that nobody but `author` holds `write` or `review` on `repository`.
    /// An answer that failed or came too late is no: the approvals stay required.
    pub(crate) async fn nobody_else_reviews(&self, repository: &str, author: &str, until: Instant) -> bool {
        // A purged author's id is empty.
        if author.is_empty() || Instant::now() >= until {
            return false;
        }
        let asked = Revisions::others_may_review(&**self.revisions(), repository.to_string(), author.to_string());
        match tokio::time::timeout_at(until, asked).await {
            Ok(Ok(others)) => !others,
            Ok(Err(e)) => {
                tracing::warn!(repository, error = %e.msg, "review: who else may review was not read");
                false
            }
            Err(_) => {
                tracing::warn!(repository, "review: reading who else may review took too long");
                false
            }
        }
    }
}
