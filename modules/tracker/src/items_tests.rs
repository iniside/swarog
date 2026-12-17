//! The item ops against the local Postgres, the in-memory authz and the in-memory directory.

use opsapi::Status;
use sqlx::PgPool;
use trackerapi::{Items, User, CONTRIBUTOR_ROLE, CREATE_PROJECT, READ, STATE_OPEN, VIEWER_ROLE, WRITE};

use crate::items::{AGENTS_UNAVAILABLE, AGENT_FOR_OWNER, MAY_NOT_WRITE, UNKNOWN_ITEM};
use crate::service::{REGISTRATION_PENDING, UNKNOWN_PROJECT, USER_PURGED};
use crate::test_support::{assert_refused, fixture, new_item, who, Fixture, AGENT, ALICE, BOB, CAROL};

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

async fn plant_tombstone(pool: &PgPool, user: &str) {
    sqlx::query("INSERT INTO tracker.purged_users (user_id) VALUES ($1::uuid)")
        .bind(user)
        .execute(pool)
        .await
        .unwrap();
}

/// `(reason, version)` of every history row of the item, oldest first.
async fn history(pool: &PgPool, item_id: &str) -> Vec<(String, i64)> {
    sqlx::query_as("SELECT reason, version FROM tracker.item_history WHERE item_id = $1::uuid ORDER BY version")
        .bind(item_id)
        .fetch_all(pool)
        .await
        .unwrap()
}

/// A granted project of ALICE keyed `key` in which BOB contributes; its id.
async fn project(f: &Fixture, key: &str) -> String {
    let id = f.create(ALICE, key, false).await.unwrap().id;
    f.authz.grants(BOB, &id, CONTRIBUTOR_ROLE);
    id
}

async fn get(f: &Fixture, user: &str, key: &str) -> Result<trackerapi::Item, opsapi::Error> {
    let items: &dyn Items = &f.projects;
    items.get_item(who(user), key.into()).await.map(|detail| detail.item)
}

/// The vocabulary tables; one archived `test-archived` row each is planted and removed.
const ARCHIVED_ROWS: [(&str, &str); 3] = [
    (
        "INSERT INTO tracker.types (name, position, archived) VALUES ('test-archived', 99, true) ON CONFLICT (name) DO NOTHING",
        "DELETE FROM tracker.types WHERE name = 'test-archived'",
    ),
    (
        "INSERT INTO tracker.priorities (name, position, archived) VALUES ('test-archived', 99, true) ON CONFLICT (name) DO NOTHING",
        "DELETE FROM tracker.priorities WHERE name = 'test-archived'",
    ),
    (
        "INSERT INTO tracker.flags (name, position, archived) VALUES ('test-archived', 99, true) ON CONFLICT (name) DO NOTHING",
        "DELETE FROM tracker.flags WHERE name = 'test-archived'",
    ),
];

#[tokio::test]
async fn numbering_is_gapless_and_per_project_and_writes_history_row_one() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f, "SWG").await;
    let oth = project(&f, "OTH").await;
    let first = f.create_item(ALICE, new_item(&swg, "first")).await.unwrap();
    let mut refused = new_item(&swg, "refused");
    refused.item_type = "no-such-type".into();
    assert_eq!(f.create_item(ALICE, refused).await.unwrap_err().status, Status::Invalid);
    let second = f.create_item(BOB, new_item(&swg, "second")).await.unwrap();
    let other = f.create_item(ALICE, new_item(&oth, "other")).await.unwrap();
    assert_eq!(
        (first.key.as_str(), second.key.as_str(), other.key.as_str()),
        ("SWG-1", "SWG-2", "OTH-1")
    );

    assert_eq!(
        (first.state.as_str(), first.version, first.item_type.as_str()),
        (STATE_OPEN, 1, "bug")
    );
    assert_eq!(get(&f, ALICE, "SWG-1").await.unwrap(), first);
    assert_eq!(get(&f, ALICE, "SWG-2").await.unwrap(), second);
    assert_eq!(history(&pool, &first.id).await, [("create".to_string(), 1)]);
}

