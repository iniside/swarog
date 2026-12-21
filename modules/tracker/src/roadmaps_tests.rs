//! The roadmap writes against the local Postgres and the in-memory authz: the history of each change, CAS, the
//! unique name, the cap under concurrent creates, archive and reopen, a delete moving its milestones to no roadmap,
//! who may write, and the refusals before any I/O.

use opsapi::{Error, Status};
use sqlx::PgPool;
use trackerapi::{
    Roadmap, User, MAX_ROADMAPS_PER_PROJECT, MAX_ROADMAP_DESCRIPTION_BYTES, MAX_ROADMAP_NAME_BYTES, VIEWER_ROLE,
};

use crate::item_writes::{NOTHING_TO_CHANGE, NO_VERSION, REPEATED_CLEAR};
use crate::items::MAY_NOT_WRITE;
use crate::roadmaps::{already, name_taken, roadmap_cap, MALFORMED_ROADMAP, UNKNOWN_ROADMAP};
use crate::service::UNKNOWN_PROJECT;
use crate::test_support::{assert_refused, fixture, who, Fixture, ALICE, BOB, CAROL};
use crate::vocabulary_tests::lock_waiter;

const NO_SUCH: &str = "00000000-0000-4000-8000-0000000000ff";

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

fn json(s: &str) -> serde_json::Value {
    serde_json::from_str(s).unwrap()
}

impl Fixture {
    pub(crate) async fn new_roadmap(
        &self,
        by: &str,
        project: &str,
        name: &str,
        description: &str,
    ) -> Result<Roadmap, Error> {
        self.projects
            .create_roadmap(
                who(by),
                project.into(),
                name.into(),
                description.into(),
                String::new(),
                String::new(),
            )
            .await
    }

    async fn edit_roadmap_of(
        &self,
        by: &str,
        r: &Roadmap,
        name: &str,
        description: &str,
        clear: &[&str],
    ) -> Result<Roadmap, Error> {
        self.projects
            .edit_roadmap(
                who(by),
                r.project.clone(),
                r.id.clone(),
                r.version,
                name.into(),
                description.into(),
                clear.iter().map(|f| f.to_string()).collect(),
                String::new(),
                String::new(),
            )
            .await
    }

    pub(crate) async fn rename_roadmap(&self, by: &str, r: &Roadmap, name: &str) -> Result<Roadmap, Error> {
        self.edit_roadmap_of(by, r, name, "", &[]).await
    }

    pub(crate) async fn roadmap_state_of(&self, by: &str, r: &Roadmap, state: &str) -> Result<Roadmap, Error> {
        self.projects
            .set_roadmap_state(
                who(by),
                r.project.clone(),
                r.id.clone(),
                r.version,
                state.into(),
                String::new(),
                String::new(),
            )
            .await
    }

    pub(crate) async fn delete_roadmap_of(&self, by: &str, r: &Roadmap) -> Result<(), Error> {
        self.projects
            .delete_roadmap(
                who(by),
                r.project.clone(),
                r.id.clone(),
                r.version,
                String::new(),
                String::new(),
            )
            .await
    }
}

/// The roadmap's history as (version, reason, changes), oldest first.
async fn history(pool: &PgPool, roadmap: &str) -> Vec<(i64, String, serde_json::Value)> {
    let rows: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT version, reason, changes::text FROM tracker.roadmap_history \
         WHERE roadmap_id = $1::uuid ORDER BY version",
    )
    .bind(roadmap)
    .fetch_all(pool)
    .await
    .unwrap();
    rows.into_iter()
        .map(|(v, reason, changes)| (v, reason, json(&changes)))
        .collect()
}

async fn count(pool: &PgPool, sql: &str, id: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned()))
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"))
}

