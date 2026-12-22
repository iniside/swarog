//! Creating an item on a milestone against the local Postgres and the in-memory authz: the link, history and answer of
//! version 1, the refusals that write nothing, the duplicate check, a close or delete racing the create, and the
//! signature a boot leaves.

use opsapi::Status;
use sqlx::PgPool;
use trackerapi::{ItemMilestone, Items, User};

use crate::items::CreateItem;
use crate::milestone_items_tests::{milestone_links, stored_history};
use crate::milestones::{MALFORMED_MILESTONE, MILESTONE_CLOSED, UNKNOWN_MILESTONE};
use crate::schema::migrate;
use crate::schema_tests::DB_LOCK;
use crate::test_support::{assert_refused, fixture, new_item, who, ALICE};
use crate::vocabulary_tests::lock_waiter_for;

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

fn on(project: &str, title: &str, milestone: &str) -> CreateItem {
    CreateItem {
        milestone: Some(milestone.into()),
        ..new_item(project, title)
    }
}

/// (items, links, the project's last item number).
async fn stored(pool: &PgPool, project: &str) -> (i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM tracker.items), (SELECT count(*) FROM tracker.links), next_n::int8 \
         FROM tracker.projects WHERE id = $1::uuid",
    )
    .bind(project)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn an_item_created_on_a_milestone_is_on_it_from_version_1() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let m = f.new_milestone(ALICE, &p, "Alpha").await.unwrap();

    let item = f.create_item(ALICE, on(&p, "placed", &m.id)).await.unwrap();
    let alpha = ItemMilestone {
        id: m.id.clone(),
        title: "Alpha".into(),
    };
    assert_eq!((item.version, item.milestone.as_ref()), (1, Some(&alpha)));
    let read = f.projects.get_item(who(ALICE), item.key.clone()).await.unwrap().item;
    assert_eq!(read, item, "the create answers the item as a read does");

    assert_eq!(milestone_links(&pool, &item.id).await, 1);
    let link: (String, String, String) = sqlx::query_as(
        "SELECT to_id, source, created_by::text FROM tracker.links WHERE kind = 'milestone' AND from_id = $1",
    )
    .bind(&item.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(link, (m.id.clone(), "manual".to_string(), ALICE.to_string()));

    let history = stored_history(&pool, &item.id).await;
    assert_eq!(history.len(), 1, "{history:?}");
    assert_eq!(history[0].0, "create");
    assert_eq!(
        history[0].1["milestone"],
        serde_json::json!([null, {"id": m.id, "title": "Alpha"}])
    );
    let shown = f
        .projects
        .item_history(who(ALICE), item.key.clone(), String::new(), 10)
        .await
        .unwrap()
        .entries;
    assert_eq!(
        shown[0].changes.get("milestone"),
        Some(&vec![serde_json::Value::Null, serde_json::json!("Alpha")])
    );

    let rows = f.projects.list_milestones(who(ALICE), p).await.unwrap().milestones;
    assert_eq!((rows[0].milestone.id.as_str(), rows[0].total), (m.id.as_str(), 1));
}

#[tokio::test]
async fn a_create_without_a_milestone_is_on_none() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    f.new_milestone(ALICE, &p, "Alpha").await.unwrap();
    let item = f.create_item(ALICE, new_item(&p, "loose")).await.unwrap();
    assert_eq!((item.key.as_str(), item.version, item.milestone), ("SWG-1", 1, None));
    assert_eq!(milestone_links(&pool, &item.id).await, 0);
    let history = stored_history(&pool, &item.id).await;
    assert!(history[0].1.get("milestone").is_none(), "{history:?}");
}

#[tokio::test]
async fn a_refused_milestone_writes_no_item_and_uses_no_number() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let other = f.create(ALICE, "OTH", false).await.unwrap().id;
    let elsewhere = f.new_milestone(ALICE, &other, "Elsewhere").await.unwrap();
    let closed = f.new_milestone(ALICE, &p, "Closed").await.unwrap();
    f.set_state_of(ALICE, &closed, "closed").await.unwrap();
    // A close title: each refusal comes before the duplicate check.
    f.create_item(ALICE, new_item(&p, "refused")).await.unwrap();
    let before = stored(&pool, &p).await;

    let upper = closed.id.to_uppercase();
    for (milestone, status, msg) in [
        (
            "00000000-0000-4000-8000-0000000000aa",
            Status::NotFound,
            UNKNOWN_MILESTONE,
        ),
        (elsewhere.id.as_str(), Status::NotFound, UNKNOWN_MILESTONE),
        (closed.id.as_str(), Status::Invalid, MILESTONE_CLOSED),
        ("", Status::Invalid, MALFORMED_MILESTONE),
        ("Closed", Status::Invalid, MALFORMED_MILESTONE),
        (upper.as_str(), Status::Invalid, MALFORMED_MILESTONE),
    ] {
        assert_refused(f.create_checked(ALICE, on(&p, "refused", milestone)).await, status, msg);
        assert_eq!(stored(&pool, &p).await, before, "{milestone:?}");
    }
    let next = f.create_item(ALICE, new_item(&p, "unrelated words")).await.unwrap();
    assert_eq!(next.key, "SWG-2");
}