#[tokio::test]
async fn an_unknown_or_archived_type_priority_or_flag_is_refused_naming_the_live_ones() {
    let f = fixture().await;
    let pool = pool().await;
    for (insert, _) in ARCHIVED_ROWS {
        sqlx::query(insert).execute(&pool).await.unwrap();
    }
    let swg = project(&f, "SWG").await;
    for name in ["no-such", "test-archived"] {
        let mut new = new_item(&swg, "t");
        new.item_type = name.into();
        let err = f.create_item(ALICE, new).await.unwrap_err();
        assert_eq!(err.status, Status::Invalid);
        assert!(
            err.msg.starts_with("item_type: not one of ") && err.msg.contains("bug"),
            "{}",
            err.msg
        );
        assert!(!err.msg.contains("test-archived"), "{}", err.msg);

        let mut new = new_item(&swg, "t");
        new.priority = name.into();
        let err = f.create_item(ALICE, new).await.unwrap_err();
        assert_eq!(err.status, Status::Invalid);
        assert!(
            err.msg.starts_with("priority: not one of ") && err.msg.contains("next"),
            "{}",
            err.msg
        );
        assert!(!err.msg.contains("test-archived"), "{}", err.msg);

        let mut new = new_item(&swg, "t");
        new.flags = vec!["security".into(), name.into()];
        let err = f.create_item(ALICE, new).await.unwrap_err();
        assert_eq!(err.status, Status::Invalid);
        assert!(
            err.msg.starts_with("flags: each one of ") && err.msg.contains("security"),
            "{}",
            err.msg
        );
        assert!(!err.msg.contains("test-archived"), "{}", err.msg);
    }
    let mut new = new_item(&swg, "t");
    new.flags = vec!["security".into(), "security".into()];
    assert_refused(
        f.create_item(ALICE, new).await,
        Status::Invalid,
        crate::items::REPEATED_FLAG,
    );

    let mut new = new_item(&swg, "live");
    new.priority = "now".into();
    new.flags = vec!["unconfirmed".into(), "security".into()];
    let item = f.create_item(ALICE, new).await.unwrap();
    assert_eq!((item.key.as_str(), item.priority.as_str()), ("SWG-1", "now"));
    assert_eq!(item.flags, ["security", "unconfirmed"]);
    for (_, delete) in ARCHIVED_ROWS {
        sqlx::query(delete).execute(&pool).await.unwrap();
    }
}

#[tokio::test]
async fn an_archived_area_or_one_of_another_project_is_refused() {
    let f = fixture().await;
    let swg = project(&f, "SWG").await;
    let oth = project(&f, "OTH").await;
    let old = f
        .projects
        .add_area(who(ALICE), swg.clone(), "old".into())
        .await
        .unwrap();
    let api = f
        .projects
        .add_area(who(ALICE), swg.clone(), "api".into())
        .await
        .unwrap();
    let foreign = f
        .projects
        .add_area(who(ALICE), oth.clone(), "core".into())
        .await
        .unwrap();
    f.projects
        .archive_area(who(ALICE), swg.clone(), old.id.clone())
        .await
        .unwrap();
    let live = format!("{} (api)", api.id);

    let mut new = new_item(&swg, "t");
    new.area = old.id.clone();
    assert_refused(
        f.create_item(ALICE, new).await,
        Status::Invalid,
        &format!("area: archived; one of {live}"),
    );
    let mut new = new_item(&swg, "t");
    new.area = foreign.id.clone();
    assert_refused(
        f.create_item(ALICE, new).await,
        Status::Invalid,
        &format!("area: not one of {live}"),
    );
    let mut new = new_item(&swg, "t");
    new.area = "not-an-area".into();
    assert_refused(
        f.create_item(ALICE, new).await,
        Status::Invalid,
        crate::items::MALFORMED_AREA,
    );

    let mut new = new_item(&swg, "t");
    new.area = api.id.clone();
    let item = f.create_item(ALICE, new).await.unwrap();
    assert_eq!((item.key.as_str(), item.area.as_str()), ("SWG-1", api.id.as_str()));
}

#[tokio::test]
async fn the_owner_defaults_to_on_behalf_of_and_else_to_the_caller() {
    let f = fixture().await;
    let swg = project(&f, "SWG").await;
    f.authz.grants(CAROL, &swg, CONTRIBUTOR_ROLE);
    let mine = f.create_item(BOB, new_item(&swg, "mine")).await.unwrap();
    assert_eq!(
        (
            mine.owner.as_str(),
            mine.created_by.as_str(),
            mine.on_behalf_of.as_str()
        ),
        ("Bob#0002", "Bob#0002", "")
    );

    let mut new = new_item(&swg, "for carol");
    new.on_behalf_of = "Carol#0003".into();
    new.model = "a-model".into();
    let theirs = f.create_item(BOB, new).await.unwrap();
    assert_eq!(
        (theirs.owner.as_str(), theirs.created_by.as_str()),
        ("Carol#0003", "Bob#0002")
    );
    assert_eq!(
        (theirs.on_behalf_of.as_str(), theirs.model.as_str()),
        ("Carol#0003", "a-model")
    );
    assert_eq!(get(&f, ALICE, &mine.key).await.unwrap(), mine);
    assert_eq!(get(&f, ALICE, &theirs.key).await.unwrap(), theirs);

    let mut new = new_item(&swg, "named");
    new.on_behalf_of = "Carol#0003".into();
    new.owner = "Alice#0001".into();
    new.delegate = "Bob#0002".into();
    let named = f.create_item(BOB, new).await.unwrap();
    assert_eq!(
        (named.owner.as_str(), named.delegate.as_str()),
        ("Alice#0001", "Bob#0002")
    );
    assert_eq!(get(&f, ALICE, &named.key).await.unwrap(), named);
}

