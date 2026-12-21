//! A milestone's roadmap against the local Postgres: put on, moved between and taken off roadmaps with one history
//! row each naming the roadmaps by id and name, the refusals of an unknown, foreign, malformed or archived roadmap, a
//! kept archived roadmap passing, an edit racing an archive or a delete of its target roadmap, and the reads.

use opsapi::{Error, Status};
use sqlx::PgPool;
use trackerapi::{Milestone, Roadmap, RoadmapRef, User};

use crate::item_writes::NOTHING_TO_CHANGE;
use crate::milestones::ROADMAP_IS_ARCHIVED;
use crate::roadmaps::{MALFORMED_ROADMAP, UNKNOWN_ROADMAP};
use crate::test_support::{assert_refused, fixture, who, Fixture, ALICE};
use crate::vocabulary_tests::lock_waiter;

const NO_SUCH: &str = "00000000-0000-4000-8000-0000000000ff";

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

fn json(s: &str) -> serde_json::Value {
    serde_json::from_str(s).unwrap()
}

fn on(r: &Roadmap) -> Option<RoadmapRef> {
    Some(RoadmapRef {
        id: r.id.clone(),
        name: r.name.clone(),
    })
}

impl Fixture {
    async fn new_milestone_on(&self, project: &str, title: &str, roadmap: Option<&str>) -> Result<Milestone, Error> {
        self.projects
            .create_milestone(
                who(ALICE),
                project.into(),
                title.into(),
                String::new(),
                String::new(),
                roadmap.map(str::to_owned),
                String::new(),
                String::new(),
            )
            .await
    }

    /// An edit of `m` at its version giving `title` (empty for not given), `roadmap` and `clear`.
    async fn move_milestone(
        &self,
        m: &Milestone,
        title: &str,
        roadmap: Option<&str>,
        clear: &[&str],
    ) -> Result<Milestone, Error> {
        self.projects
            .edit_milestone(
                who(ALICE),
                m.project.clone(),
                m.id.clone(),
                m.version,
                title.into(),
                String::new(),
                String::new(),
                roadmap.map(str::to_owned),
                clear.iter().map(|f| f.to_string()).collect(),
                String::new(),
                String::new(),
            )
            .await
    }
}

/// The milestone's history as (version, reason, changes), oldest first.
async fn history(pool: &PgPool, milestone: &str) -> Vec<(i64, String, serde_json::Value)> {
    let rows: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT version, reason, changes::text FROM tracker.milestone_history \
         WHERE milestone_id = $1::uuid ORDER BY version",
    )
    .bind(milestone)
    .fetch_all(pool)
    .await
    .unwrap();
    rows.into_iter()
        .map(|(v, reason, changes)| (v, reason, json(&changes)))
        .collect()
}

async fn stored(pool: &PgPool, milestone: &str) -> (Option<String>, i64) {
    sqlx::query_as("SELECT roadmap_id::text, version FROM tracker.milestones WHERE id = $1::uuid")
        .bind(milestone)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_milestone_is_put_on_moved_between_and_taken_off_roadmaps_with_one_history_row_each() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let launch = f.new_roadmap(ALICE, &p, "Launch", "").await.unwrap();
    let later = f.new_roadmap(ALICE, &p, "Later", "").await.unwrap();
    let launch_ref = serde_json::json!({"id": launch.id, "name": "Launch"});
    let later_ref = serde_json::json!({"id": later.id, "name": "Later"});

    let m = f.new_milestone_on(&p, "Alpha", Some(&launch.id)).await.unwrap();
    assert_eq!((m.version, m.roadmap.clone()), (1, on(&launch)));
    let moved = f.move_milestone(&m, "", Some(&later.id), &[]).await.unwrap();
    assert_eq!((moved.version, moved.roadmap.clone()), (2, on(&later)));
    assert_refused(
        f.move_milestone(&moved, "", Some(&later.id), &[]).await,
        Status::Invalid,
        NOTHING_TO_CHANGE,
    );
    let off = f.move_milestone(&moved, "", None, &["roadmap"]).await.unwrap();
    assert_eq!((off.version, off.roadmap.clone()), (3, None));
    assert_eq!(stored(&pool, &m.id).await, (None, 3));
    assert_eq!(
        history(&pool, &m.id).await,
        vec![
            (
                1,
                "create".to_owned(),
                serde_json::json!({"title": [null, "Alpha"], "state": [null, "open"], "roadmap": [null, launch_ref]})
            ),
            (
                2,
                "edit".to_owned(),
                serde_json::json!({"roadmap": [launch_ref, later_ref]})
            ),
            (3, "edit".to_owned(), serde_json::json!({"roadmap": [later_ref, null]})),
        ]
    );

    let none = f.new_milestone_on(&p, "Beta", None).await.unwrap();
    assert_eq!(none.roadmap, None);
    let (_, _, created) = history(&pool, &none.id).await.remove(0);
    assert!(created.get("roadmap").is_none(), "{created}");
    let retitled = f.move_milestone(&off, "Alpha 1", None, &[]).await.unwrap();
    assert_eq!(retitled.roadmap, None, "a roadmap not given stays as it is");
}

