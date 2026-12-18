//! The comment and link ops, the automatic mentions, link visibility and the project delete,
//! against the local Postgres, the in-memory authz and the in-memory directory.

use std::time::Duration;

use opsapi::{Error, Status};
use sqlx::PgPool;
use trackerapi::{
    Comment, Item, ItemDetail, Items, Link, CONTRIBUTOR_ROLE, LINK_ADDRESSES, LINK_PART_OF, MAX_DOC_MENTIONS,
    MAX_MENTIONS, MAX_SHOWN, OBJECT_DOCUMENT, OBJECT_GIT_COMMIT, OBJECT_ITEM, SOURCE_MANUAL, SOURCE_MENTION,
    SOURCE_SYNC, STATE_BLOCKED,
};

use crate::items::{AGENTS_UNAVAILABLE, AGENT_FOR_OWNER, UNKNOWN_ITEM};
use crate::links::{mentioned, AUTOMATIC_LINK, LINK_EXISTS, MILESTONE_LINK, NO_LINK, SELF_LINK};
use crate::members::UNKNOWN_USER_NAME;
use crate::purge::sweep_tx;
use crate::test_support::{assert_refused, fixture, new_item, who, Fixture, AGENT, ALICE, BOB, CAROL};

pub(crate) async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

fn items(f: &Fixture) -> &dyn Items {
    &f.projects
}

async fn get(f: &Fixture, user: &str, key: &str) -> ItemDetail {
    items(f).get_item(who(user), key.into()).await.unwrap()
}

async fn link(f: &Fixture, user: &str, from: &str, kind: &str, to_kind: &str, to: &str) -> Result<Link, Error> {
    items(f)
        .link(
            who(user),
            from.into(),
            kind.into(),
            to_kind.into(),
            to.into(),
            String::new(),
            String::new(),
        )
        .await
}

async fn unlink(f: &Fixture, user: &str, from: &str, kind: &str, to_kind: &str, to: &str) -> Result<(), Error> {
    items(f)
        .unlink(
            who(user),
            from.into(),
            kind.into(),
            to_kind.into(),
            to.into(),
            String::new(),
            String::new(),
        )
        .await
}

async fn comment(f: &Fixture, user: &str, key: &str, body: &str) -> Result<Comment, Error> {
    items(f)
        .comment(who(user), key.into(), body.into(), String::new(), String::new())
        .await
}

