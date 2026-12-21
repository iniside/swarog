//! Merging one item into another (D2, tracker-f2-milestones) against the local Postgres.

use std::time::Duration;

use opsapi::Status;
use sqlx::PgPool;
use trackerapi::{Items, Merged, User, ADMIN_ROLE, CONTRIBUTOR_ROLE};

use crate::dedupe_pairs::{SAME_ITEM, STEP_TASK, TWO_PROJECTS};
use crate::items::AGENT_FOR_OWNER;
use crate::service::MAY_NOT_ADMINISTER;
use crate::test_support::{assert_refused, fixture, new_item, who, Fixture, AGENT, ALICE, BOB};

const MODEL: &str = "claude-opus-5-5";

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

/// A granted project of ALICE keyed `key` in which BOB contributes; its id.
async fn project(f: &Fixture, key: &str) -> String {
    let id = f.create(ALICE, key, false).await.unwrap().id;
    f.authz.grants(BOB, &id, CONTRIBUTOR_ROLE);
    id
}

/// An item of ALICE past the create-time duplicate check: (id, key).
async fn item(f: &Fixture, project: &str, title: &str) -> (String, String) {
    let mut new = new_item(project, title);
    new.distinct_because = "a merge test".into();
    let created = f.create_item(ALICE, new).await.unwrap();
    (created.id, created.key)
}

async fn version(pool: &PgPool, id: &str) -> i64 {
    sqlx::query_scalar("SELECT version FROM tracker.items WHERE id = $1::uuid")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn merge_on(
    items: &dyn Items,
    user: &str,
    pool: &PgPool,
    from: &(String, String),
    into: &(String, String),
) -> Result<Merged, opsapi::Error> {
    items
        .merge_items(
            who(user),
            from.1.clone(),
            into.1.clone(),
            version(pool, &from.0).await,
            version(pool, &into.0).await,
            String::new(),
            MODEL.into(),
        )
        .await
}

async fn merge_as(
    f: &Fixture,
    user: &str,
    pool: &PgPool,
    from: &(String, String),
    into: &(String, String),
) -> Result<Merged, opsapi::Error> {
    merge_on(&f.projects, user, pool, from, into).await
}

async fn merge(
    f: &Fixture,
    pool: &PgPool,
    from: &(String, String),
    into: &(String, String),
) -> Result<Merged, opsapi::Error> {
    merge_as(f, ALICE, pool, from, into).await
}

async fn link(f: &Fixture, from: &(String, String), kind: &str, to: &(String, String)) {
    let items: &dyn Items = &f.projects;
    items
        .link(
            who(ALICE),
            from.1.clone(),
            kind.into(),
            "item".into(),
            to.1.clone(),
            String::new(),
            String::new(),
        )
        .await
        .unwrap();
}

/// A link row written outside `Items::link`, as a sync, a commit or a mention writes it.
async fn raw_link(pool: &PgPool, from: &str, kind: &str, to_kind: &str, to: &str, source: &str) {
    sqlx::query(
        "INSERT INTO tracker.links (id, from_kind, from_id, kind, to_kind, to_id, source) \
         VALUES (gen_random_uuid(), 'item', $1, $2, $3, $4, $5)",
    )
    .bind(from)
    .bind(kind)
    .bind(to_kind)
    .bind(to)
    .bind(source)
    .execute(pool)
    .await
    .unwrap();
}

/// Every link with an end at one of `ids` as (from, kind, to, source), the ids named by `names`.
async fn links(pool: &PgPool, names: &[(&str, &str)]) -> Vec<(String, String, String, String)> {
    let ids: Vec<String> = names.iter().map(|(id, _)| id.to_string()).collect();
    let rows: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT from_id, kind, to_id, source FROM tracker.links \
         WHERE from_kind = 'item' AND (from_id = ANY($1) OR to_id = ANY($1)) AND kind <> 'milestone'",
    )
    .bind(&ids)
    .fetch_all(pool)
    .await
    .unwrap();
    let name = |id: &str| {
        names
            .iter()
            .find(|(i, _)| *i == id)
            .map(|(_, n)| n.to_string())
            .unwrap_or_else(|| id.to_string())
    };
    let mut named: Vec<_> = rows
        .into_iter()
        .map(|(from, kind, to, source)| (name(&from), kind, name(&to), source))
        .collect();
    named.sort();
    named
}

