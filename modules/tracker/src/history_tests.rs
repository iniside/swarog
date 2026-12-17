//! Tests for `Items::item_history`: pagination, actor labels (`"a deleted user"`, `"operator"`,
//! `"system"`), area/user hydration, and `"links"` target hydration + private filtering.

use opsapi::Status;
use sqlx::PgPool;
use trackerapi::{Item, Items, User, CONTRIBUTOR_ROLE, OBJECT_DOCUMENT, OBJECT_GIT_COMMIT, OBJECT_ITEM};

use crate::items::UNKNOWN_ITEM;
use crate::members::UNKNOWN_USER_NAME;
use crate::purge::sweep_tx;
use crate::query::{encode_cursor, encode_ts_cursor, FOREIGN_CURSOR};
use crate::service::MALFORMED_CURSOR;
use crate::test_support::{assert_refused, fixture, new_item, plan_body, who, Fixture, ALICE, BOB, CAROL};
use crate::vocabulary_store::{self, Kind};

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

fn items(f: &Fixture) -> &dyn Items {
    &f.projects
}

async fn create(f: &Fixture, project: &str, title: &str, body: &str) -> Item {
    let mut new = new_item(project, title);
    new.body = body.into();
    new.distinct_because = "history test".into();
    f.create_item(ALICE, new).await.unwrap()
}

#[tokio::test]
async fn item_history_pages_newest_first_and_rejects_bad_cursors() {
    let f = fixture().await;
    let swg = f.create(ALICE, "SWG", false).await.unwrap().id;
    let it = create(&f, &swg, "Initial", "").await;
    let it2 = create(&f, &swg, "Second", "").await;
    let mut current = it.clone();
    let none = String::new;
    for i in 2..=5 {
        current = items(&f)
            .set_fields(
                who(ALICE),
                current.key.clone(),
                current.version,
                format!("Title {i}"),
                none(),
                none(),
                none(),
                Vec::new(),
                none(),
                none(),
                none(),
                Vec::new(),
                none(),
                none(),
            )
            .await
            .unwrap();
    }
    assert_eq!(current.version, 5);

    let mut versions = Vec::new();
    let mut cursor = String::new();
    loop {
        let page = items(&f)
            .item_history(who(ALICE), it.key.clone(), cursor, 2)
            .await
            .unwrap();
        assert!(page.entries.len() <= 2);
        versions.extend(page.entries.iter().map(|e| e.version));
        if page.next.is_empty() {
            break;
        }
        cursor = page.next;
    }
    assert_eq!(versions, [5, 4, 3, 2, 1]);

    // First page with limit 2 gives next cursor; foreign / wrong-tag / malformed cursors fail.
    let first = items(&f)
        .item_history(who(ALICE), it.key.clone(), String::new(), 2)
        .await
        .unwrap();
    assert_eq!(first.entries.len(), 2);
    assert!(!first.next.is_empty());
    assert_refused(
        items(&f).item_history(who(ALICE), it2.key.clone(), first.next, 2).await,
        Status::Invalid,
        FOREIGN_CURSOR,
    );
    assert_refused(
        items(&f)
            .item_history(who(ALICE), it.key.clone(), encode_cursor(&it.id, 1), 2)
            .await,
        Status::Invalid,
        MALFORMED_CURSOR,
    );
    assert_refused(
        items(&f)
            .item_history(
                who(ALICE),
                it.key.clone(),
                encode_ts_cursor(&it.id, "comments", 1_700_000_000_000_000, &it.id),
                2,
            )
            .await,
        Status::Invalid,
        MALFORMED_CURSOR,
    );
    assert_refused(
        items(&f)
            .item_history(who(ALICE), it.key.clone(), String::new(), -1)
            .await,
        Status::Invalid,
        "limit: negative",
    );
    assert_refused(
        items(&f).item_history(who(BOB), it.key.clone(), String::new(), 0).await,
        Status::NotFound,
        UNKNOWN_ITEM,
    );
}