/// `key`'s body set to `body` at its current version, as `user`.
async fn set_body(f: &Fixture, user: &str, key: &str, body: &str) -> Item {
    let version = get(f, ALICE, key).await.item.version;
    let none = String::new;
    items(f)
        .set_fields(
            who(user),
            key.into(),
            version,
            none(),
            body.into(),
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
        .unwrap()
}

/// An item of `project` titled `title` with `body`, created by ALICE.
async fn item(f: &Fixture, project: &str, title: &str, body: &str) -> Item {
    let mut new = new_item(project, title);
    new.body = body.into();
    new.distinct_because = "a test item".into();
    f.create_item(ALICE, new).await.unwrap()
}

/// `(kind, to, source)` of each link `get` shows.
fn edges(detail: &ItemDetail) -> Vec<(String, String, String, String)> {
    detail
        .links
        .iter()
        .map(|l| (l.from.clone(), l.kind.clone(), l.to.clone(), l.source.clone()))
        .collect()
}

fn edge(from: &str, kind: &str, to: &str, source: &str) -> (String, String, String, String) {
    (from.into(), kind.into(), to.into(), source.into())
}

/// `(reason, removed source, added source, added source_ref, added count)` of every history row of the
/// item naming links, oldest first.
async fn link_history(
    pool: &PgPool,
    item_id: &str,
) -> Vec<(String, Option<String>, Option<String>, Option<String>, i32)> {
    sqlx::query_as(
        "SELECT reason, changes #>> '{links,0,0,source}', changes #>> '{links,1,0,source}', \
                changes #>> '{links,1,0,source_ref}', CASE jsonb_typeof(changes #> '{links,1}') WHEN 'array' THEN jsonb_array_length(changes #> '{links,1}') ELSE 0 END \
         FROM tracker.item_history WHERE item_id = $1::uuid AND changes ? 'links' ORDER BY version",
    )
    .bind(item_id)
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn link_rows(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM tracker.links")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Waits until the backend `pid` waits on a lock while `task` runs.
async fn wait_for_lock<T>(pool: &PgPool, pid: i32, task: &tokio::task::JoinHandle<T>) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let wait: Option<String> = sqlx::query_scalar("SELECT wait_event_type FROM pg_stat_activity WHERE pid = $1")
            .bind(pid)
            .fetch_optional(pool)
            .await
            .unwrap()
            .flatten();
        if wait.as_deref() == Some("Lock") {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the write never waited on a lock"
        );
        assert!(!task.is_finished(), "the write finished without waiting");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[test]
fn mentions_are_bounded_keys_deduplicated_and_capped() {
    let (keys, ns) = mentioned(
        "SWG-1, (AB-22) xSWG-3 SWG-4x SWG-01 A-1 ABCDEFGHIJK-1 SWG-1 swg-5 SWG- é SWG-6.",
        MAX_MENTIONS,
    );
    assert_eq!(keys, ["SWG", "AB", "SWG"]);
    assert_eq!(ns, [1, 22, 6]);
    let many: String = (1..=30).map(|n| format!("SWG-{n} ")).collect();
    let (keys, ns) = mentioned(&many, MAX_MENTIONS);
    assert_eq!(keys.len(), MAX_MENTIONS);
    assert_eq!(ns, (1..=20).collect::<Vec<i64>>());
    // A document body takes its own, larger cap: 201 keys link 200.
    let body: String = (1..=201).map(|n| format!("SWG-{n} ")).collect();
    let (keys, ns) = mentioned(&body, MAX_DOC_MENTIONS);
    assert_eq!((keys.len(), MAX_DOC_MENTIONS), (200, 200));
    assert_eq!(ns, (1..=200).collect::<Vec<i64>>());
}

/// A link's other end in a project the caller cannot read is left out both ways, never counted, and
/// nothing of it (key or count) shows; an external end always shows.
#[tokio::test]
async fn a_link_to_or_from_an_unreadable_item_is_hidden_both_ways() {
    let f = fixture().await;
    let public = f.create(ALICE, "PUB", true).await.unwrap().id;
    let private = f.create(ALICE, "PRV", false).await.unwrap().id;
    let shown = item(&f, &public, "shown", "").await;
    let hidden = item(&f, &private, "hidden", "").await;
    let blocker = item(&f, &private, "blocker", "").await;
    link(&f, ALICE, &shown.key, "discovered-from", "", &hidden.key)
        .await
        .unwrap();
    link(&f, ALICE, &blocker.key, "blocks", "", &shown.key).await.unwrap();
    let mentioner = item(&f, &private, "mentioner", &format!("see {}", shown.key)).await;
    link(&f, ALICE, &shown.key, "originates-from", OBJECT_GIT_COMMIT, "abc123")
        .await
        .unwrap();

    let all = get(&f, ALICE, &shown.key).await;
    assert_eq!(
        edges(&all),
        [
            edge(&shown.key, "discovered-from", &hidden.key, SOURCE_MANUAL),
            edge(&blocker.key, "blocks", &shown.key, SOURCE_MANUAL),
            edge(&mentioner.key, "mentions", &shown.key, SOURCE_MENTION),
            edge(&shown.key, "originates-from", "abc123", SOURCE_MANUAL),
        ]
    );
    let outsider = get(&f, CAROL, &shown.key).await;
    assert_eq!(
        edges(&outsider),
        [edge(&shown.key, "originates-from", "abc123", SOURCE_MANUAL)]
    );
    assert!(!outsider.more_links);
    assert!(!format!("{outsider:?}").contains("PRV"), "{outsider:?}");
    assert_refused(
        items(&f).get_item(who(CAROL), hidden.key.clone()).await,
        Status::NotFound,
        UNKNOWN_ITEM,
    );
}

/// A blocks link from an item the caller cannot read does not let it enter blocked.
#[tokio::test]
async fn only_a_readable_blocker_lets_an_item_enter_blocked() {
    let f = fixture().await;
    let public = f.create(ALICE, "PUB", true).await.unwrap().id;
    let private = f.create(ALICE, "PRV", false).await.unwrap().id;
    f.authz.grants(BOB, &public, CONTRIBUTOR_ROLE);
    let target = item(&f, &public, "target", "").await;
    let blocker = item(&f, &private, "blocker", "").await;
    link(&f, ALICE, &blocker.key, "blocks", "", &target.key).await.unwrap();
    let state = |user: &'static str| {
        items(&f).set_state(
            who(user),
            target.key.clone(),
            1,
            STATE_BLOCKED.into(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
        )
    };
    assert_refused(
        state(BOB).await,
        Status::Invalid,
        "state: blocked needs an incoming blocks link from an item the caller reads",
    );
    assert_eq!(state(ALICE).await.unwrap().state, STATE_BLOCKED);
}

#[tokio::test]
async fn link_and_unlink_check_the_pair_both_ends_and_write_history() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = f.create(ALICE, "SWG", false).await.unwrap().id;
    let other = f.create(ALICE, "OTH", false).await.unwrap().id;
    f.authz.grants(BOB, &swg, CONTRIBUTOR_ROLE);
    let a = item(&f, &swg, "a", "").await;
    let b = item(&f, &swg, "b", "").await;
    let unreadable = item(&f, &other, "c", "").await;

    let err = link(&f, BOB, &a.key, "duplicates", OBJECT_GIT_COMMIT, "abc")
        .await
        .unwrap_err();
    assert!(
        err.status == Status::Invalid && err.msg.starts_with("kind: with this to_kind not one of "),
        "{err:?}"
    );
    assert!(err.msg.contains("originates-from -> git-commit"), "{err:?}");
    let err = link(&f, BOB, &a.key, "relates", "", &b.key).await.unwrap_err();
    assert!(
        err.status == Status::Invalid && err.msg.starts_with("kind: not one of "),
        "{err:?}"
    );
    let err = link(&f, BOB, &a.key, "mentions", "commit", "abc").await.unwrap_err();
    assert!(
        err.status == Status::Invalid && err.msg.starts_with("to_kind: not one of "),
        "{err:?}"
    );
    assert_refused(
        link(&f, BOB, &a.key, "blocks", "", &a.key).await,
        Status::Invalid,
        SELF_LINK,
    );
    assert_refused(
        link(&f, BOB, &a.key, "blocks", "", &unreadable.key).await,
        Status::NotFound,
        UNKNOWN_ITEM,
    );
    assert_refused(
        link(&f, CAROL, &a.key, "blocks", "", &b.key).await,
        Status::NotFound,
        UNKNOWN_ITEM,
    );

    let made = link(&f, BOB, &a.key, "blocks", "item", &b.key).await.unwrap();
    assert_eq!(
        (made.from.as_str(), made.to.as_str(), made.created_by.as_str()),
        (a.key.as_str(), b.key.as_str(), "Bob#0002")
    );
    assert_refused(
        link(&f, BOB, &a.key, "blocks", "", &b.key).await,
        Status::Invalid,
        LINK_EXISTS,
    );
    assert_eq!(get(&f, BOB, &a.key).await.item.version, 2);
    assert_eq!(
        edges(&get(&f, BOB, &b.key).await),
        [edge(&a.key, "blocks", &b.key, SOURCE_MANUAL)]
    );

    unlink(&f, BOB, &a.key, "blocks", "", &b.key).await.unwrap();
    assert_refused(
        unlink(&f, BOB, &a.key, "blocks", "", &b.key).await,
        Status::NotFound,
        NO_LINK,
    );
    let after = get(&f, BOB, &a.key).await;
    assert_eq!((after.links.len(), after.item.version), (0, 3));
    assert_eq!(
        link_history(&pool, &a.id).await,
        [
            ("link".into(), None, Some(SOURCE_MANUAL.into()), None, 1),
            ("unlink".into(), Some(SOURCE_MANUAL.into()), None, None, 0),
        ]
    );
    assert!(
        link_history(&pool, &b.id).await.is_empty(),
        "history goes on the from item"
    );
}

/// A body's or comment's item keys link as mentions once, to readable items only, in the
/// writing transaction's history; an unlinked mention returns at the next save of its text.
#[tokio::test]
async fn mentions_link_readable_items_once_and_return_after_an_unlink() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = f.create(ALICE, "SWG", false).await.unwrap().id;
    let private = f.create(ALICE, "PRV", false).await.unwrap().id;
    f.authz.grants(BOB, &swg, CONTRIBUTOR_ROLE);
    let target = item(&f, &swg, "target", "").await;
    let secret = item(&f, &private, "secret", "").await;
    let a = item(&f, &swg, "a", &format!("dup of {}", target.key)).await;
    assert_eq!(
        edges(&get(&f, BOB, &a.key).await),
        [edge(&a.key, "mentions", &target.key, SOURCE_MENTION)]
    );
    assert_eq!(
        link_history(&pool, &a.id).await,
        [("create".into(), None, Some(SOURCE_MENTION.into()), None, 1)]
    );

    set_body(&f, BOB, &a.key, &format!("still {} and {}", target.key, secret.key)).await;
    assert_eq!(
        get(&f, ALICE, &a.key).await.links.len(),
        1,
        "a second save adds nothing; the unreadable key is not linked"
    );
    assert_eq!(link_history(&pool, &a.id).await.len(), 1);

    unlink(&f, BOB, &a.key, "mentions", "", &target.key).await.unwrap();
    assert!(get(&f, BOB, &a.key).await.links.is_empty());
    set_body(&f, BOB, &a.key, &format!("again {}", target.key)).await;
    assert_eq!(
        edges(&get(&f, BOB, &a.key).await),
        [edge(&a.key, "mentions", &target.key, SOURCE_MENTION)]
    );
    let rows = link_history(&pool, &a.id).await;
    assert_eq!(rows[1], ("unlink".into(), Some(SOURCE_MENTION.into()), None, None, 0));
    assert_eq!(
        rows[2],
        ("set-fields".into(), None, Some(SOURCE_MENTION.into()), None, 1)
    );

    let version = get(&f, BOB, &a.key).await.item.version;
    let plain = comment(&f, BOB, &a.key, "no keys here").await.unwrap();
    assert_eq!(
        (plain.author.as_str(), get(&f, BOB, &a.key).await.item.version),
        ("Bob#0002", version)
    );
    let b = item(&f, &swg, "b", "").await;
    let said = comment(&f, BOB, &a.key, &format!("see {} and {}", b.key, secret.key))
        .await
        .unwrap();
    let detail = get(&f, ALICE, &a.key).await;
    assert_eq!(detail.item.version, version + 1);
    let mention = detail
        .links
        .iter()
        .find(|l| l.to == b.key)
        .expect("the comment's mention");
    assert_eq!(
        (mention.source.as_str(), mention.source_ref.as_str()),
        (SOURCE_MENTION, said.id.as_str())
    );
    assert!(
        detail.links.iter().all(|l| l.to != secret.key),
        "BOB cannot read the secret item"
    );
    assert_eq!(
        link_history(&pool, &a.id).await[3],
        (
            "mention".into(),
            None,
            Some(SOURCE_MENTION.into()),
            Some(said.id.clone()),
            1
        )
    );
    assert_eq!(
        detail.comments.iter().map(|c| c.id.clone()).collect::<Vec<_>>(),
        [plain.id, said.id]
    );

    // ALICE reads the secret item, so her comment links it.
    comment(&f, ALICE, &a.key, &format!("{} too", secret.key))
        .await
        .unwrap();
    assert!(get(&f, ALICE, &a.key).await.links.iter().any(|l| l.to == secret.key));
    let err = comment(&f, BOB, &a.key, "").await.unwrap_err();
    assert_eq!(err.status, Status::Invalid);
}

#[tokio::test]
async fn get_shows_the_newest_comments_oldest_first_with_a_more_flag() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = f.create(ALICE, "SWG", false).await.unwrap().id;
    let a = item(&f, &swg, "a", "").await;
    sqlx::query(
        "INSERT INTO tracker.comments (id, item_id, author, body, created_at) \
         SELECT gen_random_uuid(), $1::uuid, $2::uuid, 'c' || n, now() - make_interval(secs => 1000 - n) \
         FROM generate_series(1, $3) AS n",
    )
    .bind(&a.id)
    .bind(ALICE)
    .bind(i32::try_from(MAX_SHOWN).unwrap() + 1)
    .execute(&pool)
    .await
    .unwrap();
    let detail = get(&f, ALICE, &a.key).await;
    assert!(detail.more_comments);
    assert_eq!(detail.comments.len(), MAX_SHOWN);
    assert_eq!(
        (
            detail.comments[0].body.as_str(),
            detail.comments[MAX_SHOWN - 1].body.as_str()
        ),
        ("c2", "c201")
    );
}