#[tokio::test]
async fn a_named_user_without_a_role_or_handle_is_refused() {
    let f = fixture().await;
    let swg = project(&f, "SWG").await;
    let mut new = new_item(&swg, "t");
    new.on_behalf_of = "Carol#0003".into();
    assert_refused(
        f.create_item(BOB, new).await,
        Status::Invalid,
        "on_behalf_of: holds no role on the project",
    );
    let mut new = new_item(&swg, "t");
    new.owner = "Nobody#9999".into();
    assert_refused(
        f.create_item(BOB, new).await,
        Status::Invalid,
        "owner: no user has the handle",
    );
    let mut new = new_item(&swg, "t");
    new.delegate = "Carol#0003".into();
    assert_refused(
        f.create_item(BOB, new).await,
        Status::Invalid,
        "delegate: holds no role on the project",
    );
    f.authz.holds_globally(CAROL, &[READ, WRITE]);
    for field in ["on_behalf_of", "owner", "delegate"] {
        let mut new = new_item(&swg, "t");
        match field {
            "on_behalf_of" => new.on_behalf_of = "Carol#0003".into(),
            "owner" => new.owner = "Carol#0003".into(),
            _ => new.delegate = "Carol#0003".into(),
        }
        let msg = format!("{field}: holds no role on the project");
        assert_refused(f.create_item(BOB, new).await, Status::Invalid, &msg);
    }
    assert_eq!(f.create_item(BOB, new_item(&swg, "t")).await.unwrap().key, "SWG-1");
}

#[tokio::test]
async fn a_purged_owner_is_invalid_and_a_purged_caller_forbidden() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f, "SWG").await;
    f.authz.grants(CAROL, &swg, CONTRIBUTOR_ROLE);
    plant_tombstone(&pool, BOB).await;
    let mut new = new_item(&swg, "t");
    new.owner = "Bob#0002".into();
    assert_refused(
        f.create_item(ALICE, new).await,
        Status::Invalid,
        "owner: the user is deleted",
    );
    let mut new = new_item(&swg, "t");
    new.on_behalf_of = "Bob#0002".into();
    assert_refused(
        f.create_item(CAROL, new).await,
        Status::Invalid,
        "on_behalf_of: the user is deleted",
    );
    let mut new = new_item(&swg, "t");
    new.delegate = "Bob#0002".into();
    assert_refused(
        f.create_item(ALICE, new).await,
        Status::Invalid,
        "delegate: the user is deleted",
    );
    assert_refused(
        f.create_item(BOB, new_item(&swg, "t")).await,
        Status::Forbidden,
        USER_PURGED,
    );
    assert_eq!(f.create_item(ALICE, new_item(&swg, "t")).await.unwrap().key, "SWG-1");
}

#[tokio::test]
async fn a_purged_caller_is_forbidden_whoever_else_named_is_purged() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f, "SWG").await;
    f.authz.grants(CAROL, &swg, CONTRIBUTOR_ROLE);
    plant_tombstone(&pool, BOB).await;
    plant_tombstone(&pool, CAROL).await;
    for (caller, named) in [(BOB, "Carol#0003"), (CAROL, "Bob#0002")] {
        for field in ["on_behalf_of", "owner", "delegate"] {
            let mut new = new_item(&swg, "t");
            match field {
                "on_behalf_of" => new.on_behalf_of = named.into(),
                "owner" => new.owner = named.into(),
                _ => new.delegate = named.into(),
            }
            assert_refused(f.create_item(caller, new).await, Status::Forbidden, USER_PURGED);
        }
    }
    assert_eq!(f.create_item(ALICE, new_item(&swg, "t")).await.unwrap().key, "SWG-1");
}

