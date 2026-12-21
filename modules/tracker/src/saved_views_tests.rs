//! The saved view ops against the local Postgres and the in-memory authz: who sees, writes and shares a view, the
//! versions, the names and caps per scope, the purge's refusal and the refusals before any I/O.

use opsapi::{Error, Status};
use sqlx::PgPool;
use trackerapi::{SavedView, User, MAX_PRIVATE_VIEWS, MAX_SHARED_VIEWS, MAX_VIEW_COLUMNS, SUMMARY_FIELDS, VIEWER_ROLE};

use crate::item_writes::{NOTHING_TO_CHANGE, NO_VERSION};
use crate::items::MAY_NOT_WRITE;
use crate::members::UNKNOWN_USER_NAME;
use crate::saved_views::{
    private_cap, shared_cap, ALREADY_SHARED, CONTROL_IN_NAME, MALFORMED_VIEW, NUL_IN_QUERY, PRIVATE_NAME_TAKEN,
    SHARED_NAME_TAKEN, UNKNOWN_VIEW,
};
use crate::service::{UNKNOWN_PROJECT, USER_PURGED};
use crate::test_support::{assert_refused, fixture, who, Fixture, AGENT, ALICE, BOB, CAROL};
use crate::vocabulary_tests::lock_waiter;

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

impl Fixture {
    async fn save(&self, by: &str, project: &str, name: &str, shared: bool) -> Result<SavedView, Error> {
        self.projects
            .create_view(
                who(by),
                project.into(),
                name.into(),
                "state:open".into(),
                vec!["state".into()],
                shared,
            )
            .await
    }

    async fn edit(&self, by: &str, v: &SavedView, name: &str, query: &str) -> Result<SavedView, Error> {
        self.projects
            .edit_view(
                who(by),
                v.project.clone(),
                v.id.clone(),
                v.version,
                name.into(),
                query.into(),
                v.columns.clone(),
            )
            .await
    }

    async fn drop_view(&self, by: &str, v: &SavedView) -> Result<(), Error> {
        self.projects
            .delete_view(who(by), v.project.clone(), v.id.clone(), v.version)
            .await
    }

    async fn share(&self, by: &str, v: &SavedView) -> Result<SavedView, Error> {
        self.projects
            .share_view(who(by), v.project.clone(), v.id.clone(), v.version)
            .await
    }

    /// The names `by` lists, a private view's in brackets.
    async fn names(&self, by: &str, project: &str) -> Vec<String> {
        let listed = self.projects.list_views(who(by), project.into()).await.unwrap();
        listed.views.into_iter().map(named).collect()
    }
}

fn named(v: SavedView) -> String {
    if v.shared {
        v.name
    } else {
        format!("[{}]", v.name)
    }
}