#[tokio::test]
async fn a_project_delete_leaves_no_link_rows() {
    let f = fixture().await;
    let pool = pool().await;
    let keep = f.create(ALICE, "KEEP", false).await.unwrap().id;
    let gone = f.create(ALICE, "GONE", false).await.unwrap().id;
    let kept = item(&f, &keep, "kept", "").await;
    let doomed = item(&f, &gone, "doomed", &format!("see {}", kept.key)).await;
    link(&f, ALICE, &kept.key, "blocks", "", &doomed.key).await.unwrap();
    link(&f, ALICE, &doomed.key, "originates-from", OBJECT_GIT_COMMIT, "abc")
        .await
        .unwrap();
    comment(&f, ALICE, &doomed.key, "a comment").await.unwrap();
    assert_eq!(link_rows(&pool).await, 3);
    sqlx::query("SELECT tracker.delete_project($1::uuid)")
        .bind(&gone)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(link_rows(&pool).await, 0);
    let comments: i64 = sqlx::query_scalar("SELECT count(*) FROM tracker.comments")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(comments, 0);
}

/// A link and a create naming an item of a project being deleted, and a create, comment and link
/// in that project itself, wait on that project's row lock and, once the delete commits, store no
/// item, comment or link in or to it: the create's `FOR NO KEY UPDATE` and the item writes' `FOR KEY
/// SHARE` of their own project both wait for the delete's `FOR UPDATE`.
#[tokio::test]
async fn a_link_or_create_racing_a_project_delete_waits_and_leaves_no_orphan() {
    let f = fixture().await;
    let pool = pool().await;
    let keep = f.create(ALICE, "KEEP", false).await.unwrap().id;
    let kept = item(&f, &keep, "kept", "").await;

    for write in ["link", "create", "own-create", "own-comment", "own-link"] {
        let gone = f.create(ALICE, "GONE", false).await.unwrap().id;
        let doomed = item(&f, &gone, "doomed", "").await;
        assert_eq!(doomed.key, "GONE-1");
        let mut delete = pool.begin().await.unwrap();
        sqlx::query("SELECT tracker.delete_project($1::uuid)")
            .bind(&gone)
            .execute(&mut *delete)
            .await
            .unwrap();
        let gone_id = gone.clone();
        let (racer, from, keep) = (pool.clone(), kept.id.clone(), keep.clone());
        let (pid_tx, pid_rx) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let mut conn = racer.acquire().await.unwrap();
            let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
                .fetch_one(&mut *conn)
                .await
                .unwrap();
            pid_tx.send(pid).unwrap();
            let sql = match write {
                "link" => "SELECT out_status FROM tracker.add_link($1::uuid, $2::uuid, 'blocks', 'item', $3, $4::uuid, \
                           $5::uuid, NULL, '')",
                "create" => "SELECT out_status FROM tracker.create_item($2::uuid, 'racer', '', 'bug', NULL, '{}', NULL, \
                             $5::uuid, NULL, $5::uuid, NULL, '', 'distinct', '{}', 0.3, 5, ARRAY['GONE'], ARRAY[1::bigint], \
                             false, ARRAY[$4::uuid], NULL::uuid) WHERE $1::text <> $3::text",
                "own-create" => "SELECT out_status FROM tracker.create_item($4::uuid, 'racer', '', 'bug', NULL, '{}', NULL, \
                                 $5::uuid, NULL, $5::uuid, NULL, '', 'distinct', '{}', 0.3, 5, '{}', '{}', false, '{}', NULL::uuid) \
                                 WHERE $1::text <> $2::text AND $3::text <> ''",
                "own-comment" => "SELECT out_status FROM tracker.add_comment($3::uuid, $4::uuid, 'racer', $5::uuid, NULL, '', \
                                  ARRAY['KEEP'], ARRAY[1::bigint], false, ARRAY[$2::uuid]) WHERE $1::text <> ''",
                _ => "SELECT out_status FROM tracker.add_link($3::uuid, $4::uuid, 'blocks', 'item', $1, $2::uuid, $5::uuid, \
                      NULL, '')",
            };
            let status: String = sqlx::query_scalar(sql)
                .bind(&from)
                .bind(&keep)
                .bind(&doomed.id)
                .bind(&gone)
                .bind(ALICE)
                .fetch_one(&mut *conn)
                .await
                .unwrap();
            status
        });
        let pid = pid_rx.await.unwrap();
        wait_for_lock(&pool, pid, &task).await;
        delete.commit().await.unwrap();
        let status = task.await.unwrap();
        let expected = match write {
            "link" => "gone-to",
            "create" => "ok",
            _ => "gone",
        };
        assert_eq!(status, expected, "{write}");
        assert_eq!(link_rows(&pool).await, 0, "{write} left a link to a deleted item");
        let (items, comments): (i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM tracker.items WHERE project_id = $1::uuid), (SELECT count(*) FROM tracker.comments)",
        )
        .bind(&gone_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            (items, comments),
            (0, 0),
            "{write} left an item or comment in a deleted project"
        );
    }
}