fn edge(from: &str, kind: &str, to: &str, source: &str) -> (String, String, String, String) {
    (from.into(), kind.into(), to.into(), source.into())
}

async fn reasons(pool: &PgPool, id: &str) -> Vec<String> {
    sqlx::query_scalar("SELECT reason FROM tracker.item_history WHERE item_id = $1::uuid ORDER BY version")
        .bind(id)
        .fetch_all(pool)
        .await
        .unwrap()
}

async fn comments_on(pool: &PgPool, id: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM tracker.comments WHERE item_id = $1::uuid")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn comment(f: &Fixture, item: &(String, String), body: &str) {
    let items: &dyn Items = &f.projects;
    items
        .comment(who(ALICE), item.1.clone(), body.into(), String::new(), String::new())
        .await
        .unwrap();
}

/// A pending pair of `a` and `b` in `project`; its id.
async fn pair(pool: &PgPool, project: &str, a: &str, b: &str) -> String {
    sqlx::query_scalar(
        "INSERT INTO tracker.duplicate_pairs (id, project_id, lower_item, higher_item, similarity) \
         VALUES (gen_random_uuid(), $1::uuid, least($2::uuid, $3::uuid), greatest($2::uuid, $3::uuid), 0.9) \
         RETURNING id::text",
    )
    .bind(project)
    .bind(a)
    .bind(b)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// The pair's state, `resolved_by`, `on_behalf_of` and `model`.
async fn pair_row(pool: &PgPool, pair: &str) -> (String, Option<String>, Option<String>, Option<String>) {
    sqlx::query_as(
        "SELECT state, resolved_by::text, on_behalf_of::text, model FROM tracker.duplicate_pairs WHERE id = $1::uuid",
    )
    .bind(pair)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn user_links_move_both_ways_once_and_sync_links_comments_and_history_follow_the_rule() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f, "SWG").await;
    let a = item(&f, &swg, "Gateway drops the socket on reconnect").await;
    let b = item(&f, &swg, "Inventory loses the stack count").await;
    let c = item(&f, &swg, "Chat history is empty after login").await;
    let d = item(&f, &swg, "Daily quests reset twice").await;
    link(&f, &a, "blocks", &c).await;
    link(&f, &a, "mentions", &d).await;
    link(&f, &b, "mentions", &d).await;
    link(&f, &c, "blocks", &a).await;
    link(&f, &a, "blocks", &b).await;
    link(&f, &b, "discovered-from", &a).await;
    raw_link(&pool, &a.0, "mentions", "item", &c.0, "mention").await;
    raw_link(&pool, &a.0, "originates-from", "item", &d.0, "commit").await;
    comment(&f, &a, "first").await;
    comment(&f, &a, "second").await;
    comment(&f, &b, "on the survivor").await;
    let pair = pair(&pool, &swg, &a.0, &b.0).await;

    let merged = merge(&f, &pool, &a, &b).await.unwrap();
    assert_eq!(
        (merged.merged.state.as_str(), merged.into.key.as_str()),
        ("duplicate", b.1.as_str())
    );
    // a blocks c and c blocks a move; a's mention of d meets b's; a blocks b and b discovered-from a would be self-links.
    assert_eq!((merged.moved_links, merged.moved_comments), (2, 2));
    let names = [(&*a.0, "a"), (&*b.0, "b"), (&*c.0, "c"), (&*d.0, "d")];
    assert_eq!(
        links(&pool, &names).await,
        vec![
            edge("a", "duplicates", "b", "manual"),
            edge("a", "mentions", "c", "mention"),
            edge("a", "originates-from", "d", "commit"),
            edge("b", "blocks", "c", "manual"),
            edge("b", "mentions", "d", "manual"),
            edge("c", "blocks", "b", "manual"),
        ]
    );
    assert_eq!((comments_on(&pool, &a.0).await, comments_on(&pool, &b.0).await), (0, 3));
    assert_eq!(
        reasons(&pool, &a.0).await.last_chunk::<2>().unwrap(),
        &["merge".to_string(), "set-state".to_string()]
    );
    assert_eq!(reasons(&pool, &b.0).await.last().unwrap(), "merge");
    let named: (String, String) = sqlx::query_as(
        "SELECT (SELECT changes->'merged_into'->>1 FROM tracker.item_history WHERE item_id = $1::uuid AND reason = 'merge'), \
                (SELECT changes->'merged_from'->>1 FROM tracker.item_history WHERE item_id = $2::uuid AND reason = 'merge')",
    )
    .bind(&a.0)
    .bind(&b.0)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(named, (b.1.clone(), a.1.clone()));
    assert_eq!(merged.merged.version, version(&pool, &a.0).await);
    assert_eq!(merged.into.version, version(&pool, &b.0).await);
    assert_eq!(
        pair_row(&pool, &pair).await,
        ("merged".into(), Some(ALICE.into()), None, Some(MODEL.into()))
    );
}

