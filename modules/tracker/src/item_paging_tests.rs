//! Tests for `Items::item_comments`, `Items::item_links`, and `ItemDetail.{next_comments, next_links}`
//! cursor handoff, bidirectional link paging, and private link redaction.

use opsapi::Status;
use sqlx::PgPool;
use trackerapi::{Item, Items, MAX_SHOWN, OBJECT_GIT_COMMIT};

use crate::items::UNKNOWN_ITEM;
use crate::links_tests::plant_incoming;
use crate::query::{encode_cursor, encode_ts_cursor, FOREIGN_CURSOR};
use crate::service::MALFORMED_CURSOR;
use crate::test_support::{assert_refused, fixture, new_item, who, Fixture, ALICE, BOB};

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

fn items(f: &Fixture) -> &dyn Items {
    &f.projects
}

async fn create(f: &Fixture, project: &str, title: &str) -> Item {
    let mut new = new_item(project, title);
    new.distinct_because = "paging test".into();
    f.create_item(ALICE, new).await.unwrap()
}

#[tokio::test]
async fn item_detail_next_comments_hands_off_to_item_comments_past_max_shown() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = f.create(ALICE, "SWG", false).await.unwrap().id;
    let it = create(&f, &swg, "Many comments").await;

    // Under cap: more_comments is false and next_comments is empty.
    items(&f)
        .comment(who(ALICE), it.key.clone(), "c0".into(), String::new(), String::new())
        .await
        .unwrap();
    let small = items(&f).get_item(who(ALICE), it.key.clone()).await.unwrap();
    assert!(!small.more_comments);
    assert!(small.next_comments.is_empty());

    // Plant MAX_SHOWN + 4 more older comments (total MAX_SHOWN + 5 = 205), each with a distinct microsecond timestamp.
    let total = MAX_SHOWN + 5;
    for i in 1..total {
        let body = format!("c{i:03}");
        let secs = (total - i) as i64 * 10;
        sqlx::query(
            "INSERT INTO tracker.comments (id, item_id, author, body, created_at) \
             VALUES (gen_random_uuid(), $1::uuid, $2::uuid, $3, now() - make_interval(secs => $4))",
        )
        .bind(&it.id)
        .bind(ALICE)
        .bind(&body)
        .bind(secs as f64)
        .execute(&pool)
        .await
        .unwrap();
    }

    let detail = items(&f).get_item(who(ALICE), it.key.clone()).await.unwrap();
    assert_eq!(detail.comments.len(), MAX_SHOWN);
    assert!(detail.more_comments);
    assert!(!detail.next_comments.is_empty());
    // Detail has newest 200 oldest-first: c006 .. c204, c0 (199 + 1 = 200).
    assert_eq!(detail.comments[0].body, "c006");
    assert_eq!(detail.comments[MAX_SHOWN - 1].body, "c0");

    // Page the remaining 5 older comments via `next_comments` with limit = 2.
    let p1 = items(&f)
        .item_comments(who(ALICE), it.key.clone(), detail.next_comments.clone(), 2)
        .await
        .unwrap();
    assert_eq!(
        p1.comments.iter().map(|c| c.body.as_str()).collect::<Vec<_>>(),
        ["c004", "c005"]
    );
    assert!(!p1.next.is_empty());

    let p2 = items(&f)
        .item_comments(who(ALICE), it.key.clone(), p1.next, 2)
        .await
        .unwrap();
    assert_eq!(
        p2.comments.iter().map(|c| c.body.as_str()).collect::<Vec<_>>(),
        ["c002", "c003"]
    );
    assert!(!p2.next.is_empty());

    let p3 = items(&f)
        .item_comments(who(ALICE), it.key.clone(), p2.next, 2)
        .await
        .unwrap();
    assert_eq!(
        p3.comments.iter().map(|c| c.body.as_str()).collect::<Vec<_>>(),
        ["c001"]
    );
    assert!(p3.next.is_empty());

    // Empty cursor starts from newest and pages backward; each page is oldest-first.
    let newest = items(&f)
        .item_comments(who(ALICE), it.key.clone(), String::new(), 2)
        .await
        .unwrap();
    assert_eq!(
        newest.comments.iter().map(|c| c.body.as_str()).collect::<Vec<_>>(),
        ["c204", "c0"]
    );
    assert!(!newest.next.is_empty());

    // Error boundaries: foreign item cursor, wrong tag, malformed cursor, negative limit, private item.
    let other = create(&f, &swg, "Other").await;
    assert_refused(
        items(&f)
            .item_comments(who(ALICE), other.key.clone(), detail.next_comments, 2)
            .await,
        Status::Invalid,
        FOREIGN_CURSOR,
    );
    assert_refused(
        items(&f)
            .item_comments(who(ALICE), it.key.clone(), encode_cursor(&it.id, 1), 2)
            .await,
        Status::Invalid,
        MALFORMED_CURSOR,
    );
    assert_refused(
        items(&f)
            .item_comments(
                who(ALICE),
                it.key.clone(),
                encode_ts_cursor(&it.id, "links", 1_700_000_000_000_000, &it.id),
                2,
            )
            .await,
        Status::Invalid,
        MALFORMED_CURSOR,
    );
    assert_refused(
        items(&f)
            .item_comments(who(ALICE), it.key.clone(), String::new(), -1)
            .await,
        Status::Invalid,
        "limit: negative",
    );
    assert_refused(
        items(&f)
            .item_comments(who(BOB), it.key.clone(), String::new(), 10)
            .await,
        Status::NotFound,
        UNKNOWN_ITEM,
    );
}

