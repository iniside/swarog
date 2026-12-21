//! The milestone writes against the local Postgres and the in-memory authz: the history of each change, CAS, the
//! unique title, the cap under concurrent creates, a delete clearing its links, and who may write.

use opsapi::{Error, Status};
use sqlx::PgPool;
use trackerapi::{
    Milestone, User, MAX_MILESTONES_PER_PROJECT, MAX_MILESTONE_DESCRIPTION_BYTES, MAX_MILESTONE_TITLE_BYTES,
    VIEWER_ROLE,
};

use crate::item_writes::{NOTHING_TO_CHANGE, NO_VERSION, REPEATED_CLEAR};
use crate::items::MAY_NOT_WRITE;
use crate::milestones::{
    already, milestone_cap, title_taken, MALFORMED_DUE_DATE, MALFORMED_MILESTONE, UNKNOWN_MILESTONE,
};
use crate::service::UNKNOWN_PROJECT;
use crate::test_support::{assert_refused, fixture, new_item, who, Fixture, ALICE, BOB, CAROL};
use crate::vocabulary_tests::lock_waiter;

const NO_SUCH: &str = "00000000-0000-4000-8000-0000000000ff";

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

/// An edit of `m` at its version giving only `title`, `description`, `due_date` and `clear`.
struct EditOf<'a> {
    m: &'a Milestone,
    title: &'a str,
    description: &'a str,
    due_date: &'a str,
    clear: &'a [&'a str],
}

impl Fixture {
    pub(crate) async fn new_milestone(&self, by: &str, project: &str, title: &str) -> Result<Milestone, Error> {
        self.new_milestone_with(by, project, title, "", "").await
    }

    async fn new_milestone_with(
        &self,
        by: &str,
        project: &str,
        title: &str,
        description: &str,
        due_date: &str,
    ) -> Result<Milestone, Error> {
        self.projects
            .create_milestone(
                who(by),
                project.into(),
                title.into(),
                description.into(),
                due_date.into(),
                None,
                String::new(),
                String::new(),
            )
            .await
    }

    async fn edit_of(&self, by: &str, edit: EditOf<'_>) -> Result<Milestone, Error> {
        self.projects
            .edit_milestone(
                who(by),
                edit.m.project.clone(),
                edit.m.id.clone(),
                edit.m.version,
                edit.title.into(),
                edit.description.into(),
                edit.due_date.into(),
                None,
                edit.clear.iter().map(|f| f.to_string()).collect(),
                String::new(),
                String::new(),
            )
            .await
    }

    async fn retitle(&self, by: &str, m: &Milestone, title: &str) -> Result<Milestone, Error> {
        let edit = EditOf {
            m,
            title,
            description: "",
            due_date: "",
            clear: &[],
        };
        self.edit_of(by, edit).await
    }

    pub(crate) async fn set_state_of(&self, by: &str, m: &Milestone, state: &str) -> Result<Milestone, Error> {
        self.projects
            .set_milestone_state(
                who(by),
                m.project.clone(),
                m.id.clone(),
                m.version,
                state.into(),
                String::new(),
                String::new(),
            )
            .await
    }

    pub(crate) async fn delete_of(&self, by: &str, m: &Milestone) -> Result<(), Error> {
        self.projects
            .delete_milestone(
                who(by),
                m.project.clone(),
                m.id.clone(),
                m.version,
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
        .map(|(v, reason, changes)| (v, reason, serde_json::from_str(&changes).unwrap()))
        .collect()
}

async fn count(pool: &PgPool, sql: &str, id: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned()))
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"))
}