/// A create in project `$1` by `$3` whose body mentions item 1 of the project keyed `$2`, read through global read.
const MENTIONING_CREATE: &str =
    "SELECT out_status FROM tracker.create_item($1::uuid, 'mentioner', 'see', 'bug', NULL, '{}', NULL, \
                                 $3::uuid, NULL, $3::uuid, NULL, '', 'distinct', '{}', 0.3, 5, ARRAY[$2::text], \
                                 ARRAY[1::bigint], true, '{}', NULL::uuid)";

/// Two creates whose bodies mention an item of each other's project never wait on each other: the
/// first, still open, holds its own project `FOR NO KEY UPDATE` and the other's `FOR KEY SHARE`, and the
/// second takes the same locks the other way round without a lock wait. The creators differ: two
/// writes of one user queue on that user's lock before any project lock.
#[tokio::test]
async fn creates_mentioning_each_others_projects_do_not_wait_on_each_other() {
    let f = fixture().await;
    let pool = pool().await;
    let east = f.create(ALICE, "EAST", false).await.unwrap().id;
    let west = f.create(ALICE, "WEST", false).await.unwrap().id;
    item(&f, &east, "east", "").await;
    item(&f, &west, "west", "").await;

    let mut first = pool.begin().await.unwrap();
    let status: String = sqlx::query_scalar(MENTIONING_CREATE)
        .bind(&east)
        .bind("WEST")
        .bind(ALICE)
        .fetch_one(&mut *first)
        .await
        .unwrap();
    assert_eq!(status, "ok");

    let (racer, west_id) = (pool.clone(), west.clone());
    let (pid_tx, pid_rx) = tokio::sync::oneshot::channel();
    let second = tokio::spawn(async move {
        let mut conn = racer.acquire().await.unwrap();
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        pid_tx.send(pid).unwrap();
        let status: String = sqlx::query_scalar(MENTIONING_CREATE)
            .bind(&west_id)
            .bind("EAST")
            .bind(BOB)
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        status
    });
    let pid = pid_rx.await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !second.is_finished() {
        let wait: Option<String> = sqlx::query_scalar("SELECT wait_event_type FROM pg_stat_activity WHERE pid = $1")
            .bind(pid)
            .fetch_optional(&pool)
            .await
            .unwrap()
            .flatten();
        assert_ne!(
            wait.as_deref(),
            Some("Lock"),
            "the second create waited on the first one's lock"
        );
        assert!(
            tokio::time::Instant::now() < deadline,
            "the second create never finished"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(second.await.unwrap(), "ok");
    first.commit().await.unwrap();
    assert_eq!(link_rows(&pool).await, 2);
}

/// Plants `count` items of `project` (numbered from 1000), each with a `blocks` link to `to`, created
/// `age` ago.
pub(crate) async fn plant_incoming(pool: &PgPool, project: &str, to: &str, count: usize, age: &str) {
    sqlx::query(
        "WITH planted AS ( \
           INSERT INTO tracker.items (id, project_id, n, title, type) \
           SELECT gen_random_uuid(), $1::uuid, 999 + g, 'planted', 'bug' FROM generate_series(1, $3::int) g \
           RETURNING id) \
         INSERT INTO tracker.links (id, from_kind, from_id, kind, to_kind, to_id, source, created_at) \
         SELECT gen_random_uuid(), 'item', id::text, 'blocks', 'item', $2, 'manual', now() - $4::interval FROM planted",
    )
    .bind(project)
    .bind(to)
    .bind(count as i32)
    .bind(age)
    .execute(pool)
    .await
    .unwrap();
}

/// The link cap counts only the links the caller reads: hidden links neither fill a non-member's
/// page nor set its "more" flag, while a member sees them up to [`MAX_SHOWN`] and the flag.
#[tokio::test]
async fn the_link_cap_and_its_more_flag_count_only_readable_links() {
    let f = fixture().await;
    let pool = pool().await;
    let public = f.create(ALICE, "PUB", true).await.unwrap().id;
    let private = f.create(ALICE, "PRV", false).await.unwrap().id;

    // MAX_SHOWN hidden links, older, and two visible ones.
    let target = item(&f, &public, "target", "").await;
    plant_incoming(&pool, &private, &target.id, MAX_SHOWN, "2 hours").await;
    plant_incoming(&pool, &public, &target.id, 2, "1 hour").await;
    let outsider = get(&f, CAROL, &target.key).await;
    assert_eq!(outsider.links.len(), 2);
    assert!(
        outsider.links.iter().all(|l| l.from.starts_with("PUB-")),
        "{:?}",
        outsider.links
    );
    assert!(!outsider.more_links);
    let member = get(&f, ALICE, &target.key).await;
    assert_eq!(member.links.len(), MAX_SHOWN);
    assert!(member.more_links);

    // Exactly MAX_SHOWN visible links and one hidden one, the hidden one oldest.
    sqlx::query("DELETE FROM tracker.links").execute(&pool).await.unwrap();
    sqlx::query("DELETE FROM tracker.items WHERE n >= 1000")
        .execute(&pool)
        .await
        .unwrap();
    plant_incoming(&pool, &private, &target.id, 1, "2 hours").await;
    plant_incoming(&pool, &public, &target.id, MAX_SHOWN, "1 hour").await;
    let outsider = get(&f, CAROL, &target.key).await;
    assert_eq!(outsider.links.len(), MAX_SHOWN);
    assert!(outsider.links.iter().all(|l| l.from.starts_with("PUB-")));
    assert!(!outsider.more_links);
    let member = get(&f, ALICE, &target.key).await;
    assert_eq!(member.links.len(), MAX_SHOWN);
    assert!(member.more_links);
}

/// The sweep anonymises a deleted comment author and link creator, and marks a deleted
/// on_behalf_of of either.
#[tokio::test]
async fn the_sweep_anonymises_comment_authors_and_link_creators() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = f.create(ALICE, "SWG", false).await.unwrap().id;
    f.authz.grants(BOB, &swg, CONTRIBUTOR_ROLE);
    f.authz.grants(CAROL, &swg, CONTRIBUTOR_ROLE);
    let a = item(&f, &swg, "a", "").await;
    let b = item(&f, &swg, "b", "").await;
    comment(&f, BOB, &a.key, "bob's").await.unwrap();
    items(&f)
        .comment(
            who(CAROL),
            a.key.clone(),
            "for bob".into(),
            "Bob#0002".into(),
            String::new(),
        )
        .await
        .unwrap();
    link(&f, BOB, &a.key, "blocks", "", &b.key).await.unwrap();
    items(&f)
        .link(
            who(CAROL),
            b.key.clone(),
            "duplicates".into(),
            String::new(),
            a.key.clone(),
            "Bob#0002".into(),
            String::new(),
        )
        .await
        .unwrap();
    let version = get(&f, ALICE, &a.key).await.item.version;

    sqlx::query("INSERT INTO tracker.purged_users (user_id) VALUES ($1::uuid)")
        .bind(BOB)
        .execute(&pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    sweep_tx(&mut tx, 64).await.unwrap();
    tx.commit().await.unwrap();

    let detail = get(&f, ALICE, &a.key).await;
    let comments: Vec<(&str, &str)> = detail
        .comments
        .iter()
        .map(|c| (c.author.as_str(), c.on_behalf_of.as_str()))
        .collect();
    assert_eq!(comments, [(UNKNOWN_USER_NAME, ""), ("Carol#0003", UNKNOWN_USER_NAME)]);
    let links: Vec<(&str, &str)> = detail
        .links
        .iter()
        .map(|l| (l.created_by.as_str(), l.on_behalf_of.as_str()))
        .collect();
    assert_eq!(links, [(UNKNOWN_USER_NAME, ""), ("Carol#0003", UNKNOWN_USER_NAME)]);
    let naming: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM tracker.comments WHERE author = $1::uuid OR on_behalf_of = $1::uuid) \
              + (SELECT count(*) FROM tracker.links WHERE created_by = $1::uuid OR on_behalf_of = $1::uuid)",
    )
    .bind(BOB)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(naming, 0);
    let swept: bool =
        sqlx::query_scalar("SELECT swept_at IS NOT NULL FROM tracker.purged_users WHERE user_id = $1::uuid")
            .bind(BOB)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(swept);
    assert_eq!(
        detail.item.version, version,
        "clearing a comment or link changes no item version"
    );
}