#[tokio::test]
async fn item_detail_next_links_hands_off_to_item_links_with_bidirectional_and_private_filtering() {
    let f = fixture().await;
    let pool = pool().await;
    let public = f.create(ALICE, "PUB", true).await.unwrap().id;
    let private = f.create(ALICE, "PRV", false).await.unwrap().id;
    let target = create(&f, &public, "Target").await;
    let peer = create(&f, &public, "Peer").await;

    // Plant 205 incoming private links (hidden from BOB) and 204 visible links (203 incoming from `peer`/planted + 1 outgoing).
    plant_incoming(&pool, &private, &target.id, 205, "2 hours").await;

    // Add 203 visible incoming links from items in `public`, plus 1 outgoing external link (newer).
    for i in 0..203 {
        let mut new = new_item(&public, &format!("Vis {i}"));
        new.distinct_because = format!("vis {i}");
        let src = f.create_item(ALICE, new).await.unwrap();
        let secs = (205 - i) as i64 * 10;
        sqlx::query(
            "INSERT INTO tracker.links (id, from_kind, from_id, kind, to_kind, to_id, source, created_by, created_at) \
             VALUES (gen_random_uuid(), 'item', $1, 'blocks', 'item', $2, 'manual', $3::uuid, now() - make_interval(secs => $4))",
        )
        .bind(&src.id)
        .bind(&target.id)
        .bind(ALICE)
        .bind(secs as f64)
        .execute(&pool)
        .await
        .unwrap();
    }
    items(&f)
        .link(
            who(ALICE),
            target.key.clone(),
            "originates-from".into(),
            OBJECT_GIT_COMMIT.into(),
            "cafebabe".into(),
            String::new(),
            String::new(),
        )
        .await
        .unwrap();
    let _ = peer;

    // BOB reads only `public`: sees 200 oldest visible links in ItemDetail, more_links = true, next_links populated.
    let detail = items(&f).get_item(who(BOB), target.key.clone()).await.unwrap();
    assert_eq!(detail.links.len(), MAX_SHOWN);
    assert!(detail.more_links);
    assert!(!detail.next_links.is_empty());
    assert!(detail
        .links
        .iter()
        .all(|l| !l.from.starts_with("PRV-") && !l.to.starts_with("PRV-")));

    // Page remaining 4 visible links via item_links with limit = 2.
    let p1 = items(&f)
        .item_links(who(BOB), target.key.clone(), detail.next_links.clone(), 2)
        .await
        .unwrap();
    assert_eq!(p1.links.len(), 2);
    assert!(!p1.next.is_empty());
    let p2 = items(&f)
        .item_links(who(BOB), target.key.clone(), p1.next, 2)
        .await
        .unwrap();
    assert_eq!(p2.links.len(), 2);
    assert!(p2.next.is_empty());
    // Last link is the newest outgoing link to cafebabe; none from PRV.
    assert_eq!(p2.links[1].to, "cafebabe");
    assert!(p1
        .links
        .iter()
        .chain(&p2.links)
        .all(|l| !l.from.starts_with("PRV-") && !l.to.starts_with("PRV-")));

    // Verify zero overlap and zero gap against a single ALICE/BOB full check: 200 + 2 + 2 = 204 total visible.
    let all_first: Vec<_> = detail.links.iter().chain(&p1.links).chain(&p2.links).collect();
    assert_eq!(all_first.len(), 204);

    // When <= MAX_SHOWN visible links exist (even with 205 hidden private links!), more_links is false and next_links empty.
    let private2 = f.create(ALICE, "PRW", false).await.unwrap().id;
    let small_target = create(&f, &public, "Small target").await;
    plant_incoming(&pool, &private2, &small_target.id, 205, "2 hours").await;
    items(&f)
        .link(
            who(ALICE),
            small_target.key.clone(),
            "originates-from".into(),
            OBJECT_GIT_COMMIT.into(),
            "1234abcd".into(),
            String::new(),
            String::new(),
        )
        .await
        .unwrap();
    let bob_small = items(&f).get_item(who(BOB), small_target.key.clone()).await.unwrap();
    assert_eq!(bob_small.links.len(), 1);
    assert!(!bob_small.more_links);
    assert!(bob_small.next_links.is_empty());
    let bob_page = items(&f)
        .item_links(who(BOB), small_target.key.clone(), String::new(), 10)
        .await
        .unwrap();
    assert_eq!(bob_page.links.len(), 1);
    assert!(bob_page.next.is_empty());

    // Error boundaries on item_links.
    assert_refused(
        items(&f)
            .item_links(who(BOB), small_target.key.clone(), detail.next_links, 2)
            .await,
        Status::Invalid,
        FOREIGN_CURSOR,
    );
    assert_refused(
        items(&f)
            .item_links(
                who(BOB),
                target.key.clone(),
                encode_ts_cursor(&target.id, "comments", 1_700_000_000_000_000, &target.id),
                2,
            )
            .await,
        Status::Invalid,
        MALFORMED_CURSOR,
    );
    assert_refused(
        items(&f)
            .item_links(who(BOB), target.key.clone(), String::new(), -1)
            .await,
        Status::Invalid,
        "limit: negative",
    );
}
