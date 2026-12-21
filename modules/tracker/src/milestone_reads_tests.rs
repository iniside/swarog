//! The milestone reads against the local Postgres and the in-memory authz: the counts over the items the caller
//! reads (obsolete and duplicate ones left out of the total), the list order, the plans and activity of one
//! milestone, and the public twins reading a public project only.

use opsapi::Status;
use sqlx::PgPool;
use trackerapi::{Milestone, MilestoneRow, StateCount, User, MILESTONE_ACTIVITY, VIEWER_ROLE};

use crate::milestones::{MALFORMED_MILESTONE, UNKNOWN_MILESTONE};
use crate::service::UNKNOWN_PROJECT;
use crate::test_support::{assert_refused, fixture, new_item, who, Fixture, ALICE, BOB, CAROL};

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

async fn sql(pool: &PgPool, sql: &str, binds: &[&str]) {
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.to_owned()));
    for bind in binds {
        query = query.bind(*bind);
    }
    query.execute(pool).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
}

/// Puts the item `item` on `milestone` as the milestone ops will, by a `milestone` link.
async fn put_on(pool: &PgPool, item: &str, milestone: &str) {
    sql(
        pool,
        "INSERT INTO tracker.links (id, from_kind, from_id, kind, to_kind, to_id, source) \
         VALUES (gen_random_uuid(), 'item', $1, 'milestone', 'milestone', $2, 'manual')",
        &[item, milestone],
    )
    .await;
}

async fn set_item(pool: &PgPool, item: &str, state: &str, priority: &str) {
    sql(
        pool,
        "UPDATE tracker.items SET state = $2, priority = NULLIF($3, '') WHERE id = $1::uuid",
        &[item, state, priority],
    )
    .await;
}

/// The first two priorities by position.
async fn priorities(pool: &PgPool) -> (String, String) {
    let names: Vec<String> =
        sqlx::query_scalar("SELECT name FROM tracker.priorities WHERE NOT archived ORDER BY position LIMIT 2")
            .fetch_all(pool)
            .await
            .unwrap();
    (names[0].clone(), names[1].clone())
}

impl Fixture {
    async fn milestone(&self, project: &str, title: &str, due_date: &str) -> Milestone {
        self.projects
            .create_milestone(
                who(ALICE),
                project.into(),
                title.into(),
                String::new(),
                due_date.into(),
                None,
                String::new(),
                String::new(),
            )
            .await
            .unwrap()
    }

    async fn retitled(&self, m: &Milestone, title: &str) -> Milestone {
        self.projects
            .edit_milestone(
                who(ALICE),
                m.project.clone(),
                m.id.clone(),
                m.version,
                title.into(),
                String::new(),
                String::new(),
                None,
                Vec::new(),
                String::new(),
                String::new(),
            )
            .await
            .unwrap()
    }

    /// The item titled `title` of `project` by ALICE, as (id, key).
    async fn item_of(&self, project: &str, title: &str) -> (String, String) {
        let item = self.create_item(ALICE, new_item(project, title)).await.unwrap();
        (item.id, item.key)
    }

    async fn rows_of(&self, by: &str, project: &str) -> Vec<MilestoneRow> {
        self.projects
            .list_milestones(who(by), project.into())
            .await
            .unwrap()
            .milestones
    }
}

fn counts(row: &MilestoneRow) -> (i64, i64, Vec<(&str, i64)>) {
    let not_done = row
        .not_done
        .iter()
        .map(|StateCount { state, count }| (state.as_str(), *count))
        .collect();
    (row.done, row.total, not_done)
}