/// Puts `n` milestones titled `fill-<i>` in `project`.
async fn fill(pool: &PgPool, project: &str, n: usize) {
    sqlx::query(
        "INSERT INTO tracker.milestones (id, project_id, title) \
         SELECT gen_random_uuid(), $1::uuid, 'fill-' || i FROM generate_series(1, $2) AS i",
    )
    .bind(project)
    .bind(n as i32)
    .execute(pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn each_create_edit_close_and_reopen_bumps_the_version_and_writes_one_history_row() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let m = f
        .new_milestone_with(ALICE, &p, "Alpha", "the first", "2028-02-29")
        .await
        .unwrap();
    assert_eq!(
        (m.state.as_str(), m.version, m.due_date.as_str(), m.created_by.as_str()),
        ("open", 1, "2028-02-29", "Alice#0001")
    );

    let edit = EditOf {
        m: &m,
        title: "Alpha 1",
        description: "",
        due_date: "2028-03-01",
        clear: &["description"],
    };
    let m = f.edit_of(ALICE, edit).await.unwrap();
    assert_eq!(
        (m.title.as_str(), m.description.as_str(), m.due_date.as_str(), m.version),
        ("Alpha 1", "", "2028-03-01", 2)
    );
    let edit = EditOf {
        m: &m,
        title: "",
        description: "",
        due_date: "",
        clear: &["due_date"],
    };
    let m = f.edit_of(ALICE, edit).await.unwrap();
    assert_eq!((m.due_date.as_str(), m.version), ("", 3));
    let m = f.set_state_of(ALICE, &m, "closed").await.unwrap();
    assert_refused(
        f.set_state_of(ALICE, &m, "closed").await,
        Status::Invalid,
        &already("closed").msg,
    );
    let m = f.set_state_of(ALICE, &m, "open").await.unwrap();
    assert_eq!((m.state.as_str(), m.version), ("open", 5));
    assert_refused(
        f.retitle(ALICE, &m, "Alpha 1").await,
        Status::Invalid,
        NOTHING_TO_CHANGE,
    );

    let json = |s: &str| serde_json::from_str::<serde_json::Value>(s).unwrap();
    assert_eq!(
        history(&pool, &m.id).await,
        vec![
            (
                1,
                "create".to_owned(),
                json(
                    r#"{"title":[null,"Alpha"],"description":[null,"the first"],"due_date":[null,"2028-02-29"],"state":[null,"open"]}"#
                )
            ),
            (
                2,
                "edit".to_owned(),
                json(
                    r#"{"title":["Alpha","Alpha 1"],"description":["the first",""],"due_date":["2028-02-29","2028-03-01"]}"#
                )
            ),
            (3, "edit".to_owned(), json(r#"{"due_date":["2028-03-01",null]}"#)),
            (4, "set-state".to_owned(), json(r#"{"state":["open","closed"]}"#)),
            (5, "set-state".to_owned(), json(r#"{"state":["closed","open"]}"#)),
        ]
    );
}

#[tokio::test]
async fn a_write_at_an_old_version_is_conflict_and_changes_nothing() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let old = f.new_milestone(ALICE, &p, "Alpha").await.unwrap();
    f.retitle(ALICE, &old, "Beta").await.unwrap();
    let stale = "expected_version: the milestone is at version 2";
    assert_refused(f.retitle(ALICE, &old, "Gamma").await, Status::Conflict, stale);
    assert_refused(f.set_state_of(ALICE, &old, "closed").await, Status::Conflict, stale);
    assert_refused(f.delete_of(ALICE, &old).await, Status::Conflict, stale);
    assert_eq!(history(&pool, &old.id).await.len(), 2);
    let title: String = sqlx::query_scalar("SELECT title FROM tracker.milestones WHERE id = $1::uuid")
        .bind(&old.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(title, "Beta");
}

#[tokio::test]
async fn a_title_the_project_holds_is_invalid_case_insensitively() {
    let f = fixture().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let other = f.create(ALICE, "OTH", false).await.unwrap().id;
    let alpha = f.new_milestone(ALICE, &p, "Alpha").await.unwrap();
    let beta = f.new_milestone(ALICE, &p, "Beta").await.unwrap();
    assert_refused(
        f.new_milestone(ALICE, &p, "ALPHA").await,
        Status::Invalid,
        &title_taken("ALPHA").msg,
    );
    assert_refused(
        f.retitle(ALICE, &beta, "alpha").await,
        Status::Invalid,
        &title_taken("alpha").msg,
    );
    f.set_state_of(ALICE, &alpha, "closed").await.unwrap();
    assert_refused(
        f.new_milestone(ALICE, &p, "alpha").await,
        Status::Invalid,
        &title_taken("alpha").msg,
    );
    f.new_milestone(ALICE, &other, "alpha")
        .await
        .expect("another project takes the title");
    f.retitle(ALICE, &beta, "BETA")
        .await
        .expect("a milestone recases its own title");
}

#[tokio::test]
async fn the_cap_holds_under_concurrent_creates() {
    let f = fixture().await.patient();
    let pool = pool().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    fill(&pool, &p, MAX_MILESTONES_PER_PROJECT - 1).await;
    let in_project = "SELECT count(*) FROM tracker.milestones WHERE project_id = $1::uuid";

    // A create waits for another holding the project row, then counts what that one wrote.
    let mut other = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM tracker.projects WHERE id = $1::uuid FOR NO KEY UPDATE")
        .bind(&p)
        .execute(&mut *other)
        .await
        .unwrap();
    sqlx::query("INSERT INTO tracker.milestones (id, project_id, title) VALUES (gen_random_uuid(), $1::uuid, 'last')")
        .bind(&p)
        .execute(&mut *other)
        .await
        .unwrap();
    let commit_once_waited = async {
        lock_waiter("tracker.create_milestone").await;
        other.commit().await.unwrap();
    };
    let (waited, ()) = tokio::join!(f.new_milestone(ALICE, &p, "over"), commit_once_waited);
    assert_refused(waited, Status::Invalid, &milestone_cap().msg);
    assert_eq!(count(&pool, in_project, &p).await, MAX_MILESTONES_PER_PROJECT as i64);

    sqlx::query("DELETE FROM tracker.milestones WHERE project_id = $1::uuid AND title = 'last'")
        .bind(&p)
        .execute(&pool)
        .await
        .unwrap();
    let (a, b) = tokio::join!(f.new_milestone(ALICE, &p, "a"), f.new_milestone(ALICE, &p, "b"));
    let landed = [&a, &b].iter().filter(|r| r.is_ok()).count();
    let refused: Vec<_> = [a, b].into_iter().filter_map(Result::err).collect();
    assert_eq!(landed, 1, "{refused:?}");
    assert_eq!(refused[0].msg, milestone_cap().msg);
    assert_eq!(count(&pool, in_project, &p).await, MAX_MILESTONES_PER_PROJECT as i64);
}

#[tokio::test]
async fn a_delete_clears_its_links_and_each_item_records_it() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let m = f.new_milestone(ALICE, &p, "Alpha").await.unwrap();
    let kept = f.new_milestone(ALICE, &p, "Beta").await.unwrap();
    let on = f.create_item(ALICE, new_item(&p, "on the milestone")).await.unwrap();
    let off = f.create_item(ALICE, new_item(&p, "on another")).await.unwrap();
    for (item, milestone) in [(&on, &m), (&off, &kept)] {
        sqlx::query(
            "INSERT INTO tracker.links (id, from_kind, from_id, kind, to_kind, to_id, source) \
             VALUES (gen_random_uuid(), 'item', $1, 'milestone', 'milestone', $2, 'manual')",
        )
        .bind(&item.id)
        .bind(&milestone.id)
        .execute(&pool)
        .await
        .unwrap();
    }

    f.delete_of(ALICE, &m).await.unwrap();
    let links = "SELECT count(*) FROM tracker.links WHERE kind = 'milestone' AND to_id = $1";
    assert_eq!(count(&pool, links, &m.id).await, 0);
    assert_eq!(
        count(&pool, links, &kept.id).await,
        1,
        "another milestone keeps its links"
    );
    let milestones = "SELECT count(*) FROM tracker.milestones WHERE id = $1::uuid";
    assert_eq!(count(&pool, milestones, &m.id).await, 0);
    let last: (i64, i64, String, String) = sqlx::query_as(
        "SELECT i.version, h.version, h.reason, h.changes::text FROM tracker.items i \
         JOIN tracker.item_history h ON h.item_id = i.id WHERE i.id = $1::uuid ORDER BY h.version DESC LIMIT 1",
    )
    .bind(&on.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (
            last.0,
            last.1,
            last.2.as_str(),
            serde_json::from_str::<serde_json::Value>(&last.3).unwrap()
        ),
        (
            on.version + 1,
            on.version + 1,
            "milestone-deleted",
            serde_json::json!({"milestone": [{"id": m.id, "title": m.title}, null]})
        )
    );
    let versions = "SELECT version FROM tracker.items WHERE id = $1::uuid";
    assert_eq!(
        count(&pool, versions, &off.id).await,
        off.version,
        "an item on another milestone is untouched"
    );
    assert_refused(f.delete_of(ALICE, &m).await, Status::NotFound, UNKNOWN_MILESTONE);
}

#[tokio::test]
async fn a_reader_is_forbidden_and_an_unreadable_or_unknown_project_is_not_found() {
    let f = fixture().await;
    let private = f.create(ALICE, "SWG", false).await.unwrap().id;
    let public = f.create(ALICE, "PUB", true).await.unwrap().id;
    let m = f.new_milestone(ALICE, &private, "Alpha").await.unwrap();
    f.authz.grants(BOB, &private, VIEWER_ROLE);

    assert_refused(
        f.new_milestone(BOB, &private, "Beta").await,
        Status::Forbidden,
        MAY_NOT_WRITE,
    );
    assert_refused(f.retitle(BOB, &m, "Beta").await, Status::Forbidden, MAY_NOT_WRITE);
    assert_refused(
        f.set_state_of(BOB, &m, "closed").await,
        Status::Forbidden,
        MAY_NOT_WRITE,
    );
    assert_refused(f.delete_of(BOB, &m).await, Status::Forbidden, MAY_NOT_WRITE);
    assert_refused(
        f.new_milestone(CAROL, &public, "Beta").await,
        Status::Forbidden,
        MAY_NOT_WRITE,
    );

    assert_refused(
        f.new_milestone(CAROL, &private, "Beta").await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(f.retitle(CAROL, &m, "Beta").await, Status::NotFound, UNKNOWN_PROJECT);
    assert_refused(
        f.new_milestone(ALICE, NO_SUCH, "Beta").await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_eq!(f.retitle(ALICE, &m, "Alpha 1").await.unwrap().version, 2);
}

#[tokio::test]
async fn a_milestone_the_project_lacks_is_not_found() {
    let f = fixture().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let other = f.create(ALICE, "OTH", false).await.unwrap().id;
    let theirs = f.new_milestone(ALICE, &other, "Alpha").await.unwrap();
    let mut elsewhere = theirs.clone();
    elsewhere.project = p.clone();
    let mut unknown = theirs.clone();
    unknown.id = NO_SUCH.into();
    for m in [&elsewhere, &unknown] {
        assert_refused(f.retitle(ALICE, m, "Beta").await, Status::NotFound, UNKNOWN_MILESTONE);
        assert_refused(
            f.set_state_of(ALICE, m, "closed").await,
            Status::NotFound,
            UNKNOWN_MILESTONE,
        );
        assert_refused(f.delete_of(ALICE, m).await, Status::NotFound, UNKNOWN_MILESTONE);
    }
    assert_eq!(f.retitle(ALICE, &theirs, "Beta").await.unwrap().version, 2);
}

#[tokio::test]
async fn malformed_arguments_are_invalid_before_any_lookup() {
    let f = fixture().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let m = f.new_milestone(ALICE, &p, "Alpha").await.unwrap();
    let title = format!("title: 1 to {MAX_MILESTONE_TITLE_BYTES} bytes");
    let description = format!("description: at most {MAX_MILESTONE_DESCRIPTION_BYTES} bytes");
    assert_refused(f.new_milestone(ALICE, &p, "").await, Status::Invalid, &title);
    let long = "t".repeat(MAX_MILESTONE_TITLE_BYTES + 1);
    assert_refused(f.new_milestone(ALICE, &p, &long).await, Status::Invalid, &title);
    let long = "d".repeat(MAX_MILESTONE_DESCRIPTION_BYTES + 1);
    assert_refused(
        f.new_milestone_with(ALICE, &p, "Beta", &long, "").await,
        Status::Invalid,
        &description,
    );
    for due in [
        "2027-02-29",
        "2027-13-01",
        "2027-1-01",
        "27-01-01xx",
        "0000-01-01",
        "２０27-01-01",
    ] {
        assert_refused(
            f.new_milestone_with(ALICE, &p, "Beta", "", due).await,
            Status::Invalid,
            MALFORMED_DUE_DATE,
        );
    }

    // The unknown project would be NotFound: each refusal comes first.
    let mut lost = m.clone();
    lost.project = NO_SUCH.into();
    let edit = |clear: &'static [&'static str], description: &'static str| EditOf {
        m: &lost,
        title: "",
        description,
        due_date: "",
        clear,
    };
    assert_refused(
        f.edit_of(ALICE, edit(&["title"], "")).await,
        Status::Invalid,
        "clear: each one of description, due_date, roadmap",
    );
    assert_refused(
        f.edit_of(ALICE, edit(&["due_date", "due_date"], "")).await,
        Status::Invalid,
        REPEATED_CLEAR,
    );
    assert_refused(
        f.edit_of(ALICE, edit(&["description"], "new")).await,
        Status::Invalid,
        "description: both given and cleared",
    );
    assert_refused(
        f.set_state_of(ALICE, &lost, "done").await,
        Status::Invalid,
        "state: not one of open, closed",
    );
    let mut malformed = lost.clone();
    malformed.id = m.id.to_uppercase();
    assert_refused(
        f.retitle(ALICE, &malformed, "Beta").await,
        Status::Invalid,
        MALFORMED_MILESTONE,
    );
    assert_refused(
        f.set_state_of(ALICE, &malformed, "closed").await,
        Status::Invalid,
        MALFORMED_MILESTONE,
    );
    assert_refused(
        f.delete_of(ALICE, &malformed).await,
        Status::Invalid,
        MALFORMED_MILESTONE,
    );
    lost.version = 0;
    assert_refused(f.delete_of(ALICE, &lost).await, Status::Invalid, NO_VERSION);
}
