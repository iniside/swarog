//! The `oidc_client` entity label: each client id the portal asks about, answered with its
//! display name.

use controlplane::{CellKind, Primitive};

use crate::admin::text;
use crate::store::Store;

/// Each requested client's display name, keyed by id; an id naming no client is left out, so
/// the portal keeps the id.
pub(crate) async fn client_labels(store: &Store, refs: &[String]) -> sqlx::Result<Primitive> {
    let names = store.client_names(refs).await?;
    Ok(Primitive::ColumnCells(
        names
            .into_iter()
            .map(|(id, name)| (id, text(CellKind::Text, name)))
            .collect(),
    ))
}

#[cfg(test)]
#[path = "admin_client_label_tests.rs"]
mod tests;