#[tokio::test]
async fn the_counts_keep_to_the_items_the_caller_reads_and_leave_obsolete_and_duplicate_out() {
    let f = fixture().await;
    let pool = pool().await;
    let (high, low) = priorities(&pool).await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let other = f.create(ALICE, "OTH", false).await.unwrap().id;
    let m = f.milestone(&p, "Alpha", "").await;
    let mut keys = Vec::new();
    for (title, state, priority) in [
        ("apple", "open", low.as_str()),
        ("banana", "in-progress", high.as_str()),
        ("cherry", "done", high.as_str()),
        ("damson", "obsolete", high.as_str()),
        ("elderberry", "duplicate", high.as_str()),
        ("fig", "blocked", ""),
    ] {
        let (id, key) = f.item_of(&p, title).await;
        set_item(&pool, &id, state, priority).await;
        put_on(&pool, &id, &m.id).await;
        keys.push(key);
    }
    f.item_of(&p, "kiwi").await;
    let (closed, _) = f.item_of(&p, "grape").await;
    set_item(&pool, &closed, "done", "").await;
    let (hidden, hidden_key) = f.item_of(&other, "lemon").await;
    set_item(&pool, &hidden, "open", &high).await;
    put_on(&pool, &hidden, &m.id).await;
    f.authz.grants(BOB, &p, VIEWER_ROLE);

    let listed = f.projects.list_milestones(who(BOB), p.clone()).await.unwrap();
    assert_eq!(listed.unassigned_open, 1, "the one open item on no milestone");
    let row = &listed.milestones[0];
    assert_eq!(
        counts(row),
        (1, 4, vec![("open", 1), ("in-progress", 1), ("blocked", 1)])
    );
    let top: Vec<(&str, &str)> = row.top.iter().map(|i| (i.key.as_str(), i.priority.as_str())).collect();
    assert_eq!(
        top,
        vec![
            (keys[1].as_str(), high.as_str()),
            (keys[0].as_str(), low.as_str()),
            (keys[5].as_str(), "")
        ]
    );

    let alice = f.rows_of(ALICE, &p).await;
    assert_eq!(
        counts(&alice[0]),
        (1, 5, vec![("open", 2), ("in-progress", 1), ("blocked", 1)]),
        "ALICE reads {hidden_key}"
    );
    assert_eq!(
        alice[0].top[0].key, hidden_key,
        "the highest priority, then the project key and number"
    );
    assert_eq!(alice[0].top[1].key, keys[1]);
    assert_eq!(alice[0].milestone.created_by, "Alice#0001");
}

#[tokio::test]
async fn unassigned_open_counts_every_state_but_done_obsolete_and_duplicate() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    f.milestone(&p, "Alpha", "").await;
    for (title, state) in [
        ("apple", "in-progress"),
        ("banana", "blocked"),
        ("cherry", "obsolete"),
        ("damson", "duplicate"),
        ("elderberry", "done"),
    ] {
        let (id, _) = f.item_of(&p, title).await;
        set_item(&pool, &id, state, "").await;
    }

    let listed = f.projects.list_milestones(who(ALICE), p).await.unwrap();
    assert_eq!(listed.unassigned_open, 2, "the in-progress and the blocked item");
}

#[tokio::test]
async fn open_milestones_come_first_by_due_date_and_closed_ones_after() {
    let f = fixture().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    f.milestone(&p, "Late", "2028-05-01").await;
    f.milestone(&p, "Undated", "").await;
    let closed = f.milestone(&p, "Closed", "2027-01-01").await;
    f.milestone(&p, "Soon", "2028-01-01").await;
    f.projects
        .set_milestone_state(
            who(ALICE),
            p.clone(),
            closed.id,
            closed.version,
            "closed".into(),
            String::new(),
            String::new(),
        )
        .await
        .unwrap();

    let titles: Vec<String> = f
        .rows_of(ALICE, &p)
        .await
        .into_iter()
        .map(|r| r.milestone.title)
        .collect();
    assert_eq!(titles, ["Soon", "Late", "Undated", "Closed"]);
}