async fn comment_for(f: &Fixture, user: &str, key: &str, on_behalf_of: &str) -> Result<Comment, Error> {
    items(f)
        .comment(
            who(user),
            key.into(),
            "a comment".into(),
            on_behalf_of.into(),
            String::new(),
        )
        .await
}

#[tokio::test]
async fn an_agent_comments_on_behalf_of_its_owner_only() {
    let f = fixture().await;
    let swg = f.create(ALICE, "SWG", false).await.unwrap().id;
    f.authz.grants(BOB, &swg, CONTRIBUTOR_ROLE);
    f.authz.grants(AGENT, &swg, CONTRIBUTOR_ROLE);
    f.agents.owns(BOB, AGENT);
    let key = item(&f, &swg, "t", "").await.key;
    let unnamed = comment_for(&f, AGENT, &key, "").await.unwrap();
    assert_eq!(
        (unnamed.author.as_str(), unnamed.on_behalf_of.as_str()),
        ("Agent#0004", "Bob#0002")
    );
    assert_eq!(
        comment_for(&f, AGENT, &key, "Bob#0002").await.unwrap().on_behalf_of,
        "Bob#0002"
    );
    assert_refused(
        comment_for(&f, AGENT, &key, "Alice#0001").await,
        Status::Invalid,
        &format!("on_behalf_of: {AGENT_FOR_OWNER}"),
    );
    // A human caller is unchanged.
    assert_eq!(
        comment_for(&f, BOB, &key, "Alice#0001").await.unwrap().on_behalf_of,
        "Alice#0001"
    );
    assert_eq!(comment_for(&f, BOB, &key, "").await.unwrap().on_behalf_of, "");

    f.agents.owns(CAROL, AGENT);
    assert_refused(
        comment_for(&f, AGENT, &key, "").await,
        Status::Invalid,
        "on_behalf_of: holds no role on the project",
    );
    f.agents.go_down();
    assert_refused(
        comment_for(&f, AGENT, &key, "").await,
        Status::Unavailable,
        AGENTS_UNAVAILABLE,
    );
    assert_refused(
        comment_for(&f, BOB, &key, "").await,
        Status::Unavailable,
        AGENTS_UNAVAILABLE,
    );
}

