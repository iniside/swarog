//! Setting an item's milestone against the local Postgres and the in-memory authz: one milestone per item under
//! concurrent sets, the refusals, a delete racing a set, the history of a set, a move and a clear, and the item reads
//! showing the milestone as its own field.

use opsapi::{Error, Status};
use sqlx::PgPool;
use trackerapi::{Item, ItemMilestone, Items, User};

use crate::item_writes::NOTHING_TO_CHANGE;
use crate::milestones::{MILESTONE_CLOSED, UNKNOWN_MILESTONE};
use crate::test_support::{assert_refused, fixture, new_item, who, Fixture, ALICE};
use crate::vocabulary_tests::lock_waiter_for;

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

impl Fixture {
    /// Sets the milestone of `item` at its version; an empty `milestone` clears it.
    async fn set_on(&self, item: &Item, milestone: &str) -> Result<Item, Error> {
        self.projects
            .set_item_milestone(
                who(ALICE),
                item.key.clone(),
                item.version,
                milestone.into(),
                String::new(),
                String::new(),
            )
            .await
    }
}

pub(crate) async fn milestone_links(pool: &PgPool, item: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM tracker.links WHERE kind = 'milestone' AND from_kind = 'item' AND from_id = $1",
    )
    .bind(item)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// The item's stored history as (reason, changes), oldest first.
pub(crate) async fn stored_history(pool: &PgPool, item: &str) -> Vec<(String, serde_json::Value)> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT reason, changes::text FROM tracker.item_history WHERE item_id = $1::uuid ORDER BY version",
    )
    .bind(item)
    .fetch_all(pool)
    .await
    .unwrap();
    rows.into_iter()
        .map(|(reason, changes)| (reason, serde_json::from_str(&changes).unwrap()))
        .collect()
}

#[tokio::test]
async fn two_concurrent_sets_leave_one_milestone_link_and_one_conflict() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let a = f.new_milestone(ALICE, &p, "Alpha").await.unwrap();
    let b = f.new_milestone(ALICE, &p, "Beta").await.unwrap();
    let item = f.create_item(ALICE, new_item(&p, "raced")).await.unwrap();

    let (x, y) = tokio::join!(f.set_on(&item, &a.id), f.set_on(&item, &b.id));
    let landed: Vec<_> = [&x, &y].into_iter().filter_map(|r| r.as_ref().ok()).collect();
    assert_eq!(landed.len(), 1, "{x:?} {y:?}");
    let refused: Vec<_> = [&x, &y].into_iter().filter_map(|r| r.as_ref().err()).collect();
    assert_eq!(refused[0].status, Status::Conflict, "{refused:?}");
    assert_eq!(milestone_links(&pool, &item.id).await, 1);
    assert_eq!(landed[0].version, item.version + 1);
}

#[tokio::test]
async fn a_milestone_of_another_project_a_closed_one_and_no_change_are_refused() {
    let f = fixture().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let other = f.create(ALICE, "OTH", false).await.unwrap().id;
    let elsewhere = f.new_milestone(ALICE, &other, "Elsewhere").await.unwrap();
    let open = f.new_milestone(ALICE, &p, "Open").await.unwrap();
    let closed = f.new_milestone(ALICE, &p, "Closed").await.unwrap();
    f.set_state_of(ALICE, &closed, "closed").await.unwrap();
    let item = f.create_item(ALICE, new_item(&p, "refused")).await.unwrap();

    assert_refused(
        f.set_on(&item, &elsewhere.id).await,
        Status::NotFound,
        UNKNOWN_MILESTONE,
    );
    assert_refused(f.set_on(&item, &closed.id).await, Status::Invalid, MILESTONE_CLOSED);
    assert_refused(f.set_on(&item, "").await, Status::Invalid, NOTHING_TO_CHANGE);
    let on = f.set_on(&item, &open.id).await.unwrap();
    assert_refused(f.set_on(&on, &open.id).await, Status::Invalid, NOTHING_TO_CHANGE);
}