#[tokio::test]
async fn a_viewer_may_not_create_and_a_pending_project_takes_no_items() {
    let f = fixture().await;
    let swg = project(&f, "SWG").await;
    f.authz.grants(CAROL, &swg, VIEWER_ROLE);
    assert_refused(
        f.create_item(CAROL, new_item(&swg, "t")).await,
        Status::Forbidden,
        MAY_NOT_WRITE,
    );

    let pending = f.pending("PEND", false).await;
    f.authz.holds_globally(ALICE, &[CREATE_PROJECT, READ, WRITE]);
    assert_refused(
        f.create_item(ALICE, new_item(&pending.id, "t")).await,
        Status::Unavailable,
        REGISTRATION_PENDING,
    );
    assert_refused(
        f.create_item(CAROL, new_item(&pending.id, "t")).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
}

#[tokio::test]
async fn an_item_of_an_unreadable_project_or_a_malformed_key_is_not_found() {
    let f = fixture().await;
    let swg = project(&f, "SWG").await;
    let item = f.create_item(ALICE, new_item(&swg, "t")).await.unwrap();
    assert_refused(get(&f, CAROL, &item.key).await, Status::NotFound, UNKNOWN_ITEM);
    for key in [
        "SWG-2", "SWG-0", "SWG-01", "SWG-01x", "SWG-", "swg-1", "SWG1", "S-1", "OTH-1", "",
    ] {
        assert_refused(get(&f, ALICE, key).await, Status::NotFound, UNKNOWN_ITEM);
    }
    f.projects
        .set_visibility(who(ALICE), swg.clone(), true, false)
        .await
        .unwrap();
    assert_eq!(get(&f, CAROL, &item.key).await.unwrap(), item);
}

#[tokio::test]
async fn deleting_a_project_deletes_its_items_in_areas() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f, "SWG").await;
    let core = f
        .projects
        .add_area(who(ALICE), swg.clone(), "core".into())
        .await
        .unwrap();
    let mut new = new_item(&swg, "t");
    new.area = core.id.clone();
    let item = f.create_item(ALICE, new).await.unwrap();
    f.projects.delete(who(ALICE), swg.clone(), "SWG".into()).await.unwrap();
    assert_eq!(f.row("SWG").await, None);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM tracker.items WHERE id = $1::uuid")
        .bind(&item.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
    assert!(history(&pool, &item.id).await.is_empty());
}

#[tokio::test]
async fn an_agent_creates_on_behalf_of_its_owner_only() {
    let f = fixture().await;
    let swg = project(&f, "SWG").await;
    f.authz.grants(CAROL, &swg, CONTRIBUTOR_ROLE);
    f.authz.grants(AGENT, &swg, CONTRIBUTOR_ROLE);
    f.agents.owns(BOB, AGENT);
    let unnamed = f.create_item(AGENT, distinct(&swg, "unnamed")).await.unwrap();
    let shown = (
        unnamed.on_behalf_of.as_str(),
        unnamed.owner.as_str(),
        unnamed.created_by.as_str(),
    );
    assert_eq!(shown, ("Bob#0002", "Bob#0002", "Agent#0004"));
    let mut new = distinct(&swg, "named");
    new.on_behalf_of = "Bob#0002".into();
    assert_eq!(f.create_item(AGENT, new).await.unwrap().on_behalf_of, "Bob#0002");
    for other in ["Carol#0003", "Agent#0004", "Nobody#9999"] {
        let mut new = distinct(&swg, "other");
        new.on_behalf_of = other.into();
        assert_refused(
            f.create_item(AGENT, new).await,
            Status::Invalid,
            &format!("on_behalf_of: {AGENT_FOR_OWNER}"),
        );
    }
    // owner and delegate are not on_behalf_of: an agent names any member there.
    let mut new = distinct(&swg, "for carol");
    new.owner = "Carol#0003".into();
    new.delegate = "Carol#0003".into();
    let item = f.create_item(AGENT, new).await.unwrap();
    assert_eq!(
        (item.owner.as_str(), item.delegate.as_str(), item.on_behalf_of.as_str()),
        ("Carol#0003", "Carol#0003", "Bob#0002")
    );
    // A human caller is unchanged.
    let mut new = distinct(&swg, "human");
    new.on_behalf_of = "Carol#0003".into();
    assert_eq!(f.create_item(BOB, new).await.unwrap().on_behalf_of, "Carol#0003");
}

#[tokio::test]
async fn an_agents_owner_needs_a_role_and_a_failed_agent_lookup_is_unavailable() {
    let f = fixture().await;
    let swg = project(&f, "SWG").await;
    f.authz.grants(AGENT, &swg, CONTRIBUTOR_ROLE);
    f.agents.owns(CAROL, AGENT);
    assert_refused(
        f.create_item(AGENT, distinct(&swg, "t")).await,
        Status::Invalid,
        "on_behalf_of: holds no role on the project",
    );
    f.agents.go_down();
    assert_refused(
        f.create_item(AGENT, distinct(&swg, "t")).await,
        Status::Unavailable,
        AGENTS_UNAVAILABLE,
    );
    // Never read as a human caller: a human's create fails closed too.
    assert_refused(
        f.create_item(BOB, distinct(&swg, "t")).await,
        Status::Unavailable,
        AGENTS_UNAVAILABLE,
    );
}

/// [`new_item`] that skips the duplicate check.
fn distinct(project: &str, title: &str) -> crate::items::CreateItem {
    let mut new = new_item(project, title);
    new.distinct_because = "a test item".into();
    new
}