async fn link_for(f: &Fixture, user: &str, from: &str, to: &str, on_behalf_of: &str) -> Result<Link, Error> {
    items(f)
        .link(
            who(user),
            from.into(),
            "blocks".into(),
            "item".into(),
            to.into(),
            on_behalf_of.into(),
            String::new(),
        )
        .await
}

async fn unlink_for(f: &Fixture, user: &str, from: &str, to: &str, on_behalf_of: &str) -> Result<(), Error> {
    items(f)
        .unlink(
            who(user),
            from.into(),
            "blocks".into(),
            "item".into(),
            to.into(),
            on_behalf_of.into(),
            String::new(),
        )
        .await
}

#[tokio::test]
async fn an_agent_links_and_unlinks_on_behalf_of_its_owner_only() {
    let f = fixture().await;
    let swg = f.create(ALICE, "SWG", false).await.unwrap().id;
    f.authz.grants(BOB, &swg, CONTRIBUTOR_ROLE);
    f.authz.grants(AGENT, &swg, CONTRIBUTOR_ROLE);
    f.agents.owns(BOB, AGENT);
    let (a, b) = (item(&f, &swg, "a", "").await.key, item(&f, &swg, "b", "").await.key);
    let for_owner = format!("on_behalf_of: {AGENT_FOR_OWNER}");

    assert_refused(
        link_for(&f, AGENT, &a, &b, "Alice#0001").await,
        Status::Invalid,
        &for_owner,
    );
    let made = link_for(&f, AGENT, &a, &b, "").await.unwrap();
    assert_eq!(
        (made.created_by.as_str(), made.on_behalf_of.as_str()),
        ("Agent#0004", "Bob#0002")
    );
    assert_refused(
        unlink_for(&f, AGENT, &a, &b, "Alice#0001").await,
        Status::Invalid,
        &for_owner,
    );
    unlink_for(&f, AGENT, &a, &b, "Bob#0002").await.unwrap();
    assert_eq!(
        link_for(&f, AGENT, &a, &b, "Bob#0002").await.unwrap().on_behalf_of,
        "Bob#0002"
    );
    unlink_for(&f, AGENT, &a, &b, "").await.unwrap();
    // A human caller is unchanged.
    assert_eq!(
        link_for(&f, BOB, &a, &b, "Alice#0001").await.unwrap().on_behalf_of,
        "Alice#0001"
    );
    unlink_for(&f, BOB, &a, &b, "Alice#0001").await.unwrap();
}

/// A link from `item` inserted as an automatic write does it; the refusing constraint's name on error.
async fn automatic_link(
    pool: &PgPool,
    item: &Item,
    kind: &str,
    to_kind: &str,
    to: &str,
    source: &str,
) -> Result<(), String> {
    sqlx::query(
        "INSERT INTO tracker.links (id, from_kind, from_id, kind, to_kind, to_id, source, source_ref) \
         VALUES (gen_random_uuid(), 'item', $1, $2, $3, $4, $5, 'abc123')",
    )
    .bind(&item.id)
    .bind(kind)
    .bind(to_kind)
    .bind(to)
    .bind(source)
    .execute(pool)
    .await
    .map(|_| ())
    .map_err(|e| {
        e.as_database_error()
            .and_then(|d| d.constraint())
            .unwrap_or_default()
            .to_owned()
    })
}

#[tokio::test]
async fn implemented_by_is_linked_by_commits_and_reviews_only_and_unlinked_by_hand() {
    use trackerapi::{LINK_IMPLEMENTED_BY, OBJECT_LORE_REVIEW, OBJECT_LORE_REVISION, SOURCE_COMMIT, SOURCE_REVIEW};
    let (f, pool) = (fixture().await, pool().await);
    let swg = f.create(ALICE, "SWG", false).await.unwrap().id;
    let a = item(&f, &swg, "implemented marmot", "").await;
    const REV1: &str =
        "0123456789abcdef0123456789abcdef:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const REV2: &str =
        "0123456789abcdef0123456789abcdef:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    for (to_kind, to) in [(OBJECT_LORE_REVISION, REV1), (OBJECT_LORE_REVIEW, "abc123")] {
        assert_refused(
            link(&f, ALICE, &a.key, LINK_IMPLEMENTED_BY, to_kind, to).await,
            Status::Invalid,
            crate::links::AUTOMATIC_LINK,
        );
    }

    automatic_link(
        &pool,
        &a,
        LINK_IMPLEMENTED_BY,
        OBJECT_LORE_REVISION,
        REV1,
        SOURCE_COMMIT,
    )
    .await
    .unwrap();
    automatic_link(&pool, &a, LINK_IMPLEMENTED_BY, OBJECT_LORE_REVIEW, "mr1", SOURCE_REVIEW)
        .await
        .unwrap();
    assert_eq!(
        automatic_link(&pool, &a, LINK_IMPLEMENTED_BY, OBJECT_LORE_REVISION, REV2, "push")
            .await
            .unwrap_err(),
        "links_source_check"
    );
    let mut shown = edges(&get(&f, ALICE, &a.key).await);
    shown.sort();
    assert_eq!(
        shown,
        [
            edge(&a.key, LINK_IMPLEMENTED_BY, REV1, SOURCE_COMMIT),
            edge(&a.key, LINK_IMPLEMENTED_BY, "mr1", SOURCE_REVIEW)
        ]
    );
    unlink(&f, ALICE, &a.key, LINK_IMPLEMENTED_BY, OBJECT_LORE_REVISION, REV1)
        .await
        .unwrap();
    assert_eq!(
        edges(&get(&f, ALICE, &a.key).await),
        [edge(&a.key, LINK_IMPLEMENTED_BY, "mr1", SOURCE_REVIEW)]
    );
}