#[tokio::test]
async fn a_milestone_answers_the_plans_that_address_its_items_and_its_newest_activity() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let other = f.create(ALICE, "OTH", false).await.unwrap().id;
    let m = f.milestone(&p, "Alpha", "").await;
    let (a, a_key) = f.item_of(&p, "mango").await;
    let (b, b_key) = f.item_of(&p, "nectarine").await;
    let (hidden, _) = f.item_of(&other, "lemon").await;
    let (off, _) = f.item_of(&p, "kiwi").await;
    let (done_step, _) = f.item_of(&p, "olive").await;
    let (open_step, _) = f.item_of(&p, "papaya").await;
    set_item(&pool, &done_step, "done", "").await;
    for item in [&a, &b, &hidden] {
        put_on(&pool, item, &m.id).await;
    }
    let renamed = f.retitled(&m, "Alpha 1").await;
    for (slug, doc_type) in [("a-plan", "plan"), ("a-note", "research")] {
        sql(
            &pool,
            "INSERT INTO tracker.documents (id, project_id, slug, doc_type, title) \
             VALUES (gen_random_uuid(), $1::uuid, $2, $3, $2)",
            &[&p, slug, doc_type],
        )
        .await;
        for item in [&b, &a, &off] {
            sql(
                &pool,
                "INSERT INTO tracker.links (id, from_kind, from_id, kind, to_kind, to_id, source) \
                 SELECT gen_random_uuid(), 'document', d.id::text, 'addresses', 'item', $2, 'mention' \
                 FROM tracker.documents d WHERE d.slug = $1",
                &[slug, item],
            )
            .await;
        }
    }
    for step in [&done_step, &open_step] {
        sql(
            &pool,
            "INSERT INTO tracker.links (id, from_kind, from_id, kind, to_kind, to_id, source) \
             SELECT gen_random_uuid(), 'item', $1, 'part-of', 'document', d.id::text, 'sync' \
             FROM tracker.documents d WHERE d.slug = 'a-plan'",
            &[step],
        )
        .await;
    }
    f.authz.grants(BOB, &p, VIEWER_ROLE);

    let detail = f
        .projects
        .get_milestone(who(BOB), p.clone(), m.id.clone())
        .await
        .unwrap();
    assert_eq!((detail.row.milestone.title.as_str(), detail.row.total), ("Alpha 1", 2));
    let plans: Vec<_> = detail
        .plans
        .iter()
        .map(|p| {
            (
                p.slug.as_str(),
                p.status.as_str(),
                p.done_steps,
                p.total_steps,
                p.addressed.clone(),
            )
        })
        .collect();
    assert_eq!(
        plans,
        vec![("a-plan", "draft", 1, 2, vec![a_key.clone(), b_key.clone()])]
    );
    let titled = |old: serde_json::Value, new: &str| Some(vec![old, serde_json::json!(new)]);
    let activity: Vec<(&str, Option<Vec<serde_json::Value>>)> = detail
        .activity
        .iter()
        .map(|a| (a.item.as_str(), a.changes.get("title").cloned()))
        .collect();
    assert_eq!(
        activity,
        vec![
            ("", titled(serde_json::json!("Alpha"), "Alpha 1")),
            (b_key.as_str(), titled(serde_json::Value::Null, "nectarine")),
            (a_key.as_str(), titled(serde_json::Value::Null, "mango")),
            ("", titled(serde_json::Value::Null, "Alpha")),
        ],
        "newest first, without the item BOB cannot read"
    );
    assert_eq!(detail.activity[0].actor, "Alice#0001");

    let mut at = renamed;
    for i in 0..MILESTONE_ACTIVITY {
        at = f.retitled(&at, &format!("Alpha {}", i + 2)).await;
    }
    let detail = f.projects.get_milestone(who(BOB), p, m.id).await.unwrap();
    assert_eq!(detail.activity.len(), MILESTONE_ACTIVITY);
    assert!(
        detail.activity.iter().all(|a| a.item.is_empty()),
        "only the newest rows"
    );
    assert_eq!(detail.activity[0].changes["title"][1], serde_json::json!(at.title));
}

#[tokio::test]
async fn the_public_twins_read_a_public_project_only() {
    let f = fixture().await;
    let pool = pool().await;
    let public = f.create(ALICE, "PUB", true).await.unwrap().id;
    let private = f.create(ALICE, "SWG", false).await.unwrap().id;
    let shown = f.milestone(&public, "Shown", "").await;
    let hidden = f.milestone(&private, "Hidden", "").await;
    let (on, _) = f.item_of(&public, "quince").await;
    let (secret, _) = f.item_of(&private, "raspberry").await;
    put_on(&pool, &on, &shown.id).await;
    put_on(&pool, &secret, &shown.id).await;

    let listed = f.projects.public_milestones("PUB".into()).await.unwrap();
    let rows: Vec<(&str, i64)> = listed
        .milestones
        .iter()
        .map(|r| (r.milestone.title.as_str(), r.total))
        .collect();
    assert_eq!(rows, vec![("Shown", 1)], "the private item on it is not counted");
    let detail = f
        .projects
        .public_milestone(public.clone(), shown.id.clone())
        .await
        .unwrap();
    assert_eq!(detail.row.total, 1);

    assert_refused(
        f.projects.public_milestones(private.clone()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        f.projects.public_milestone(private.clone(), hidden.id.clone()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        f.projects.public_milestone(public.clone(), hidden.id.clone()).await,
        Status::NotFound,
        UNKNOWN_MILESTONE,
    );
    assert_refused(
        f.projects.public_milestone(public, "Shown".into()).await,
        Status::Invalid,
        MALFORMED_MILESTONE,
    );
    assert_refused(
        f.projects.list_milestones(who(CAROL), private.clone()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        f.projects.get_milestone(who(CAROL), private, hidden.id).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
}