#[tokio::test]
async fn an_unknown_foreign_or_archived_roadmap_is_refused_and_a_kept_archived_one_is_not() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let other = f.create(ALICE, "OTH", false).await.unwrap().id;
    let theirs = f.new_roadmap(ALICE, &other, "Theirs", "").await.unwrap();
    let kept = f.new_roadmap(ALICE, &p, "Kept", "").await.unwrap();
    let m = f.new_milestone_on(&p, "Alpha", Some(&kept.id)).await.unwrap();
    let free = f.new_milestone_on(&p, "Beta", None).await.unwrap();

    for roadmap in [NO_SUCH, theirs.id.as_str()] {
        assert_refused(
            f.new_milestone_on(&p, "Gamma", Some(roadmap)).await,
            Status::NotFound,
            UNKNOWN_ROADMAP,
        );
        assert_refused(
            f.move_milestone(&m, "", Some(roadmap), &[]).await,
            Status::NotFound,
            UNKNOWN_ROADMAP,
        );
    }

    let kept = f.roadmap_state_of(ALICE, &kept, "archived").await.unwrap();
    assert_refused(
        f.new_milestone_on(&p, "Gamma", Some(&kept.id)).await,
        Status::Invalid,
        ROADMAP_IS_ARCHIVED,
    );
    assert_refused(
        f.move_milestone(&free, "", Some(&kept.id), &[]).await,
        Status::Invalid,
        ROADMAP_IS_ARCHIVED,
    );
    let in_project: i64 = sqlx::query_scalar("SELECT count(*) FROM tracker.milestones WHERE project_id = $1::uuid")
        .bind(&p)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(in_project, 2, "no refused create landed");
    assert_eq!(stored(&pool, &free.id).await, (None, 1));
    assert_eq!(stored(&pool, &m.id).await, (Some(kept.id.clone()), 1));

    // D2: the archived roadmap the milestone is on is kept, given or not, with no state check.
    let given = f.move_milestone(&m, "Alpha 1", Some(&kept.id), &[]).await.unwrap();
    assert_eq!((given.version, given.roadmap.clone()), (2, on(&kept)));
    let not_given = f.move_milestone(&given, "Alpha 2", None, &[]).await.unwrap();
    assert_eq!((not_given.version, not_given.roadmap.clone()), (3, on(&kept)));
    let off = f.move_milestone(&not_given, "", None, &["roadmap"]).await.unwrap();
    assert_eq!(off.roadmap, None);
}

#[tokio::test]
async fn a_malformed_roadmap_is_invalid_before_any_lookup() {
    let f = fixture().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let r = f.new_roadmap(ALICE, &p, "Launch", "").await.unwrap();
    let m = f.new_milestone_on(&p, "Alpha", None).await.unwrap();
    // The unknown project would be NotFound: each refusal comes first.
    let mut lost = m.clone();
    lost.project = NO_SUCH.into();
    let upper = r.id.to_uppercase();
    for roadmap in ["", "not-a-uuid", upper.as_str()] {
        assert_refused(
            f.new_milestone_on(NO_SUCH, "Beta", Some(roadmap)).await,
            Status::Invalid,
            MALFORMED_ROADMAP,
        );
        assert_refused(
            f.move_milestone(&lost, "", Some(roadmap), &[]).await,
            Status::Invalid,
            MALFORMED_ROADMAP,
        );
    }
    assert_refused(
        f.move_milestone(&lost, "", Some(&r.id), &["roadmap"]).await,
        Status::Invalid,
        "roadmap: both given and cleared",
    );
}