#[tokio::test]
async fn a_delete_racing_a_move_off_its_milestone_ends_without_deadlock() {
    let f = fixture().await.patient();
    let pool = pool().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let gone = f.new_milestone(ALICE, &p, "Gone").await.unwrap();
    let next = f.new_milestone(ALICE, &p, "Next").await.unwrap();
    let item = f.create_item(ALICE, new_item(&p, "moved")).await.unwrap();
    let item = f.set_on(&item, &gone.id).await.unwrap();

    // Both wait on the deleted milestone's row, then run against each other once it is let go.
    let mut holder = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM tracker.milestones WHERE id = $1::uuid FOR UPDATE")
        .bind(&gone.id)
        .execute(&mut *holder)
        .await
        .unwrap();
    let release_once_both_wait = async {
        // 30 s each: under a loaded full-crate run the backends reach their lock wait late.
        lock_waiter_for("tracker.set_item_milestone", 1200).await;
        lock_waiter_for("tracker.delete_milestone", 1200).await;
        holder.commit().await.unwrap();
    };
    let (moved, deleted, ()) = tokio::join!(
        f.set_on(&item, &next.id),
        f.delete_of(ALICE, &gone),
        release_once_both_wait
    );
    deleted.expect("the delete lands");
    match &moved {
        Ok(m) => assert_eq!(m.milestone.as_ref().map(|m| m.id.as_str()), Some(next.id.as_str())),
        Err(e) => assert_eq!(e.status, Status::Conflict, "the delete bumped the item first: {e:?}"),
    }
    let on_gone = "SELECT count(*) FROM tracker.links WHERE kind = 'milestone' AND to_id = $1";
    let left: i64 = sqlx::query_scalar(on_gone)
        .bind(&gone.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
    assert!(milestone_links(&pool, &item.id).await <= 1);
}

#[tokio::test]
async fn a_set_a_move_and_a_clear_each_write_one_history_row_that_keeps_the_title() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let a = f.new_milestone(ALICE, &p, "Alpha").await.unwrap();
    let b = f.new_milestone(ALICE, &p, "Beta").await.unwrap();
    let item = f.create_item(ALICE, new_item(&p, "walked")).await.unwrap();
    let start = stored_history(&pool, &item.id).await.len();

    let set = f.set_on(&item, &a.id).await.unwrap();
    assert_eq!(
        (set.version, set.milestone.clone()),
        (
            item.version + 1,
            Some(ItemMilestone {
                id: a.id.clone(),
                title: a.title.clone()
            })
        )
    );
    let moved = f.set_on(&set, &b.id).await.unwrap();
    let cleared = f.set_on(&moved, "").await.unwrap();
    assert_eq!((cleared.version, cleared.milestone.clone()), (item.version + 3, None));
    let alpha = serde_json::json!({"id": a.id, "title": "Alpha"});
    let beta = serde_json::json!({"id": b.id, "title": "Beta"});
    let reason = "set-milestone".to_string();
    assert_eq!(
        stored_history(&pool, &item.id).await[start..],
        [
            (reason.clone(), serde_json::json!({"milestone": [null, alpha]})),
            (reason.clone(), serde_json::json!({"milestone": [alpha, beta]})),
            (reason, serde_json::json!({"milestone": [beta, null]})),
        ]
    );

    let on = f.set_on(&cleared, &a.id).await.unwrap();
    let a = f
        .projects
        .get_milestone(who(ALICE), p.clone(), a.id.clone())
        .await
        .unwrap()
        .row
        .milestone;
    f.delete_of(ALICE, &a).await.unwrap();
    let shown: Vec<(String, Option<Vec<serde_json::Value>>)> = f
        .projects
        .item_history(who(ALICE), on.key.clone(), String::new(), 10)
        .await
        .unwrap()
        .entries
        .into_iter()
        .take(3)
        .map(|e| (e.reason, e.changes.get("milestone").cloned()))
        .collect();
    let titled = |old: Option<&str>, new: Option<&str>| Some(vec![serde_json::json!(old), serde_json::json!(new)]);
    assert_eq!(
        shown,
        [
            ("milestone-deleted".to_string(), titled(Some("Alpha"), None)),
            ("set-milestone".to_string(), titled(None, Some("Alpha"))),
            ("set-milestone".to_string(), titled(Some("Beta"), None)),
        ],
        "the deleted milestone still reads by its title"
    );
}

#[tokio::test]
async fn the_item_shows_its_milestone_and_its_links_leave_the_edge_out() {
    let f = fixture().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let m = f.new_milestone(ALICE, &p, "Alpha").await.unwrap();
    let item = f.create_item(ALICE, new_item(&p, "shown")).await.unwrap();
    f.set_on(&item, &m.id).await.unwrap();

    let detail = f.projects.get_item(who(ALICE), item.key.clone()).await.unwrap();
    assert_eq!(
        detail.item.milestone,
        Some(ItemMilestone {
            id: m.id.clone(),
            title: m.title.clone()
        })
    );
    assert!(detail.links.iter().all(|l| l.kind != "milestone"), "{:?}", detail.links);
    let links = f
        .projects
        .item_links(who(ALICE), item.key.clone(), String::new(), 50)
        .await
        .unwrap()
        .links;
    assert!(links.iter().all(|l| l.kind != "milestone"), "{links:?}");
}

#[tokio::test]
async fn milestone_activity_names_an_area_by_the_items_own_project() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let other = f.create(ALICE, "OTH", false).await.unwrap().id;
    let core = f
        .projects
        .add_area(who(ALICE), other.clone(), "core".into())
        .await
        .unwrap();
    let m = f.new_milestone(ALICE, &p, "Alpha").await.unwrap();
    let item = f.create_item(ALICE, new_item(&other, "elsewhere")).await.unwrap();
    sqlx::query(
        "INSERT INTO tracker.links (id, from_kind, from_id, kind, to_kind, to_id, source) \
         VALUES (gen_random_uuid(), 'item', $1, 'milestone', 'milestone', $2, 'manual')",
    )
    .bind(&item.id)
    .bind(&m.id)
    .execute(&pool)
    .await
    .unwrap();
    f.projects
        .set_fields(
            who(ALICE),
            item.key.clone(),
            item.version,
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            Vec::new(),
            core.id,
            String::new(),
            String::new(),
            Vec::new(),
            String::new(),
            String::new(),
        )
        .await
        .unwrap();

    let detail = f.projects.get_milestone(who(ALICE), p, m.id).await.unwrap();
    let area = detail
        .activity
        .iter()
        .find(|a| a.item == item.key)
        .and_then(|a| a.changes.get("area").cloned());
    assert_eq!(area, Some(vec![serde_json::Value::Null, serde_json::json!("core")]));
}
