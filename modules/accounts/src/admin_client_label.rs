//! The `oidc_client` entity label: each client id the portal asks about, answered with its
//! display name.

use controlplane::{CellKind, Primitive};

use crate::admin::text;
use crate::store::Store;

impl Store {
    /// The display names of the clients in `ids` in one statement, keyed by client id; an id
    /// naming no client is absent.
    pub(crate) async fn client_names(&self, ids: &[String]) -> sqlx::Result<Vec<(String, String)>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        sqlx::query_as("SELECT client_id, display_name FROM accounts.oidc_clients WHERE client_id = ANY($1::text[])")
            .bind(ids)
            .fetch_all(&self.pool)
            .await
    }
}

/// Each requested client's display name, keyed by id; an id naming no client is left out, so
/// the portal keeps the id.
pub(crate) async fn client_labels(store: &Store, refs: &[String]) -> sqlx::Result<Primitive> {
    let names = store.client_names(refs).await?;
    Ok(Primitive::ColumnCells(names.into_iter().map(|(id, name)| (id, text(CellKind::Text, name))).collect()))
}

#[cfg(test)]
#[path = "admin_client_label_tests.rs"]
mod tests;
