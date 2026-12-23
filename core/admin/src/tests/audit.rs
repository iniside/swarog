//! What the `admin.action` row of an invoke says it acted on.

use super::super::*;
use super::support::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_queue_action_on_an_item_naming_no_entity_audits_the_item() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-audit-item");
    let cookie = operator_cookie(&pool, &user).await;
    let kick = vec![action_decl("kick", ActionPoint::QueueRow("funds".to_string()), true)];
    let ledger = Held::new(user_owner(module("ledger", Vec::new(), kick, true)), &user);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let body = "_csrf=csrf&_item=job-1";
    let resp = portal_send(&engine, &st, &cookie, "/admin/_action/ledger/kick", body, false).await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    assert_eq!(action_rows(&pool, "target", "item job-1", "ledger.kick").await, 1);

    cleanup_user(&pool, &user).await;
}