#[tokio::test]
async fn a_plan_step_task_is_never_the_merged_item_but_may_be_the_survivor() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f, "SWG").await;
    let step = item(&f, &swg, "Step 3: wire the gateway").await;
    let other = item(&f, &swg, "Inventory loses the stack count").await;
    let doc = "00000000-0000-0000-0000-00000000d0c5";
    raw_link(&pool, &step.0, "part-of", "document", doc, "sync").await;
    assert_refused(merge(&f, &pool, &step, &other).await, Status::Invalid, STEP_TASK);
    let merged = merge(&f, &pool, &other, &step).await.unwrap();
    assert_eq!(merged.merged.state, "duplicate");
    let part_of: i64 = sqlx::query_scalar("SELECT count(*) FROM tracker.links WHERE from_id = $1 AND kind = 'part-of'")
        .bind(&step.0)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(part_of, 1);
}

#[tokio::test]
async fn the_milestone_moves_only_onto_a_survivor_on_none() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f, "SWG").await;
    let users: &dyn User = &f.projects;
    let items: &dyn Items = &f.projects;
    let mut milestones = Vec::new();
    for title in ["Alpha", "Beta"] {
        let m = users
            .create_milestone(
                who(ALICE),
                "SWG".into(),
                title.into(),
                String::new(),
                String::new(),
                None,
                String::new(),
                String::new(),
            )
            .await
            .unwrap();
        milestones.push(m.id);
    }
    let on = |key: &(String, String), m: &str| {
        let (key, m) = (key.clone(), m.to_string());
        let pool = pool.clone();
        async move {
            let v = version(&pool, &key.0).await;
            items
                .set_item_milestone(who(ALICE), key.1.clone(), v, m, String::new(), String::new())
                .await
                .unwrap();
        }
    };
    let a = item(&f, &swg, "Gateway drops the socket on reconnect").await;
    let b = item(&f, &swg, "Inventory loses the stack count").await;
    on(&a, &milestones[0]).await;
    let merged = merge(&f, &pool, &a, &b).await.unwrap();
    assert_eq!(merged.merged.milestone, None);
    assert_eq!(merged.into.milestone.as_ref().map(|m| m.title.as_str()), Some("Alpha"));
    assert_eq!(merged.moved_links, 1);
    let history: serde_json::Value = sqlx::query_scalar(
        "SELECT changes->'milestone' FROM tracker.item_history WHERE item_id = $1::uuid AND reason = 'merge'",
    )
    .bind(&b.0)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        history,
        serde_json::json!([null, {"id": milestones[0], "title": "Alpha"}])
    );

    let c = item(&f, &swg, "Chat history is empty after login").await;
    let d = item(&f, &swg, "Daily quests reset twice").await;
    on(&c, &milestones[0]).await;
    on(&d, &milestones[1]).await;
    let merged = merge(&f, &pool, &c, &d).await.unwrap();
    assert_eq!(
        merged.merged.milestone.as_ref().map(|m| m.title.as_str()),
        Some("Alpha")
    );
    assert_eq!(merged.into.milestone.as_ref().map(|m| m.title.as_str()), Some("Beta"));
    assert_eq!(merged.moved_links, 0);

    // A closed milestone stays on the merged item: the survivor gets none it could not be given.
    let gamma = users
        .create_milestone(
            who(ALICE),
            "SWG".into(),
            "Gamma".into(),
            String::new(),
            String::new(),
            None,
            String::new(),
            String::new(),
        )
        .await
        .unwrap();
    let e = item(&f, &swg, "Emotes play without sound").await;
    let g = item(&f, &swg, "Guild chat drops messages").await;
    on(&e, &gamma.id).await;
    users
        .set_milestone_state(
            who(ALICE),
            "SWG".into(),
            gamma.id.clone(),
            gamma.version,
            "closed".into(),
            String::new(),
            String::new(),
        )
        .await
        .unwrap();
    let merged = merge(&f, &pool, &e, &g).await.unwrap();
    assert_eq!(
        merged.merged.milestone.as_ref().map(|m| m.title.as_str()),
        Some("Gamma")
    );
    assert_eq!(merged.into.milestone, None);
    assert_eq!(merged.moved_links, 0);
}