#[tokio::test]
async fn a_lore_revision_is_linked_and_unlinked_only_as_repository_and_signature() {
    use trackerapi::{LINK_IMPLEMENTED_BY, LINK_MENTIONS, OBJECT_LORE_REVISION, SOURCE_COMMIT};
    let (f, pool) = (fixture().await, pool().await);
    let swg = f.create(ALICE, "SWG", false).await.unwrap().id;
    let a = item(&f, &swg, "revision marmot", "").await;
    let repository = "0123456789abcdef0123456789abcdef";
    let signature = "a".repeat(64);
    let qualified = format!("{repository}:{signature}");
    for bare in [
        signature.clone(),
        format!("{repository}:{}", "A".repeat(64)),
        format!("{}:{signature}", "0".repeat(31)),
        format!("{qualified}:"),
    ] {
        assert_refused(
            link(&f, ALICE, &a.key, LINK_MENTIONS, OBJECT_LORE_REVISION, &bare).await,
            Status::Invalid,
            crate::links::REVISION_REF,
        );
    }
    link(&f, ALICE, &a.key, LINK_MENTIONS, OBJECT_LORE_REVISION, &qualified)
        .await
        .unwrap();
    automatic_link(
        &pool,
        &a,
        LINK_IMPLEMENTED_BY,
        OBJECT_LORE_REVISION,
        &qualified,
        SOURCE_COMMIT,
    )
    .await
    .unwrap();
    assert_eq!(
        automatic_link(
            &pool,
            &a,
            LINK_IMPLEMENTED_BY,
            OBJECT_LORE_REVISION,
            &signature,
            SOURCE_COMMIT
        )
        .await
        .unwrap_err(),
        "links_lore_revision_check"
    );
    assert_refused(
        unlink(&f, ALICE, &a.key, LINK_IMPLEMENTED_BY, OBJECT_LORE_REVISION, &signature).await,
        Status::Invalid,
        crate::links::REVISION_REF,
    );
    unlink(&f, ALICE, &a.key, LINK_IMPLEMENTED_BY, OBJECT_LORE_REVISION, &qualified)
        .await
        .unwrap();
    unlink(&f, ALICE, &a.key, LINK_MENTIONS, OBJECT_LORE_REVISION, &qualified)
        .await
        .unwrap();
}