/// Puts the milestone `milestone` on `roadmap` in the table, with no milestone write.
async fn put_on(pool: &PgPool, milestone: &str, roadmap: &str) {
    sqlx::query("UPDATE tracker.milestones SET roadmap_id = $2::uuid WHERE id = $1::uuid")
        .bind(milestone)
        .bind(roadmap)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn each_create_rename_archive_and_reopen_bumps_the_version_and_writes_one_history_row() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let r = f.new_roadmap(ALICE, &p, "Launch", "the first").await.unwrap();
    assert_eq!(
        (r.state.as_str(), r.version, r.project.as_str(), r.created_by.as_str()),
        ("open", 1, p.as_str(), "Alice#0001")
    );
    let r = f
        .edit_roadmap_of(ALICE, &r, "Launch 1", "", &["description"])
        .await
        .unwrap();
    assert_eq!(
        (r.name.as_str(), r.description.as_str(), r.version),
        ("Launch 1", "", 2)
    );
    let r = f.edit_roadmap_of(ALICE, &r, "", "the second", &[]).await.unwrap();
    assert_eq!(
        (r.name.as_str(), r.description.as_str(), r.version),
        ("Launch 1", "the second", 3)
    );
    assert_refused(
        f.rename_roadmap(ALICE, &r, "Launch 1").await,
        Status::Invalid,
        NOTHING_TO_CHANGE,
    );
    let r = f.roadmap_state_of(ALICE, &r, "archived").await.unwrap();
    assert_refused(
        f.roadmap_state_of(ALICE, &r, "archived").await,
        Status::Invalid,
        &already("archived").msg,
    );
    let r = f.roadmap_state_of(ALICE, &r, "open").await.unwrap();
    assert_refused(
        f.roadmap_state_of(ALICE, &r, "open").await,
        Status::Invalid,
        &already("open").msg,
    );
    assert_eq!((r.state.as_str(), r.version), ("open", 5));

    assert_eq!(
        history(&pool, &r.id).await,
        vec![
            (
                1,
                "create".to_owned(),
                json(r#"{"name":[null,"Launch"],"description":[null,"the first"],"state":[null,"open"]}"#)
            ),
            (
                2,
                "edit".to_owned(),
                json(r#"{"name":["Launch","Launch 1"],"description":["the first",""]}"#)
            ),
            (3, "edit".to_owned(), json(r#"{"description":["","the second"]}"#)),
            (4, "set-state".to_owned(), json(r#"{"state":["open","archived"]}"#)),
            (5, "set-state".to_owned(), json(r#"{"state":["archived","open"]}"#)),
        ]
    );
    let bare = f.new_roadmap(ALICE, &p, "Bare", "").await.unwrap();
    assert_eq!(
        history(&pool, &bare.id).await,
        vec![(
            1,
            "create".to_owned(),
            json(r#"{"name":[null,"Bare"],"state":[null,"open"]}"#)
        )],
        "an empty description is not a change"
    );
}

#[tokio::test]
async fn a_write_at_an_old_version_is_conflict_and_changes_nothing() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let old = f.new_roadmap(ALICE, &p, "Launch", "").await.unwrap();
    f.rename_roadmap(ALICE, &old, "Beta").await.unwrap();
    let stale = "expected_version: the roadmap is at version 2";
    assert_refused(f.rename_roadmap(ALICE, &old, "Gamma").await, Status::Conflict, stale);
    assert_refused(
        f.roadmap_state_of(ALICE, &old, "archived").await,
        Status::Conflict,
        stale,
    );
    assert_refused(f.delete_roadmap_of(ALICE, &old).await, Status::Conflict, stale);
    assert_eq!(history(&pool, &old.id).await.len(), 2);
    let row: (String, String) = sqlx::query_as("SELECT name, state FROM tracker.roadmaps WHERE id = $1::uuid")
        .bind(&old.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(row, ("Beta".to_owned(), "open".to_owned()));
}

#[tokio::test]
async fn a_name_the_project_holds_is_invalid_case_insensitively() {
    let f = fixture().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let other = f.create(ALICE, "OTH", false).await.unwrap().id;
    let launch = f.new_roadmap(ALICE, &p, "Launch", "").await.unwrap();
    let beta = f.new_roadmap(ALICE, &p, "Beta", "").await.unwrap();
    assert_refused(
        f.new_roadmap(ALICE, &p, "LAUNCH", "").await,
        Status::Invalid,
        &name_taken("LAUNCH").msg,
    );
    assert_refused(
        f.rename_roadmap(ALICE, &beta, "launch").await,
        Status::Invalid,
        &name_taken("launch").msg,
    );
    f.roadmap_state_of(ALICE, &launch, "archived").await.unwrap();
    assert_refused(
        f.new_roadmap(ALICE, &p, "launch", "").await,
        Status::Invalid,
        &name_taken("launch").msg,
    );
    f.new_roadmap(ALICE, &other, "launch", "")
        .await
        .expect("another project takes the name");
    f.rename_roadmap(ALICE, &beta, "BETA")
        .await
        .expect("a roadmap recases its own name");
}

#[tokio::test]
async fn the_cap_holds_under_concurrent_creates() {
    let f = fixture().await.patient();
    let pool = pool().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    sqlx::query(
        "INSERT INTO tracker.roadmaps (id, project_id, name) \
         SELECT gen_random_uuid(), $1::uuid, 'fill-' || i FROM generate_series(1, $2) AS i",
    )
    .bind(&p)
    .bind((MAX_ROADMAPS_PER_PROJECT - 1) as i32)
    .execute(&pool)
    .await
    .unwrap();
    let in_project = "SELECT count(*) FROM tracker.roadmaps WHERE project_id = $1::uuid";

    // A create waits for another holding the project row, then counts what that one wrote.
    let mut other = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM tracker.projects WHERE id = $1::uuid FOR NO KEY UPDATE")
        .bind(&p)
        .execute(&mut *other)
        .await
        .unwrap();
    sqlx::query("INSERT INTO tracker.roadmaps (id, project_id, name) VALUES (gen_random_uuid(), $1::uuid, 'last')")
        .bind(&p)
        .execute(&mut *other)
        .await
        .unwrap();
    let commit_once_waited = async {
        lock_waiter("tracker.create_roadmap").await;
        other.commit().await.unwrap();
    };
    let (waited, ()) = tokio::join!(f.new_roadmap(ALICE, &p, "over", ""), commit_once_waited);
    assert_refused(waited, Status::Invalid, &roadmap_cap().msg);
    assert_eq!(count(&pool, in_project, &p).await, MAX_ROADMAPS_PER_PROJECT as i64);

    sqlx::query("DELETE FROM tracker.roadmaps WHERE project_id = $1::uuid AND name = 'last'")
        .bind(&p)
        .execute(&pool)
        .await
        .unwrap();
    let (a, b) = tokio::join!(f.new_roadmap(ALICE, &p, "a", ""), f.new_roadmap(ALICE, &p, "b", ""));
    let landed = [&a, &b].iter().filter(|r| r.is_ok()).count();
    let refused: Vec<_> = [a, b].into_iter().filter_map(Result::err).collect();
    assert_eq!(landed, 1, "{refused:?}");
    assert_eq!(refused[0].msg, roadmap_cap().msg);
    assert_eq!(count(&pool, in_project, &p).await, MAX_ROADMAPS_PER_PROJECT as i64);
}

#[tokio::test]
async fn archiving_keeps_the_milestones_and_a_delete_moves_each_to_no_roadmap_with_a_history_row() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let r = f.new_roadmap(ALICE, &p, "Launch", "").await.unwrap();
    let kept = f.new_roadmap(ALICE, &p, "Later", "").await.unwrap();
    let a = f.new_milestone(ALICE, &p, "Alpha").await.unwrap();
    let b = f.new_milestone(ALICE, &p, "Beta").await.unwrap();
    let elsewhere = f.new_milestone(ALICE, &p, "Gamma").await.unwrap();
    let none = f.new_milestone(ALICE, &p, "Delta").await.unwrap();
    for m in [&a, &b] {
        put_on(&pool, &m.id, &r.id).await;
    }
    put_on(&pool, &elsewhere.id, &kept.id).await;
    let on_it = "SELECT count(*) FROM tracker.milestones WHERE roadmap_id = $1::uuid";

    let r = f.roadmap_state_of(ALICE, &r, "archived").await.unwrap();
    assert_eq!(
        count(&pool, on_it, &r.id).await,
        2,
        "an archived roadmap keeps its milestones"
    );
    let r = f.rename_roadmap(ALICE, &r, "Launch 1").await.unwrap();
    f.delete_roadmap_of(ALICE, &r).await.unwrap();

    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM tracker.roadmaps WHERE id = $1::uuid",
            &r.id
        )
        .await,
        0
    );
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM tracker.roadmap_history WHERE roadmap_id = $1::uuid",
            &r.id
        )
        .await,
        0
    );
    for m in [&a, &b] {
        let last: (Option<String>, i64, i64, String, String) = sqlx::query_as(
            "SELECT m.roadmap_id::text, m.version, h.version, h.reason, h.changes::text FROM tracker.milestones m \
             JOIN tracker.milestone_history h ON h.milestone_id = m.id WHERE m.id = $1::uuid \
             ORDER BY h.version DESC LIMIT 1",
        )
        .bind(&m.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            (last.0, last.1, last.2, last.3.as_str(), json(&last.4)),
            (
                None,
                m.version + 1,
                m.version + 1,
                "roadmap-deleted",
                serde_json::json!({"roadmap": [{"id": r.id, "name": "Launch 1"}, null]})
            ),
            "{}",
            m.title
        );
    }
    let versions = "SELECT version FROM tracker.milestones WHERE id = $1::uuid";
    for m in [&elsewhere, &none] {
        assert_eq!(
            count(&pool, versions, &m.id).await,
            m.version,
            "{} is untouched",
            m.title
        );
    }
    assert_eq!(
        count(&pool, on_it, &kept.id).await,
        1,
        "another roadmap keeps its milestone"
    );
    assert_refused(f.delete_roadmap_of(ALICE, &r).await, Status::NotFound, UNKNOWN_ROADMAP);
}

#[tokio::test]
async fn a_reader_is_forbidden_and_an_unknown_project_or_roadmap_is_not_found() {
    let f = fixture().await;
    let private = f.create(ALICE, "SWG", false).await.unwrap().id;
    let other = f.create(ALICE, "OTH", false).await.unwrap().id;
    let r = f.new_roadmap(ALICE, &private, "Launch", "").await.unwrap();
    f.authz.grants(BOB, &private, VIEWER_ROLE);

    assert_refused(
        f.new_roadmap(BOB, &private, "Beta", "").await,
        Status::Forbidden,
        MAY_NOT_WRITE,
    );
    assert_refused(
        f.rename_roadmap(BOB, &r, "Beta").await,
        Status::Forbidden,
        MAY_NOT_WRITE,
    );
    assert_refused(
        f.roadmap_state_of(BOB, &r, "archived").await,
        Status::Forbidden,
        MAY_NOT_WRITE,
    );
    assert_refused(f.delete_roadmap_of(BOB, &r).await, Status::Forbidden, MAY_NOT_WRITE);
    assert_refused(
        f.new_roadmap(CAROL, &private, "Beta", "").await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        f.new_roadmap(ALICE, NO_SUCH, "Beta", "").await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );

    let mut elsewhere = r.clone();
    elsewhere.project = other.clone();
    let mut unknown = r.clone();
    unknown.id = NO_SUCH.into();
    for lost in [&elsewhere, &unknown] {
        assert_refused(
            f.rename_roadmap(ALICE, lost, "Beta").await,
            Status::NotFound,
            UNKNOWN_ROADMAP,
        );
        assert_refused(
            f.roadmap_state_of(ALICE, lost, "archived").await,
            Status::NotFound,
            UNKNOWN_ROADMAP,
        );
        assert_refused(
            f.delete_roadmap_of(ALICE, lost).await,
            Status::NotFound,
            UNKNOWN_ROADMAP,
        );
    }
    assert_eq!(f.rename_roadmap(ALICE, &r, "Launch 1").await.unwrap().version, 2);
}

#[tokio::test]
async fn malformed_arguments_are_invalid_before_any_lookup() {
    let f = fixture().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let r = f.new_roadmap(ALICE, &p, "Launch", "").await.unwrap();
    let name = format!("name: 1 to {MAX_ROADMAP_NAME_BYTES} bytes");
    let description = format!("description: at most {MAX_ROADMAP_DESCRIPTION_BYTES} bytes");
    // The unknown project would be NotFound: each refusal comes first.
    assert_refused(f.new_roadmap(ALICE, NO_SUCH, "", "").await, Status::Invalid, &name);
    let long = "n".repeat(MAX_ROADMAP_NAME_BYTES + 1);
    assert_refused(f.new_roadmap(ALICE, NO_SUCH, &long, "").await, Status::Invalid, &name);
    let long = "d".repeat(MAX_ROADMAP_DESCRIPTION_BYTES + 1);
    assert_refused(
        f.new_roadmap(ALICE, NO_SUCH, "Beta", &long).await,
        Status::Invalid,
        &description,
    );

    let mut lost = r.clone();
    lost.project = NO_SUCH.into();
    assert_refused(
        f.edit_roadmap_of(ALICE, &lost, "", "", &["name"]).await,
        Status::Invalid,
        "clear: each one of description",
    );
    assert_refused(
        f.edit_roadmap_of(ALICE, &lost, "", "", &["description", "description"])
            .await,
        Status::Invalid,
        REPEATED_CLEAR,
    );
    assert_refused(
        f.edit_roadmap_of(ALICE, &lost, "", "new", &["description"]).await,
        Status::Invalid,
        "description: both given and cleared",
    );
    assert_refused(
        f.roadmap_state_of(ALICE, &lost, "closed").await,
        Status::Invalid,
        "state: not one of open, archived",
    );
    for id in [r.id.to_uppercase(), "launch".to_owned(), String::new()] {
        let mut malformed = lost.clone();
        malformed.id = id;
        assert_refused(
            f.rename_roadmap(ALICE, &malformed, "Beta").await,
            Status::Invalid,
            MALFORMED_ROADMAP,
        );
        assert_refused(
            f.roadmap_state_of(ALICE, &malformed, "archived").await,
            Status::Invalid,
            MALFORMED_ROADMAP,
        );
        assert_refused(
            f.delete_roadmap_of(ALICE, &malformed).await,
            Status::Invalid,
            MALFORMED_ROADMAP,
        );
    }
    lost.version = 0;
    assert_refused(f.delete_roadmap_of(ALICE, &lost).await, Status::Invalid, NO_VERSION);
    assert_refused(
        f.rename_roadmap(ALICE, &lost, "Beta").await,
        Status::Invalid,
        NO_VERSION,
    );
}