/// `count` views of `owner` in `project`, shared for `None`.
async fn fill(pool: &PgPool, project: &str, owner: Option<&str>, count: usize) {
    sqlx::query(
        "INSERT INTO tracker.saved_views (id, project_id, owner_user_id, name, query, columns) \
         SELECT gen_random_uuid(), $1::uuid, $2::uuid, 'fill-' || i, '', '{}' FROM generate_series(1, $3) AS i",
    )
    .bind(project)
    .bind(owner)
    .bind(count as i32)
    .execute(pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn a_view_is_answered_as_stored_and_an_edit_replaces_its_fields() {
    let f = fixture().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let columns = ["plan", "key", "state", "plan"].map(String::from).to_vec();
    let v = f
        .projects
        .create_view(
            who(ALICE),
            "SWG".into(),
            "Open".into(),
            "plan:gone sort:priority".into(),
            columns,
            true,
        )
        .await
        .unwrap();
    assert_eq!(
        (v.project.as_str(), v.name.as_str(), v.version),
        (p.as_str(), "Open", 1)
    );
    assert_eq!(v.query, "plan:gone sort:priority", "a plan it names is not looked up");
    assert_eq!(v.columns, ["plan", "state"], "key and repeats are dropped");
    assert_eq!((v.shared, v.mine, v.created_by.as_str()), (true, true, "Alice#0001"));
    assert_eq!(
        f.projects.list_views(who(ALICE), p.clone()).await.unwrap().views,
        vec![v.clone()]
    );

    let edited = f
        .projects
        .edit_view(
            who(ALICE),
            p.clone(),
            v.id.clone(),
            1,
            "All".into(),
            String::new(),
            Vec::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        (
            edited.name.as_str(),
            edited.query.as_str(),
            edited.columns.len(),
            edited.version
        ),
        ("All", "", 0, 2)
    );
    assert_refused(
        f.edit(ALICE, &edited, "All", "").await,
        Status::Invalid,
        NOTHING_TO_CHANGE,
    );
    f.drop_view(ALICE, &edited).await.unwrap();
    assert!(f.names(ALICE, &p).await.is_empty());
}

#[tokio::test]
async fn another_users_private_view_is_not_found_for_every_op() {
    let f = fixture().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    f.authz.grants(BOB, &p, "contributor");
    let v = f.save(BOB, &p, "Mine", false).await.unwrap();
    assert!(!v.shared && v.mine);
    assert!(f.names(ALICE, &p).await.is_empty(), "an admin does not list it");
    assert_refused(f.edit(ALICE, &v, "x", "").await, Status::NotFound, UNKNOWN_VIEW);
    assert_refused(f.drop_view(ALICE, &v).await, Status::NotFound, UNKNOWN_VIEW);
    assert_refused(f.share(ALICE, &v).await, Status::NotFound, UNKNOWN_VIEW);
    assert_eq!(f.names(BOB, &p).await, ["[Mine]"]);

    f.authz.revokes(BOB, &p);
    assert_refused(f.edit(BOB, &v, "x", "").await, Status::NotFound, UNKNOWN_PROJECT);
    assert_refused(
        f.projects.list_views(who(BOB), p.clone()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
}

#[tokio::test]
async fn a_view_of_another_project_is_not_found() {
    let f = fixture().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let other = f.create(ALICE, "OTH", false).await.unwrap().id;
    let v = f.save(ALICE, &p, "Open", true).await.unwrap();
    let elsewhere = SavedView {
        project: other,
        ..v.clone()
    };
    assert_refused(f.edit(ALICE, &elsewhere, "x", "").await, Status::NotFound, UNKNOWN_VIEW);
    assert_refused(f.drop_view(ALICE, &elsewhere).await, Status::NotFound, UNKNOWN_VIEW);
}

#[tokio::test]
async fn a_reader_keeps_private_views_and_neither_writes_nor_makes_a_shared_one() {
    let f = fixture().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    f.authz.grants(BOB, &p, VIEWER_ROLE);
    let shared = f.save(ALICE, &p, "Team", true).await.unwrap();
    assert_refused(f.save(BOB, &p, "x", true).await, Status::Forbidden, MAY_NOT_WRITE);
    assert_refused(f.edit(BOB, &shared, "x", "").await, Status::Forbidden, MAY_NOT_WRITE);
    assert_refused(f.drop_view(BOB, &shared).await, Status::Forbidden, MAY_NOT_WRITE);
    assert_refused(f.share(BOB, &shared).await, Status::Forbidden, MAY_NOT_WRITE);

    let v = f.save(BOB, &p, "Mine", false).await.unwrap();
    let v = f.edit(BOB, &v, "Mine 2", "").await.unwrap();
    assert_refused(f.share(BOB, &v).await, Status::Forbidden, MAY_NOT_WRITE);
    assert_eq!(f.names(BOB, &p).await, ["Team", "[Mine 2]"]);
    f.drop_view(BOB, &v).await.unwrap();

    f.authz.grants(BOB, &p, "contributor");
    f.edit(BOB, &shared, "Team 2", "")
        .await
        .expect("any writer edits a shared view");
}

#[tokio::test]
async fn a_share_moves_the_view_to_the_project_and_keeps_its_creator() {
    let f = fixture().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    f.authz.grants(BOB, &p, "contributor");
    let v = f.save(BOB, &p, "Mine", false).await.unwrap();
    let shared = f.share(BOB, &v).await.unwrap();
    assert_eq!((shared.shared, shared.version), (true, 2));
    assert_eq!(shared.created_by, "Bob#0002");
    let seen = f.projects.list_views(who(ALICE), p.clone()).await.unwrap().views;
    assert_eq!((seen[0].id.as_str(), seen[0].mine), (v.id.as_str(), false));
    assert_refused(f.share(BOB, &shared).await, Status::Invalid, ALREADY_SHARED);

    let again = f
        .save(BOB, &p, "MINE", false)
        .await
        .expect("a private view takes a shared name");
    assert_refused(f.share(BOB, &again).await, Status::Invalid, SHARED_NAME_TAKEN);
    assert_eq!(f.names(BOB, &p).await, ["Mine", "[MINE]"]);
}

#[tokio::test]
async fn an_agent_lists_its_own_private_views_and_not_its_parents() {
    let f = fixture().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    f.agents.owns(ALICE, AGENT);
    f.authz.grants(AGENT, &p, "contributor");
    f.save(ALICE, &p, "Parent", false).await.unwrap();
    f.save(AGENT, &p, "Agent", false).await.unwrap();
    assert_eq!(f.names(AGENT, &p).await, ["[Agent]"]);
    assert_eq!(f.names(ALICE, &p).await, ["[Parent]"]);
}

#[tokio::test]
async fn a_write_at_an_old_version_is_conflict_and_changes_nothing() {
    let f = fixture().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    for shared in [true, false] {
        let old = f.save(ALICE, &p, "Open", shared).await.unwrap();
        let now = f.edit(ALICE, &old, "Newer", "").await.unwrap();
        let stale = "expected_version: the view is at version 2";
        assert_refused(f.edit(ALICE, &old, "x", "").await, Status::Conflict, stale);
        assert_refused(f.drop_view(ALICE, &old).await, Status::Conflict, stale);
        assert_refused(f.share(ALICE, &old).await, Status::Conflict, stale);
        let listed = f.projects.list_views(who(ALICE), p.clone()).await.unwrap().views;
        assert!(listed.contains(&now), "{listed:?}");
    }
}

#[tokio::test]
async fn a_name_is_taken_within_its_scope_only() {
    let f = fixture().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    f.authz.grants(BOB, &p, VIEWER_ROLE);
    for (by, shared, taken) in [
        (ALICE, true, SHARED_NAME_TAKEN),
        (ALICE, false, PRIVATE_NAME_TAKEN),
        (BOB, false, PRIVATE_NAME_TAKEN),
    ] {
        f.save(by, &p, "Open", shared).await.unwrap();
        assert_refused(f.save(by, &p, "OPEN", shared).await, Status::Invalid, taken);
        let other = f.save(by, &p, "Other", shared).await.unwrap();
        assert_refused(f.edit(by, &other, "open", "").await, Status::Invalid, taken);
        f.edit(by, &other, "OTHER", "")
            .await
            .expect("a view recases its own name");
    }
}

#[tokio::test]
async fn public_views_answers_the_shared_views_of_a_public_project_alone() {
    let f = fixture().await;
    let public = f.create(ALICE, "PUB", true).await.unwrap().id;
    let private = f.create(ALICE, "PRV", false).await.unwrap().id;
    for p in [&public, &private] {
        f.save(ALICE, p, "b team", true).await.unwrap();
        f.save(ALICE, p, "A team", true).await.unwrap();
        f.save(ALICE, p, "Mine", false).await.unwrap();
    }
    f.save(CAROL, &public, "Carol's", false)
        .await
        .expect("any signed-in reader keeps private views");
    let views = f.projects.public_views("PUB".into()).await.unwrap().views;
    assert!(views.iter().all(|v| !v.mine && v.created_by == "Alice#0001"));
    let names: Vec<String> = views.into_iter().map(named).collect();
    assert_eq!(names, ["A team", "b team"]);
    assert_refused(
        f.projects.public_views(private).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
}

#[tokio::test]
async fn a_purged_user_saves_nothing_and_a_cleared_creator_reads_as_deleted() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let v = f.save(ALICE, &p, "Team", true).await.unwrap();
    sqlx::query("UPDATE tracker.saved_views SET created_by = NULL")
        .execute(&pool)
        .await
        .unwrap();
    let seen = f.projects.list_views(who(ALICE), p.clone()).await.unwrap().views;
    assert_eq!((seen[0].created_by.as_str(), seen[0].mine), (UNKNOWN_USER_NAME, false));

    sqlx::query("INSERT INTO tracker.purged_users (user_id) VALUES ($1::uuid)")
        .bind(ALICE)
        .execute(&pool)
        .await
        .unwrap();
    for shared in [true, false] {
        assert_refused(f.save(ALICE, &p, "x", shared).await, Status::Forbidden, USER_PURGED);
    }
    assert_refused(f.edit(ALICE, &v, "x", "").await, Status::Forbidden, USER_PURGED);
    assert_eq!(f.names(ALICE, &p).await, ["Team"]);
}

#[tokio::test]
async fn the_shared_cap_holds_under_concurrent_creates_and_shares() {
    let f = fixture().await.patient();
    let pool = pool().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    fill(&pool, &p, None, MAX_SHARED_VIEWS - 1).await;
    let mine = f.save(ALICE, &p, "mine", false).await.unwrap();

    // A shared create waits for another holding the project row, then counts what that one wrote.
    let mut other = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM tracker.projects WHERE id = $1::uuid FOR NO KEY UPDATE")
        .bind(&p)
        .execute(&mut *other)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO tracker.saved_views (id, project_id, name, query, columns) \
         VALUES (gen_random_uuid(), $1::uuid, 'last', '', '{}')",
    )
    .bind(&p)
    .execute(&mut *other)
    .await
    .unwrap();
    let commit_once_waited = async {
        lock_waiter("tracker.create_saved_view").await;
        other.commit().await.unwrap();
    };
    let (waited, ()) = tokio::join!(f.save(ALICE, &p, "over", true), commit_once_waited);
    assert_refused(waited, Status::Invalid, &shared_cap().msg);
    assert_refused(f.share(ALICE, &mine).await, Status::Invalid, &shared_cap().msg);

    sqlx::query("DELETE FROM tracker.saved_views WHERE name = 'last'")
        .execute(&pool)
        .await
        .unwrap();
    f.authz.grants(BOB, &p, "contributor");
    let (a, b) = tokio::join!(f.save(ALICE, &p, "a", true), f.save(BOB, &p, "b", true));
    let refused: Vec<Error> = [a, b].into_iter().filter_map(Result::err).collect();
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(refused[0].msg, shared_cap().msg);
}

#[tokio::test]
async fn the_private_cap_is_per_user_and_project() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let other = f.create(ALICE, "OTH", false).await.unwrap().id;
    f.authz.grants(BOB, &p, VIEWER_ROLE);
    fill(&pool, &p, Some(ALICE), MAX_PRIVATE_VIEWS - 1).await;
    let (a, b) = tokio::join!(f.save(ALICE, &p, "a", false), f.save(ALICE, &p, "b", false));
    let refused: Vec<Error> = [a, b].into_iter().filter_map(Result::err).collect();
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(refused[0].msg, private_cap().msg);
    f.save(ALICE, &p, "shared", true)
        .await
        .expect("shared views have their own cap");
    f.save(ALICE, &other, "x", false).await.expect("another project's cap");
    f.save(BOB, &p, "x", false).await.expect("another user's cap");
}

#[tokio::test]
async fn a_malformed_view_is_invalid_naming_the_field() {
    let f = fixture().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    let v = f.save(ALICE, &p, "Open", false).await.unwrap();
    let state = format!("state: one of {}", trackerapi::STATES.join(", "));
    let column = format!("columns: no column colour; each one of {}", SUMMARY_FIELDS.join(", "));
    let many = format!("columns: at most {MAX_VIEW_COLUMNS}");
    let cases: Vec<(&str, &str, Vec<&str>, &str)> = vec![
        ("", "", vec![], "name: 1 to 64 bytes"),
        ("a\nb", "", vec![], CONTROL_IN_NAME),
        ("x", "state:bogus", vec![], &state),
        ("x", "sort:new sort:new", vec![], crate::query::TWO_SORTS),
        ("x", "a\0b", vec![], NUL_IN_QUERY),
        ("x", "", vec!["state", "colour"], &column),
        ("x", "", vec!["state"; MAX_VIEW_COLUMNS + 1], &many),
    ];
    for (name, query, columns, msg) in cases {
        let columns: Vec<String> = columns.into_iter().map(String::from).collect();
        // An unknown project: the refusal comes before any I/O.
        let create = f.projects.create_view(
            who(ALICE),
            "NOPE".into(),
            name.into(),
            query.into(),
            columns.clone(),
            true,
        );
        assert_refused(create.await, Status::Invalid, msg);
        let edit = f.projects.edit_view(
            who(ALICE),
            "NOPE".into(),
            v.id.clone(),
            1,
            name.into(),
            query.into(),
            columns,
        );
        assert_refused(edit.await, Status::Invalid, msg);
    }
    for (id, version, msg) in [("not-a-uuid", 1, MALFORMED_VIEW), (v.id.as_str(), 0, NO_VERSION)] {
        let bad = SavedView {
            id: id.into(),
            project: "NOPE".into(),
            version,
            ..v.clone()
        };
        assert_refused(f.edit(ALICE, &bad, "x", "").await, Status::Invalid, msg);
        assert_refused(f.drop_view(ALICE, &bad).await, Status::Invalid, msg);
        assert_refused(f.share(ALICE, &bad).await, Status::Invalid, msg);
    }
}
