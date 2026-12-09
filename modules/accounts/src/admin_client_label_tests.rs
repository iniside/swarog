//! The client label against the live database.

use std::collections::BTreeMap;
use std::sync::Arc;

use controlplane::{CellKind, PanelQuery, Primitive, Provider as _};
use testdb::test_pool;

use crate::admin::AccountsAdmin;
use crate::tests::{delete_client, insert_client, wired};

#[tokio::test]
async fn client_label_answers_the_display_name_and_leaves_out_an_unknown_id() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let id = insert_client(&pool, &[accountsapi::grant_types::CLIENT_CREDENTIALS]).await;
    let query = PanelQuery {
        module: "accounts".to_string(),
        contribution: "label.client".to_string(),
        entity: None,
        search: None,
        cursor: None,
        before: None,
        queue_state: None,
        range: None,
        params: BTreeMap::new(),
        refs: vec![id.clone(), "c_no_such_client".to_string()],
    };
    let answer = AccountsAdmin::new(Arc::clone(&svc)).panel(query).await;
    delete_client(&pool, &id).await;

    let Primitive::ColumnCells(cells) = answer.unwrap().primitive else {
        panic!("a client label answers ColumnCells");
    };
    assert_eq!(cells.len(), 1, "the unknown id is left out, so the portal keeps the id");
    let cell = &cells[&id];
    assert_eq!(cell.value, "accounts test client");
    assert_eq!(cell.kind, CellKind::Text);
}