#[tokio::test]
async fn item_history_hydrates_actors_operator_system_deleted_users_areas_and_links() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = f.create(ALICE, "SWG", false).await.unwrap().id;
    let prv = f.create(ALICE, "PRV", false).await.unwrap().id;
    f.authz.grants(BOB, &swg, CONTRIBUTOR_ROLE);
    f.authz.grants(CAROL, &swg, CONTRIBUTOR_ROLE);
    // BOB cannot read PRV.
    let secret = create(&f, &prv, "Secret item", "").await;
    let pub_target = create(&f, &swg, "Target item", "").await;

    let area1 = f
        .projects
        .add_area(who(ALICE), "SWG".into(), "Backend".into())
        .await
        .unwrap();
    let area2 = f
        .projects
        .add_area(who(ALICE), "SWG".into(), "Frontend".into())
        .await
        .unwrap();
    // Create an item mentioning both a readable item and a private item, with area1, owner CAROL, on_behalf_of CAROL.
    let mut new = new_item(&swg, "Main item");
    new.body = format!("Refs {} and {}", pub_target.key, secret.key);
    new.area = area1.id.clone();
    new.owner = "Carol#0003".into();
    new.on_behalf_of = "Carol#0003".into();
    new.item_type = "bug".into();
    new.distinct_because = "history hydration".into();
    let it = f.create_item(BOB, new).await.unwrap();

    // Update area to area2, owner to Bob, and archive area1 afterwards (still must hydrate!).
    let none = String::new;
    let it = items(&f)
        .set_fields(
            who(ALICE),
            it.key.clone(),
            it.version,
            none(),
            none(),
            none(),
            none(),
            Vec::new(),
            area2.id.clone(),
            "Bob#0002".into(),
            none(),
            Vec::new(),
            none(),
            none(),
        )
        .await
        .unwrap();
    f.projects
        .archive_area(who(ALICE), "SWG".into(), area1.id.clone())
        .await
        .unwrap();

    // Link an external git commit and sync a document whose step creates a part-of link.
    items(&f)
        .link(
            who(ALICE),
            it.key.clone(),
            "originates-from".into(),
            OBJECT_GIT_COMMIT.into(),
            "deadbeef".into(),
            none(),
            none(),
        )
        .await
        .unwrap();
    let (doc_body, doc_steps, sections) = plan_body("My plan", "", "", "", &[("1", "", "Do", "body")]);
    let synced = items(&f)
        .sync_document(
            who(ALICE),
            "SWG".into(),
            "my-plan".into(),
            "plan".into(),
            "draft".into(),
            "My plan".into(),
            doc_body,
            doc_steps,
            0,
            none(),
            none(),
            none(),
            none(),
            sections,
        )
        .await
        .unwrap();
    let step_key = synced.steps[0].key.clone();

    // Remap bug -> chore via operator in vocabulary_store (writes actor NULL + operator set).
    let bug_ver: i32 = sqlx::query_scalar("SELECT version FROM tracker.types WHERE name = 'bug'")
        .fetch_one(&pool)
        .await
        .unwrap();
    let pgpipe_pool = f.pipe.clone();
    let archived = vocabulary_store::set_archived(&pgpipe_pool, Kind::Type, "bug", bug_ver, true)
        .await
        .unwrap();
    assert_eq!(archived, vocabulary_store::Outcome::Ok);
    let bug_ver2: i32 = sqlx::query_scalar("SELECT version FROM tracker.types WHERE name = 'bug'")
        .fetch_one(&pool)
        .await
        .unwrap();
    let remap = vocabulary_store::remap(&pgpipe_pool, Kind::Type, "bug", "chore", bug_ver2, "admin-alice")
        .await
        .unwrap();
    assert!(matches!(remap, vocabulary_store::Outcome::Remapped(_)));
    // Restore bug so other tests stay clean.
    let bug_ver3: i32 = sqlx::query_scalar("SELECT version FROM tracker.types WHERE name = 'bug'")
        .fetch_one(&pool)
        .await
        .unwrap();
    let _ = vocabulary_store::set_archived(&pgpipe_pool, Kind::Type, "bug", bug_ver3, false).await;

    // Purge CAROL -> clears actor/on_behalf_of on history rows (sets on_behalf_of_deleted = true)
    // and writes a reason = 'purge' row when clearing any remaining reference.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO tracker.purged_users (user_id) VALUES ($1::uuid)")
        .bind(CAROL)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    sweep_tx(&mut tx, 100).await.unwrap();
    tx.commit().await.unwrap();

    // BOB (who cannot read PRV) reads `it`'s history.
    let hist = items(&f)
        .item_history(who(BOB), it.key.clone(), String::new(), 50)
        .await
        .unwrap();
    // Version 1: create (actor = Bob#0002, on_behalf_of = "a deleted user", area = "Backend", owner = "a deleted user" (null after purge or deleted), links only SWG-1!)
    let v1 = hist.entries.iter().find(|e| e.version == 1).unwrap();
    assert_eq!(v1.actor, "Bob#0002");
    assert_eq!(v1.on_behalf_of, UNKNOWN_USER_NAME);
    assert_eq!(
        v1.changes["area"],
        vec![serde_json::json!(null), serde_json::json!("Backend")]
    );
    let links_added = v1.changes["links"][1].as_array().unwrap();
    assert_eq!(
        links_added.len(),
        1,
        "private target PRV-1 must be filtered out: {links_added:?}"
    );
    assert_eq!(links_added[0]["to"], pub_target.key);
    assert!(!format!("{:?}", v1.changes.get("links")).contains(&secret.key));
    assert!(!format!("{v1:?}").contains(&secret.id));

    // Version 2: set-fields (area Backend -> Frontend, owner -> Bob#0002).
    let v2 = hist.entries.iter().find(|e| e.version == 2).unwrap();
    assert_eq!(v2.actor, "Alice#0001");
    assert_eq!(
        v2.changes["area"],
        vec![serde_json::json!("Backend"), serde_json::json!("Frontend")]
    );
    assert_eq!(v2.changes["owner"][1], serde_json::json!("Bob#0002"));

    // Version 3: link to external git-commit kept as-is.
    let v3 = hist.entries.iter().find(|e| e.version == 3).unwrap();
    assert_eq!(v3.changes["links"][1][0]["to"], "deadbeef");

    // Version 4 (or remap): operator row -> actor must be "operator", never "admin-alice".
    let remap_entry = hist.entries.iter().find(|e| e.reason == "remap").unwrap();
    assert_eq!(remap_entry.actor, "operator");
    assert!(!format!("{remap_entry:?}").contains("admin-alice"));

    // Step task history: part-of link to document UUID hydrates to slug "my-plan".
    let step_hist = items(&f)
        .item_history(who(BOB), step_key, String::new(), 10)
        .await
        .unwrap();
    let step_v1 = step_hist.entries.iter().find(|e| e.version == 1).unwrap();
    assert_eq!(step_v1.changes["links"][1][0]["to_kind"], OBJECT_DOCUMENT);
    assert_eq!(step_v1.changes["links"][1][0]["to"], "my-plan");

    // Also test a pure private-only link history row (omits "links" completely for BOB) and a purge row ("system") + purged actor row ("a deleted user").
    let priv_only = create(&f, &swg, "Priv link host", "").await;
    items(&f)
        .link(
            who(ALICE),
            priv_only.key.clone(),
            "blocks".into(),
            OBJECT_ITEM.into(),
            secret.key.clone(),
            none(),
            none(),
        )
        .await
        .unwrap();
    // Create an item owned by BOB, then purge BOB to trigger a reason = 'purge' row.
    let bob_item = create(&f, &swg, "Bob item", "").await;
    items(&f)
        .set_fields(
            who(BOB),
            bob_item.key.clone(),
            bob_item.version,
            "Bob edited".into(),
            none(),
            none(),
            none(),
            Vec::new(),
            none(),
            "Bob#0002".into(),
            none(),
            Vec::new(),
            none(),
            none(),
        )
        .await
        .unwrap();
    // BOB cannot see PRV link on priv_only; ALICE can.
    let bob_priv_hist = items(&f)
        .item_history(who(BOB), priv_only.key.clone(), String::new(), 10)
        .await
        .unwrap();
    let bob_v2 = bob_priv_hist.entries.iter().find(|e| e.version == 2).unwrap();
    assert!(
        !bob_v2.changes.contains_key("links"),
        "all-private links entry must be omitted: {:?}",
        bob_v2.changes
    );
    let alice_priv_hist = items(&f)
        .item_history(who(ALICE), priv_only.key.clone(), String::new(), 10)
        .await
        .unwrap();
    let alice_v2 = alice_priv_hist.entries.iter().find(|e| e.version == 2).unwrap();
    assert_eq!(alice_v2.changes["links"][1][0]["to"], secret.key);

    // Now purge BOB so ALICE reads BOB's item history: actor=NULL non-purge -> "a deleted user", reason='purge' -> "system".
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO tracker.purged_users (user_id) VALUES ($1::uuid)")
        .bind(BOB)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    sweep_tx(&mut tx, 100).await.unwrap();
    tx.commit().await.unwrap();

    let purged_hist = items(&f)
        .item_history(who(ALICE), bob_item.key.clone(), String::new(), 10)
        .await
        .unwrap();
    let v2_purged_actor = purged_hist.entries.iter().find(|e| e.version == 2).unwrap();
    assert_eq!(v2_purged_actor.actor, UNKNOWN_USER_NAME);
    let purge_row = purged_hist.entries.iter().find(|e| e.reason == "purge").unwrap();
    assert_eq!(purge_row.actor, "system");
}