#[tokio::test]
async fn a_claimed_source_is_released_and_a_needs_decision_source_is_refused_with_nothing_moved() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f, "SWG").await;
    let items: &dyn Items = &f.projects;
    let a = item(&f, &swg, "Gateway drops the socket on reconnect").await;
    let b = item(&f, &swg, "Inventory loses the stack count").await;
    items
        .claim(who(ALICE), a.1.clone(), String::new(), MODEL.into(), 0)
        .await
        .unwrap();
    let merged = merge(&f, &pool, &a, &b).await.unwrap();
    assert_eq!(
        (
            merged.merged.state.as_str(),
            merged.merged.claimed_by.as_str(),
            merged.merged.claim_expires_at.as_str()
        ),
        ("duplicate", "", "")
    );

    let c = item(&f, &swg, "Chat history is empty after login").await;
    let d = item(&f, &swg, "Daily quests reset twice").await;
    let e = item(&f, &swg, "Emotes play without sound").await;
    link(&f, &c, "blocks", &e).await;
    comment(&f, &c, "kept on c").await;
    items
        .set_state(
            who(ALICE),
            c.1.clone(),
            version(&pool, &c.0).await,
            "needs-decision".into(),
            "Which reconnect path?".into(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
        )
        .await
        .unwrap();
    let before = (version(&pool, &c.0).await, version(&pool, &d.0).await);
    let refused = merge(&f, &pool, &c, &d).await.unwrap_err();
    assert!(
        matches!(refused.status, Status::Invalid | Status::Forbidden),
        "{refused:?}"
    );
    // The refusal undid every write of the merge.
    assert_eq!((version(&pool, &c.0).await, version(&pool, &d.0).await), before);
    let names = [(&*c.0, "c"), (&*d.0, "d"), (&*e.0, "e")];
    assert_eq!(links(&pool, &names).await, vec![edge("c", "blocks", "e", "manual")]);
    assert_eq!(comments_on(&pool, &c.0).await, 1);
}

#[tokio::test]
async fn refusals_before_the_write() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f, "SWG").await;
    let ash = project(&f, "ASH").await;
    let a = item(&f, &swg, "Gateway drops the socket on reconnect").await;
    let b = item(&f, &swg, "Inventory loses the stack count").await;
    let elsewhere = item(&f, &ash, "Chat history is empty after login").await;
    let items: &dyn Items = &f.projects;

    let stale = items
        .merge_items(who(ALICE), a.1.clone(), b.1.clone(), 1, 2, String::new(), String::new())
        .await;
    assert_refused(
        stale,
        Status::Conflict,
        "expected_into_version: the item is at version 1",
    );
    assert_refused(merge(&f, &pool, &a, &elsewhere).await, Status::Invalid, TWO_PROJECTS);
    assert_refused(merge(&f, &pool, &a, &a).await, Status::Invalid, SAME_ITEM);
    assert_refused(
        merge_as(&f, BOB, &pool, &a, &b).await,
        Status::Forbidden,
        MAY_NOT_ADMINISTER,
    );
    merge(&f, &pool, &a, &b).await.unwrap();
    assert_refused(
        merge(&f, &pool, &a, &b).await,
        Status::Invalid,
        "from: the item is duplicate, closed",
    );
}