#[tokio::test]
async fn an_edit_racing_an_archive_or_a_delete_of_its_target_roadmap_waits_for_it() {
    let f = fixture().await.patient();
    let pool = pool().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let r = f.new_roadmap(ALICE, &p, "Launch", "").await.unwrap();
    let m = f.new_milestone_on(&p, "Alpha", None).await.unwrap();

    // The archive holds the roadmap FOR UPDATE: the edit waits on its FOR SHARE, then sees it archived.
    let mut archive = pool.begin().await.unwrap();
    let status: String = sqlx::query_scalar(
        "SELECT out_status FROM tracker.set_roadmap_state($1::uuid, $2::uuid, $3, 'archived', $4::uuid, NULL, '')",
    )
    .bind(&p)
    .bind(&r.id)
    .bind(r.version)
    .bind(ALICE)
    .fetch_one(&mut *archive)
    .await
    .unwrap();
    assert_eq!(status, "ok");
    let commit_once_waited = async {
        lock_waiter("tracker.edit_milestone").await;
        archive.commit().await.unwrap();
    };
    let (waited, ()) = tokio::join!(f.move_milestone(&m, "", Some(&r.id), &[]), commit_once_waited);
    assert_refused(waited, Status::Invalid, ROADMAP_IS_ARCHIVED);
    assert_eq!(stored(&pool, &m.id).await, (None, 1));

    // The edit holds the reopened roadmap FOR SHARE: the archive waits, then keeps the milestone on it (D3).
    let mut archived = r.clone();
    archived.version += 1;
    let r = f.roadmap_state_of(ALICE, &archived, "open").await.unwrap();
    let mut put = pool.begin().await.unwrap();
    let status: String = sqlx::query_scalar(
        "SELECT out_status FROM tracker.edit_milestone($1::uuid, $2::uuid, $3, NULL, NULL, NULL, $4::uuid, '{}', \
         $5::uuid, NULL, '')",
    )
    .bind(&p)
    .bind(&m.id)
    .bind(m.version)
    .bind(&r.id)
    .bind(ALICE)
    .fetch_one(&mut *put)
    .await
    .unwrap();
    assert_eq!(status, "ok");
    let commit_once_waited = async {
        lock_waiter("tracker.set_roadmap_state").await;
        put.commit().await.unwrap();
    };
    let (archived, ()) = tokio::join!(f.roadmap_state_of(ALICE, &r, "archived"), commit_once_waited);
    let archived = archived.unwrap();
    assert_eq!(stored(&pool, &m.id).await, (Some(r.id.clone()), 2));

    // A delete waits the same way, then moves the milestone the edit put on the roadmap to none.
    let m2 = f.new_milestone_on(&p, "Beta", None).await.unwrap();
    let archived = f.roadmap_state_of(ALICE, &archived, "open").await.unwrap();
    let mut put = pool.begin().await.unwrap();
    sqlx::query(
        "SELECT out_status FROM tracker.edit_milestone($1::uuid, $2::uuid, $3, NULL, NULL, NULL, $4::uuid, '{}', \
         $5::uuid, NULL, '')",
    )
    .bind(&p)
    .bind(&m2.id)
    .bind(m2.version)
    .bind(&archived.id)
    .bind(ALICE)
    .execute(&mut *put)
    .await
    .unwrap();
    let commit_once_waited = async {
        lock_waiter("tracker.delete_roadmap").await;
        put.commit().await.unwrap();
    };
    let (deleted, ()) = tokio::join!(f.delete_roadmap_of(ALICE, &archived), commit_once_waited);
    deleted.unwrap();
    assert_eq!(stored(&pool, &m2.id).await, (None, 3));
    assert_eq!(stored(&pool, &m.id).await, (None, 3));
}

#[tokio::test]
async fn the_list_and_one_milestone_carry_the_roadmap_by_its_current_name() {
    let f = fixture().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let r = f.new_roadmap(ALICE, &p, "Launch", "").await.unwrap();
    let m = f.new_milestone_on(&p, "Alpha", Some(&r.id)).await.unwrap();
    let free = f.new_milestone_on(&p, "Beta", None).await.unwrap();
    let r = f.rename_roadmap(ALICE, &r, "Launch 1").await.unwrap();

    let list = f.projects.list_milestones(who(ALICE), p.clone()).await.unwrap();
    let roadmaps: Vec<_> = list
        .milestones
        .iter()
        .map(|row| (row.milestone.title.as_str(), row.milestone.roadmap.clone()))
        .collect();
    assert_eq!(roadmaps, vec![("Alpha", on(&r)), ("Beta", None)]);
    let one = f
        .projects
        .get_milestone(who(ALICE), p.clone(), m.id.clone())
        .await
        .unwrap();
    assert_eq!(one.row.milestone.roadmap, on(&r));
    let one = f.projects.get_milestone(who(ALICE), p, free.id).await.unwrap();
    assert_eq!(one.row.milestone.roadmap, None);
}
