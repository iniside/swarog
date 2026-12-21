//! The roadmap reads against the local Postgres and the in-memory authz: counts summed over the milestones' rows as
//! the caller reads them, the list order, a roadmap with no milestones, the next due date, the public twins reading
//! a public project only, and a malformed roadmap id refused before any I/O.

use opsapi::Status;
use sqlx::PgPool;
use trackerapi::{Milestone, RoadmapRow, User, MILESTONE_CLOSED, ROADMAP_ARCHIVED, VIEWER_ROLE};

use crate::roadmaps::{MALFORMED_ROADMAP, UNKNOWN_ROADMAP};
use crate::service::UNKNOWN_PROJECT;
use crate::test_support::{assert_refused, fixture, new_item, who, Fixture, ALICE, BOB, CAROL};

const NO_SUCH: &str = "00000000-0000-4000-8000-0000000000ff";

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

/// A milestone of `project` by ALICE, on `roadmap` when it is not empty.
async fn milestone(f: &Fixture, project: &str, title: &str, due_date: &str, roadmap: &str) -> Milestone {
    f.projects
        .create_milestone(
            who(ALICE),
            project.into(),
            title.into(),
            String::new(),
            due_date.into(),
            (!roadmap.is_empty()).then(|| roadmap.to_owned()),
            String::new(),
            String::new(),
        )
        .await
        .unwrap()
}

async fn close(f: &Fixture, m: &Milestone) {
    f.projects
        .set_milestone_state(
            who(ALICE),
            m.project.clone(),
            m.id.clone(),
            m.version,
            MILESTONE_CLOSED.into(),
            String::new(),
            String::new(),
        )
        .await
        .unwrap();
}

/// An item of `project` by ALICE in `state`, on `milestone` by a `milestone` link when it is not empty.
async fn item(f: &Fixture, pool: &PgPool, project: &str, title: &str, state: &str, milestone: &str) {
    let id = f.create_item(ALICE, new_item(project, title)).await.unwrap().id;
    sql(
        pool,
        "UPDATE tracker.items SET state = $2 WHERE id = $1::uuid",
        &[&id, state],
    )
    .await;
    if !milestone.is_empty() {
        sql(
            pool,
            "INSERT INTO tracker.links (id, from_kind, from_id, kind, to_kind, to_id, source) \
             VALUES (gen_random_uuid(), 'item', $1, 'milestone', 'milestone', $2, 'manual')",
            &[&id, milestone],
        )
        .await;
    }
}

/// (open, closed, done, total, next due date) of `row`.
fn counts(row: &RoadmapRow) -> (i64, i64, i64, i64, Option<&str>) {
    let due = row.next_due.as_ref().map(|d| d.due_date.as_str());
    (row.open, row.closed, row.done, row.total, due)
}