#[tokio::test]
async fn a_similar_title_on_a_milestone_answers_candidates_until_told_distinct() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let m = f.new_milestone(ALICE, &p, "Alpha").await.unwrap();
    let first = f
        .create_item(ALICE, new_item(&p, "Gateway drops the socket"))
        .await
        .unwrap();
    let before = stored(&pool, &p).await;

    let similar = on(&p, "Gateway drops the socket", &m.id);
    let answer = f.create_checked(ALICE, similar).await.unwrap();
    assert!(answer.created.is_none(), "{answer:?}");
    assert_eq!(answer.candidates[0].key, first.key);
    assert_eq!(stored(&pool, &p).await, before);

    let mut distinct = on(&p, "Gateway drops the socket", &m.id);
    distinct.distinct_because = "another socket".into();
    let item = f.create_item(ALICE, distinct).await.unwrap();
    assert_eq!(item.milestone.map(|m| m.title).as_deref(), Some("Alpha"));
    let changes = stored_history(&pool, &item.id).await.remove(0).1;
    assert_eq!(
        (&changes["distinct_because"][1], &changes["milestone"][1]["title"]),
        (&serde_json::json!("another socket"), &serde_json::json!("Alpha"))
    );
}

/// The create waits on the milestone's row before it locks the claimed item, then reads what the close or delete left.
#[tokio::test]
async fn a_create_waiting_on_a_milestone_that_closes_or_goes_is_refused_and_holds_no_claimed_item() {
    let f = fixture().await.patient();
    let pool = pool().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let claimed = f.create_item(ALICE, new_item(&p, "claimed")).await.unwrap();
    let claim = f
        .projects
        .claim(who(ALICE), claimed.key.clone(), String::new(), String::new(), 0)
        .await
        .unwrap();

    for (title, end, status, msg) in [
        (
            "Closing",
            "UPDATE tracker.milestones SET state = 'closed' WHERE id = $1::uuid",
            Status::Invalid,
            MILESTONE_CLOSED,
        ),
        (
            "Going",
            "DELETE FROM tracker.milestones WHERE id = $1::uuid",
            Status::NotFound,
            UNKNOWN_MILESTONE,
        ),
    ] {
        let m = f.new_milestone(ALICE, &p, title).await.unwrap();
        let before = stored(&pool, &p).await;
        let mut holder = pool.begin().await.unwrap();
        sqlx::query("SELECT 1 FROM tracker.milestones WHERE id = $1::uuid FOR UPDATE")
            .bind(&m.id)
            .execute(&mut *holder)
            .await
            .unwrap();
        let mut new = on(&p, "raced", &m.id);
        new.claim_token = claim.token.clone();
        let end_once_it_waits = async {
            lock_waiter_for("tracker.create_item", 1200).await;
            let mut probe = pool.begin().await.unwrap();
            sqlx::query("SELECT 1 FROM tracker.items WHERE id = $1::uuid FOR UPDATE NOWAIT")
                .bind(&claimed.id)
                .execute(&mut *probe)
                .await
                .expect("the waiting create holds no lock on the claimed item");
            probe.rollback().await.unwrap();
            sqlx::query(end).bind(&m.id).execute(&mut *holder).await.unwrap();
            holder.commit().await.unwrap();
        };
        let (created, ()) = tokio::join!(f.create_checked(ALICE, new), end_once_it_waits);
        assert_refused(created, status, msg);
        assert_eq!(stored(&pool, &p).await, before, "{title}");
    }
}

#[tokio::test]
async fn boot_over_the_create_before_milestones_leaves_one_signature() {
    let _lock = DB_LOCK.lock().await;
    let pool = pool().await;
    migrate(&pool).await.unwrap();
    sqlx::query(
        "CREATE FUNCTION tracker.create_item(uuid, text, text, text, text, text[], uuid, uuid, uuid, uuid, uuid, text, \
         text, text[], real, integer, text[], bigint[], boolean, uuid[], uuid) \
         RETURNS TABLE(out_status text) LANGUAGE sql AS 'SELECT NULL::text'",
    )
    .execute(&pool)
    .await
    .unwrap();
    let signatures = || async {
        sqlx::query_scalar::<_, String>(
            "SELECT oid::regprocedure::text FROM pg_proc \
             WHERE pronamespace = 'tracker'::regnamespace AND proname = 'create_item'",
        )
        .fetch_all(&pool)
        .await
        .unwrap()
    };
    assert_eq!(signatures().await.len(), 2, "the old one is seeded");
    migrate(&pool).await.unwrap();
    assert_eq!(
        signatures().await,
        ["tracker.create_item(uuid,text,text,text,text,text[],uuid,uuid,uuid,uuid,uuid,text,text,text[],real,integer,\
          text[],bigint[],boolean,uuid[],uuid,uuid)"]
    );
}