#[tokio::test]
async fn an_agent_merges_only_for_its_owner_and_the_pair_records_owner_and_model() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f, "SWG").await;
    f.authz.grants(AGENT, &swg, ADMIN_ROLE);
    f.agents.owns(ALICE, AGENT);
    let a = item(&f, &swg, "Gateway drops the socket on reconnect").await;
    let b = item(&f, &swg, "Inventory loses the stack count").await;
    let pair = pair(&pool, &swg, &a.0, &b.0).await;
    let items: &dyn Items = &f.projects;
    let refused = items
        .merge_items(
            who(AGENT),
            a.1.clone(),
            b.1.clone(),
            1,
            1,
            "Bob#0002".into(),
            MODEL.into(),
        )
        .await;
    assert_refused(refused, Status::Invalid, &format!("on_behalf_of: {AGENT_FOR_OWNER}"));
    let merged = items
        .merge_items(who(AGENT), a.1.clone(), b.1.clone(), 1, 1, String::new(), MODEL.into())
        .await
        .unwrap();
    assert_eq!(merged.merged.state, "duplicate");
    assert_eq!(
        pair_row(&pool, &pair).await,
        (
            "merged".into(),
            Some(AGENT.into()),
            Some(ALICE.into()),
            Some(MODEL.into())
        )
    );
}

#[tokio::test]
async fn merges_in_opposite_directions_end_with_one_merge_and_one_conflict() {
    let f = fixture().await.patient();
    let pool = pool().await;
    let swg = project(&f, "SWG").await;
    // BOB merges back on another backend, so neither waits on the other's user lock before the item locks.
    f.authz.grants(BOB, &swg, ADMIN_ROLE);
    let other = f.second_projects();
    let a = item(&f, &swg, "Gateway drops the socket on reconnect").await;
    let b = item(&f, &swg, "Inventory loses the stack count").await;
    let mut holder = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM tracker.items WHERE id IN ($1::uuid, $2::uuid) ORDER BY id FOR UPDATE")
        .bind(&a.0)
        .bind(&b.0)
        .execute(&mut *holder)
        .await
        .unwrap();
    let release_once_both_wait = async {
        for _ in 0..400 {
            let waiting: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity WHERE wait_event_type = 'Lock' \
                 AND query LIKE '%tracker.merge_items%' AND pid <> pg_backend_pid()",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            if waiting >= 2 {
                holder.commit().await.unwrap();
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("both merges never waited on the item locks");
    };
    let (forward, back, ()) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(
            merge(&f, &pool, &a, &b),
            merge_on(&other, BOB, &pool, &b, &a),
            release_once_both_wait
        )
    })
    .await
    .expect("neither merge deadlocks");
    let (won, lost) = match (forward, back) {
        (Ok(won), Err(lost)) | (Err(lost), Ok(won)) => (won, lost),
        other => panic!("one merge wins: {other:?}"),
    };
    assert_eq!(lost.status, Status::Conflict, "{lost:?}");
    assert_eq!(won.merged.state, "duplicate");
}

#[tokio::test]
async fn a_re_point_meeting_a_concurrent_identical_link_drops_it_as_a_duplicate() {
    let f = fixture().await.patient();
    let pool = pool().await;
    let swg = project(&f, "SWG").await;
    let a = item(&f, &swg, "Gateway drops the socket on reconnect").await;
    let b = item(&f, &swg, "Inventory loses the stack count").await;
    let c = item(&f, &swg, "Chat history is empty after login").await;
    link(&f, &c, "blocks", &a).await;
    // The edge the merge makes of c -> a, written and not yet committed when the merge checks for it.
    let mut holder = pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO tracker.links (id, from_kind, from_id, kind, to_kind, to_id, source) \
         VALUES (gen_random_uuid(), 'item', $1, 'blocks', 'item', $2, 'manual')",
    )
    .bind(&c.0)
    .bind(&b.0)
    .execute(&mut *holder)
    .await
    .unwrap();
    let commit_once_the_merge_waits = async {
        for _ in 0..400 {
            let waiting: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity WHERE wait_event_type = 'Lock' \
                 AND query LIKE '%tracker.merge_items%' AND pid <> pg_backend_pid()",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            if waiting >= 1 {
                holder.commit().await.unwrap();
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("the merge never waited on the uncommitted link");
    };
    let (merged, ()) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(merge(&f, &pool, &a, &b), commit_once_the_merge_waits)
    })
    .await
    .expect("the merge ends");
    let merged = merged.unwrap();
    assert_eq!(merged.merged.state, "duplicate");
    assert_eq!(merged.moved_links, 0);
    let names = [(a.0.as_str(), "a"), (b.0.as_str(), "b"), (c.0.as_str(), "c")];
    assert_eq!(
        links(&pool, &names).await,
        vec![
            edge("a", "duplicates", "b", "manual"),
            edge("c", "blocks", "b", "manual")
        ]
    );
}