#[tokio::test]
async fn the_counts_sum_the_milestones_over_the_items_the_caller_reads() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let other = f.create(ALICE, "OTH", false).await.unwrap().id;
    let r = f.new_roadmap(ALICE, &p, "Launch", "").await.unwrap();
    let open = milestone(&f, &p, "Alpha", "", &r.id).await;
    let shut = milestone(&f, &p, "Beta", "", &r.id).await;
    let loose = milestone(&f, &p, "Gamma", "", "").await;
    item(&f, &pool, &p, "apple", "open", &open.id).await;
    item(&f, &pool, &p, "cherry", "done", &open.id).await;
    item(&f, &pool, &other, "lemon", "open", &open.id).await;
    item(&f, &pool, &p, "fig", "done", &shut.id).await;
    item(&f, &pool, &p, "plum", "open", &loose.id).await;
    item(&f, &pool, &p, "kiwi", "open", "").await;
    close(&f, &shut).await;
    f.authz.grants(BOB, &p, VIEWER_ROLE);

    let bob = f.projects.list_roadmaps(who(BOB), p.clone()).await.unwrap();
    assert_eq!(bob.roadmaps.len(), 1);
    assert_eq!(counts(&bob.roadmaps[0]), (1, 1, 2, 3, None), "BOB does not read OTH");
    assert_eq!(bob.roadmaps[0].roadmap.created_by, "Alice#0001");
    let none: Vec<(&str, i64)> = bob
        .no_roadmap
        .iter()
        .map(|m| (m.milestone.title.as_str(), m.total))
        .collect();
    assert_eq!(none, vec![("Gamma", 1)]);
    assert_eq!(bob.unassigned_open, 1, "kiwi");

    let alice = f.projects.list_roadmaps(who(ALICE), p.clone()).await.unwrap();
    assert_eq!(counts(&alice.roadmaps[0]), (1, 1, 2, 4, None), "ALICE reads OTH");

    let detail = f.projects.get_roadmap(who(BOB), p.clone(), r.id.clone()).await.unwrap();
    assert_eq!(detail.row, bob.roadmaps[0]);
    let titles: Vec<(&str, i64)> = detail
        .milestones
        .iter()
        .map(|m| (m.milestone.title.as_str(), m.total))
        .collect();
    assert_eq!(titles, vec![("Alpha", 2), ("Beta", 1)]);
    assert_refused(
        f.projects.list_roadmaps(who(CAROL), p.clone()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        f.projects.get_roadmap(who(CAROL), p, r.id).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
}

#[tokio::test]
async fn open_roadmaps_come_first_by_name_and_an_empty_one_counts_nothing() {
    let f = fixture().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let old = f.new_roadmap(ALICE, &p, "aardvark", "").await.unwrap();
    f.new_roadmap(ALICE, &p, "beta", "").await.unwrap();
    let empty = f.new_roadmap(ALICE, &p, "Empty", "").await.unwrap();
    let alpha = f.new_roadmap(ALICE, &p, "Alpha", "").await.unwrap();
    milestone(&f, &p, "On alpha", "2030-01-01", &alpha.id).await;
    milestone(&f, &p, "On aardvark", "", &old.id).await;
    f.roadmap_state_of(ALICE, &old, ROADMAP_ARCHIVED).await.unwrap();

    let listed = f.projects.list_roadmaps(who(ALICE), p.clone()).await.unwrap();
    let names: Vec<(&str, &str)> = listed
        .roadmaps
        .iter()
        .map(|r| (r.roadmap.name.as_str(), r.roadmap.state.as_str()))
        .collect();
    assert_eq!(
        names,
        vec![
            ("Alpha", "open"),
            ("beta", "open"),
            ("Empty", "open"),
            ("aardvark", ROADMAP_ARCHIVED)
        ],
        "open ones by lowercase name, the archived one last"
    );
    assert_eq!(counts(&listed.roadmaps[2]), (0, 0, 0, 0, None));
    assert_eq!(
        counts(&listed.roadmaps[3]),
        (1, 0, 0, 0, None),
        "archiving keeps its milestone"
    );
    assert!(listed.no_roadmap.is_empty());

    let detail = f.projects.get_roadmap(who(ALICE), p, empty.id).await.unwrap();
    assert_eq!(detail.row, listed.roadmaps[2]);
    assert!(detail.milestones.is_empty());
}

#[tokio::test]
async fn next_due_is_the_earliest_due_date_among_the_open_milestones() {
    let f = fixture().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let r = f.new_roadmap(ALICE, &p, "Dated", "").await.unwrap();
    let done = milestone(&f, &p, "Done early", "2020-01-01", &r.id).await;
    close(&f, &done).await;
    milestone(&f, &p, "Undated", "", &r.id).await;
    milestone(&f, &p, "Later", "2999-01-01", &r.id).await;
    let overdue = milestone(&f, &p, "Overdue", "2021-06-01", &r.id).await;
    let bare = f.new_roadmap(ALICE, &p, "Undated only", "").await.unwrap();
    let gone = milestone(&f, &p, "Closed dated", "2020-01-01", &bare.id).await;
    close(&f, &gone).await;
    milestone(&f, &p, "No date", "", &bare.id).await;

    let listed = f.projects.list_roadmaps(who(ALICE), p.clone()).await.unwrap();
    let due = listed.roadmaps[0].next_due.as_ref().expect("an open dated milestone");
    assert_eq!(
        (due.id.as_str(), due.title.as_str(), due.due_date.as_str()),
        (overdue.id.as_str(), "Overdue", "2021-06-01"),
        "the closed earlier one and the undated one are ignored"
    );
    assert_eq!(counts(&listed.roadmaps[0]).0, 3);
    assert_eq!(
        counts(&listed.roadmaps[1]),
        (1, 1, 0, 0, None),
        "no open milestone with a due date"
    );
}

#[tokio::test]
async fn the_public_twins_read_a_public_project_only() {
    let f = fixture().await;
    let pool = pool().await;
    let public = f.create(ALICE, "PUB", true).await.unwrap().id;
    let private = f.create(ALICE, "SWG", false).await.unwrap().id;
    let shown = f.new_roadmap(ALICE, &public, "Shown", "").await.unwrap();
    let hidden = f.new_roadmap(ALICE, &private, "Hidden", "").await.unwrap();
    let m = milestone(&f, &public, "Public one", "", &shown.id).await;
    item(&f, &pool, &public, "quince", "open", &m.id).await;
    item(&f, &pool, &private, "raspberry", "open", &m.id).await;

    let listed = f.projects.public_roadmaps("PUB".into()).await.unwrap();
    assert_eq!(listed.roadmaps.len(), 1);
    assert_eq!(
        counts(&listed.roadmaps[0]),
        (1, 0, 0, 1, None),
        "the private item is not counted"
    );
    let detail = f
        .projects
        .public_roadmap(public.clone(), shown.id.clone())
        .await
        .unwrap();
    assert_eq!(detail.row, listed.roadmaps[0]);
    assert_eq!(detail.milestones.len(), 1);

    assert_refused(
        f.projects.public_roadmaps(private.clone()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        f.projects.public_roadmap(private, hidden.id.clone()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        f.projects.public_roadmap(public.clone(), hidden.id).await,
        Status::NotFound,
        UNKNOWN_ROADMAP,
    );
    assert_refused(
        f.projects.get_roadmap(who(ALICE), public, NO_SUCH.into()).await,
        Status::NotFound,
        UNKNOWN_ROADMAP,
    );
}

#[tokio::test]
async fn a_malformed_roadmap_id_is_invalid_before_any_lookup() {
    let f = fixture().await;
    for roadmap in ["", "Shown", "00000000-0000-4000-8000-0000000000FF"] {
        assert_refused(
            f.projects.get_roadmap(who(ALICE), "NOPE".into(), roadmap.into()).await,
            Status::Invalid,
            MALFORMED_ROADMAP,
        );
        assert_refused(
            f.projects.public_roadmap("NOPE".into(), roadmap.into()).await,
            Status::Invalid,
            MALFORMED_ROADMAP,
        );
    }
}