/// A document of `project` with `slug`, as a document sync stores it.
async fn document(pool: &PgPool, project: &str, slug: &str) -> String {
    sqlx::query_scalar(
        "INSERT INTO tracker.documents (id, project_id, slug, doc_type, title, created_by) \
         VALUES (gen_random_uuid(), $1::uuid, $2, 'plan', 't', $3::uuid) RETURNING id::text",
    )
    .bind(project)
    .bind(slug)
    .bind(ALICE)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// `tracker.add_doc_mentions` of the keys `text` names, capped as a document body is, in scope `(all, readable)`.
async fn doc_mentions(pool: &PgPool, doc: &str, text: &str, all: bool, readable: &[String]) -> i32 {
    let (keys, ns) = mentioned(text, MAX_DOC_MENTIONS);
    sqlx::query_scalar(
        "SELECT tracker.add_doc_mentions($1::uuid, $2::text[], $3::bigint[], $4, $5::text[]::uuid[], $6::uuid, NULL, '')",
    )
    .bind(doc)
    .bind(keys)
    .bind(ns)
    .bind(all)
    .bind(readable)
    .bind(ALICE)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// `(to_id, source)` of every `addresses` link of `doc`, ordered by `to_id`.
async fn doc_links(pool: &PgPool, doc: &str) -> Vec<(String, String)> {
    sqlx::query_as(
        "SELECT to_id, source FROM tracker.links \
         WHERE from_kind = 'document' AND from_id = $1 AND kind = 'addresses' AND to_kind = 'item' ORDER BY to_id",
    )
    .bind(doc)
    .fetch_all(pool)
    .await
    .unwrap()
}

/// The kinds of `DOC_LINK_PAIRS` are a document sync's own: link and unlink refuse them before any statement,
/// and a document end with a kind of `LINK_PAIRS` is no pair at all.
#[tokio::test]
async fn link_and_unlink_refuse_the_document_link_kinds_and_a_document_end() {
    let f = fixture().await;
    let swg = f.create(ALICE, "SWG", false).await.unwrap().id;
    let a = item(&f, &swg, "a", "").await;
    let b = item(&f, &swg, "b", "").await;
    assert_refused(
        link(&f, ALICE, &a.key, LINK_PART_OF, OBJECT_DOCUMENT, "a-plan").await,
        Status::Invalid,
        AUTOMATIC_LINK,
    );
    assert_refused(
        unlink(&f, ALICE, &a.key, LINK_PART_OF, OBJECT_DOCUMENT, "a-plan").await,
        Status::Invalid,
        AUTOMATIC_LINK,
    );
    assert_refused(
        link(&f, ALICE, &a.key, LINK_ADDRESSES, "", &b.key).await,
        Status::Invalid,
        AUTOMATIC_LINK,
    );
    assert_refused(
        unlink(&f, ALICE, &a.key, LINK_ADDRESSES, OBJECT_ITEM, &b.key).await,
        Status::Invalid,
        AUTOMATIC_LINK,
    );
    for kind in ["mentions", "blocks", "originates-from"] {
        let err = link(&f, ALICE, &a.key, kind, OBJECT_DOCUMENT, "a-plan")
            .await
            .unwrap_err();
        assert!(
            err.status == Status::Invalid && err.msg.starts_with("kind: with this to_kind not one of "),
            "{err:?}"
        );
    }
    assert_eq!(get(&f, ALICE, &a.key).await.item.version, a.version);
}

/// An item's milestone link is written by `set_item_milestone` and the merge only: link and unlink refuse its
/// kind before any statement, whatever the far end, and write nothing.
#[tokio::test]
async fn link_and_unlink_refuse_the_milestone_kind() {
    use trackerapi::{LINK_MILESTONE, OBJECT_MILESTONE};
    let (f, pool) = (fixture().await, pool().await);
    let swg = f.create(ALICE, "SWG", false).await.unwrap().id;
    let a = item(&f, &swg, "a", "").await;
    let b = item(&f, &swg, "b", "").await;
    let milestone = "00000000-0000-0000-0000-0000000000aa";
    for (to_kind, to) in [(OBJECT_MILESTONE, milestone), ("", b.key.as_str())] {
        assert_refused(
            link(&f, ALICE, &a.key, LINK_MILESTONE, to_kind, to).await,
            Status::Invalid,
            MILESTONE_LINK,
        );
        assert_refused(
            unlink(&f, ALICE, &a.key, LINK_MILESTONE, to_kind, to).await,
            Status::Invalid,
            MILESTONE_LINK,
        );
    }
    let written: i64 =
        sqlx::query_scalar("SELECT count(*) FROM tracker.links WHERE kind = 'milestone' AND from_id = $1")
            .bind(&a.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(written, 0);
    assert_eq!(get(&f, ALICE, &a.key).await.item.version, a.version);
}

/// An item shows the plan it is part of and the documents that address it, each by slug; a document in a project
/// the caller cannot read hides both ways. Neither link bumps the item's version or writes its history.
#[tokio::test]
async fn a_document_end_shows_as_its_slug_and_hides_from_a_non_member() {
    let f = fixture().await;
    let pool = pool().await;
    let public = f.create(ALICE, "PUB", true).await.unwrap().id;
    let private = f.create(ALICE, "PRV", false).await.unwrap().id;
    let shown = item(&f, &public, "shown", "").await;
    let doc = document(&pool, &private, "secret-plan").await;
    sqlx::query(
        "INSERT INTO tracker.links (id, from_kind, from_id, kind, to_kind, to_id, source) \
         VALUES (gen_random_uuid(), 'item', $1, 'part-of', 'document', $2, 'sync')",
    )
    .bind(&shown.id)
    .bind(&doc)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        doc_mentions(&pool, &doc, &format!("Step 1 fixes {}.", shown.key), true, &[]).await,
        1
    );

    let member = get(&f, ALICE, &shown.key).await;
    assert_eq!(
        edges(&member),
        [
            edge(&shown.key, LINK_PART_OF, "secret-plan", SOURCE_SYNC),
            edge("secret-plan", LINK_ADDRESSES, &shown.key, SOURCE_MENTION),
        ]
    );
    assert_eq!(member.links[0].to_kind, OBJECT_DOCUMENT);
    assert_eq!(member.item.version, shown.version);
    assert!(link_history(&pool, &shown.id).await.is_empty());
    let outsider = get(&f, CAROL, &shown.key).await;
    assert!(outsider.links.is_empty() && !outsider.more_links, "{outsider:?}");
    assert!(!format!("{outsider:?}").contains("secret-plan"), "{outsider:?}");
}

/// A refresh replaces the document's body mentions: a key that left the text loses its link, a key in a project
/// the writer cannot read gets none, a link with another source stays, and no item's version moves.
#[tokio::test]
async fn a_document_mention_refresh_drops_a_key_that_left_the_text() {
    let f = fixture().await;
    let pool = pool().await;
    let public = f.create(ALICE, "PUB", true).await.unwrap().id;
    let private = f.create(ALICE, "PRV", false).await.unwrap().id;
    let a = item(&f, &public, "a", "").await;
    let b = item(&f, &public, "b", "").await;
    let c = item(&f, &private, "c", "").await;
    let doc = document(&pool, &public, "a-plan").await;
    let mention = |id: &str| (id.to_string(), SOURCE_MENTION.to_string());
    let mut want = vec![mention(&a.id), mention(&b.id)];
    want.sort();

    let text = format!("{} and {}, also {}", a.key, b.key, c.key);
    assert_eq!(doc_mentions(&pool, &doc, &text, false, &[]).await, 2);
    assert_eq!(doc_links(&pool, &doc).await, want);
    assert_eq!(
        doc_mentions(&pool, &doc, &text, false, &[]).await,
        0,
        "an unchanged text writes nothing"
    );
    sqlx::query(
        "INSERT INTO tracker.links (id, from_kind, from_id, kind, to_kind, to_id, source) \
         VALUES (gen_random_uuid(), 'document', $1, 'addresses', 'item', $2, 'manual')",
    )
    .bind(&doc)
    .bind(&c.id)
    .execute(&pool)
    .await
    .unwrap();

    assert_eq!(
        doc_mentions(&pool, &doc, &format!("only {} now", b.key), false, &[]).await,
        1
    );
    let mut want = vec![mention(&b.id), (c.id.clone(), SOURCE_MANUAL.to_string())];
    want.sort();
    assert_eq!(doc_links(&pool, &doc).await, want);
    for it in [&a, &b] {
        assert_eq!(get(&f, ALICE, &it.key).await.item.version, it.version);
        assert!(link_history(&pool, &it.id).await.is_empty());
    }
}

/// The SQL that keeps or deletes a document's links names the contract's strings.
#[test]
fn document_link_sql_names_the_contract_strings() {
    let delete = format!("from_kind = '{OBJECT_DOCUMENT}' AND from_id = ANY(v_documents)");
    assert!(crate::schema::SCHEMA_DDL.contains(&delete), "delete_project: {delete}");
    let to = format!("to_kind = '{OBJECT_DOCUMENT}' AND to_id = ANY(v_documents)");
    assert!(crate::schema::SCHEMA_DDL.contains(&to), "delete_project: {to}");
    let insert =
        format!("'{OBJECT_DOCUMENT}', p_document::text, '{LINK_ADDRESSES}', '{OBJECT_ITEM}', t, '{SOURCE_MENTION}'");
    assert!(
        crate::link_schema::LINK_DDL.contains(&insert),
        "add_doc_mentions: {insert}"
    );
}
