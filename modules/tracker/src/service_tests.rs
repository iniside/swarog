//! The project ops against the local Postgres and an in-memory authz double.

use authzapi::Actions;
use opsapi::{Error, Status};
use trackerapi::{User, ADMIN, CREATE_PROJECT, READ, VIEWER_ROLE};

use crate::service::{
    readable, CONFIRM_MISMATCH, KIND_NOT_DECLARED, MALFORMED_CURSOR, MAY_NOT_ADMINISTER, MAY_NOT_CREATE,
    NEGATIVE_LIMIT, REGISTRATION_PENDING, UNKNOWN_PROJECT, VISIBILITY_CHANGED, VISIBILITY_UNCHANGED,
};
use crate::store::ProjectRow;
use crate::test_support::{assert_refused, fixture, who, ALICE, BOB, CAROL, PROJECT_ACTIONS};

#[tokio::test]
async fn create_grants_the_creator_and_marks_the_row() {
    let f = fixture().await;
    let created = f.create(ALICE, "SWG", false).await.unwrap();
    assert_eq!((created.key.as_str(), created.public), ("SWG", false));
    assert_eq!(created.actions, PROJECT_ACTIONS);
    assert!(f.row("SWG").await.unwrap().granted);
    assert!(f.authz.held_on(ALICE, &created.id).is_some());
    assert_eq!(f.projects.get(who(ALICE), created.id.clone()).await.unwrap(), created);
}

#[tokio::test]
async fn create_without_create_project_is_forbidden_and_writes_nothing() {
    let f = fixture().await;
    f.authz.holds_globally(BOB, &[READ, ADMIN]);
    assert_refused(f.create(BOB, "SWG", false).await, Status::Forbidden, MAY_NOT_CREATE);
    assert!(f.row("SWG").await.is_none());
}

#[tokio::test]
async fn a_duplicate_key_is_invalid_naming_the_key() {
    let f = fixture().await;
    f.create(ALICE, "SWG", false).await.unwrap();
    f.authz.holds_globally(BOB, &[CREATE_PROJECT]);
    for user in [ALICE, BOB] {
        let err = f.create(user, "SWG", true).await.unwrap_err();
        assert_eq!(err.status, Status::Invalid);
        assert!(err.msg.contains("SWG"), "{}", err.msg);
    }
}

#[tokio::test]
async fn the_same_callers_repeat_finishes_a_pending_create() {
    let f = fixture().await;
    let pending = f.pending("SWG", false).await;
    let created = f.create(ALICE, "SWG", false).await.unwrap();
    assert_eq!(
        created.id, pending.id,
        "the repeat finishes the row, never a second one"
    );
    assert!(f.row("SWG").await.unwrap().granted);
    assert!(f.authz.held_on(ALICE, &pending.id).is_some());
}

#[tokio::test]
async fn an_unanswered_creator_grant_keeps_the_row_pending() {
    let f = fixture().await;
    f.authz
        .grant_answers
        .lock()
        .unwrap()
        .push(Error::unavailable("authz down"));
    assert_refused(f.create(ALICE, "SWG", true).await, Status::Unavailable, "authz down");
    let row = f
        .row("SWG")
        .await
        .expect("the unanswered grant may have landed, so the row stays");
    assert_eq!(
        (row.granted, row.registered_by.as_str(), row.public),
        (false, ALICE, true)
    );
    assert!(f.authz.held_on(ALICE, &row.id).is_none());
}

#[tokio::test]
async fn the_same_callers_changed_repeat_finishes_a_pending_create_with_its_fields() {
    let f = fixture().await;
    let pending = f.pending("SWG", false).await;
    let created = f
        .projects
        .create(
            who(ALICE),
            "SWG".into(),
            "Swarog".into(),
            "the backend".into(),
            true,
            String::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        created.id, pending.id,
        "the repeat finishes the row, never a second one"
    );
    assert_eq!(
        (created.name.as_str(), created.description.as_str(), created.public),
        ("Swarog", "the backend", true)
    );
    let row = f.row("SWG").await.unwrap();
    assert_eq!(
        (row.id.as_str(), row.name.as_str(), row.granted),
        (pending.id.as_str(), "Swarog", true)
    );
    assert!(f.authz.held_on(ALICE, &pending.id).is_some());
}

#[tokio::test]
async fn another_callers_create_of_a_pending_key_is_unavailable() {
    let f = fixture().await;
    let pending = f.pending("SWG", false).await;
    f.authz.holds_globally(BOB, &[CREATE_PROJECT]);
    assert_refused(
        f.create(BOB, "SWG", false).await,
        Status::Unavailable,
        REGISTRATION_PENDING,
    );
    assert_eq!(f.row("SWG").await, Some(pending), "the pending row stays ALICE's");
}

#[tokio::test]
async fn a_refused_creator_grant_deletes_the_pending_row() {
    let f = fixture().await;
    f.authz
        .grant_answers
        .lock()
        .unwrap()
        .push(Error::not_found(authzapi::UNKNOWN_USER));
    assert_refused(
        f.create(ALICE, "SWG", false).await,
        Status::NotFound,
        authzapi::UNKNOWN_USER,
    );
    assert!(f.row("SWG").await.is_none());
}

#[tokio::test]
async fn a_pending_row_is_deleted_by_a_global_admin_and_hidden_from_others() {
    let f = fixture().await;
    let pending = f.pending("SWG", false).await;
    assert_refused(
        f.projects.get(who(ALICE), pending.id.clone()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    let public = f.pending("PUB", true).await;
    assert_refused(
        f.projects.get(who(BOB), public.id).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        f.projects.delete(who(ALICE), pending.id.clone(), "SWG".into()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    f.authz.holds_globally(CAROL, &[READ, ADMIN]);
    assert_refused(
        f.projects.get(who(CAROL), pending.id.clone()).await,
        Status::Unavailable,
        REGISTRATION_PENDING,
    );
    f.projects
        .delete(who(CAROL), pending.id.clone(), "SWG".into())
        .await
        .unwrap();
    assert!(f.row("SWG").await.is_none());
    assert_eq!(*f.authz.dropped.lock().unwrap(), [pending.id.as_str()]);
    // ALICE's repeat now inserts a new project under a new id.
    let created = f.create(ALICE, "SWG", false).await.unwrap();
    assert_ne!(created.id, pending.id);
}

#[tokio::test]
async fn delete_needs_admin_and_the_key_then_drops_the_resource() {
    let f = fixture().await;
    let created = f.create(ALICE, "SWG", false).await.unwrap();
    f.authz.grants(BOB, &created.id, VIEWER_ROLE);
    assert_refused(
        f.projects.delete(who(BOB), created.id.clone(), "SWG".into()).await,
        Status::Forbidden,
        MAY_NOT_ADMINISTER,
    );
    assert_refused(
        f.projects.delete(who(ALICE), created.id.clone(), "SW".into()).await,
        Status::Invalid,
        CONFIRM_MISMATCH,
    );
    assert!(f.row("SWG").await.is_some());
    f.projects
        .delete(who(ALICE), created.id.clone(), "SWG".into())
        .await
        .unwrap();
    assert!(f.row("SWG").await.is_none());
    assert_eq!(*f.authz.dropped.lock().unwrap(), [created.id.as_str()]);
    assert!(f.authz.held_on(ALICE, &created.id).is_none());
}

#[tokio::test]
async fn an_admins_repeat_delete_drops_the_grants_a_failed_drop_left() {
    let f = fixture().await;
    let created = f.create(ALICE, "SWG", false).await.unwrap();
    f.authz
        .drop_answers
        .lock()
        .unwrap()
        .push(Error::unavailable("authz down"));
    assert_refused(
        f.projects.delete(who(ALICE), created.id.clone(), "SWG".into()).await,
        Status::Unavailable,
        "authz down",
    );
    assert!(f.row("SWG").await.is_none());
    assert!(
        f.authz.held_on(ALICE, &created.id).is_some(),
        "the failed drop left the grants"
    );
    f.authz.grants(BOB, &created.id, VIEWER_ROLE);
    assert_refused(
        f.projects.delete(who(BOB), created.id.clone(), "SWG".into()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert!(f.authz.dropped.lock().unwrap().is_empty(), "a non-admin drops nothing");
    f.projects
        .delete(who(ALICE), created.id.clone(), "SWG".into())
        .await
        .unwrap();
    assert_eq!(*f.authz.dropped.lock().unwrap(), [created.id.as_str()]);
    assert!(f.authz.held_on(ALICE, &created.id).is_none());
}

#[tokio::test]
async fn a_private_project_is_not_found_for_a_non_member() {
    let f = fixture().await;
    let created = f.create(ALICE, "SWG", false).await.unwrap();
    let id = created.id.clone();
    assert_refused(
        f.projects.get(who(BOB), id.clone()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        f.projects.delete(who(BOB), id.clone(), "SWG".into()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        f.projects.set_visibility(who(BOB), id.clone(), true, false).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    let missing = "00000000-0000-4000-8000-000000000999".to_string();
    assert_refused(
        f.projects.get(who(BOB), missing).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        f.projects.get(who(BOB), "not-a-uuid".into()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
}

#[tokio::test]
async fn a_public_project_is_read_by_anyone_and_administered_by_its_admins_only() {
    let f = fixture().await;
    let created = f.create(ALICE, "SWG", true).await.unwrap();
    let seen = f.projects.get(who(BOB), created.id.clone()).await.unwrap();
    assert!(seen.public);
    assert!(seen.actions.is_empty(), "visibility grants no action");
    assert_refused(
        f.projects
            .set_visibility(who(BOB), created.id.clone(), false, true)
            .await,
        Status::Forbidden,
        MAY_NOT_ADMINISTER,
    );
}

#[tokio::test]
async fn set_visibility_needs_admin_and_refuses_a_stale_form() {
    let f = fixture().await;
    let created = f.create(ALICE, "SWG", false).await.unwrap();
    let id = created.id.clone();
    f.authz.grants(BOB, &id, VIEWER_ROLE);
    assert_refused(
        f.projects.set_visibility(who(BOB), id.clone(), true, false).await,
        Status::Forbidden,
        MAY_NOT_ADMINISTER,
    );
    assert_refused(
        f.projects.set_visibility(who(ALICE), id.clone(), true, true).await,
        Status::Invalid,
        VISIBILITY_UNCHANGED,
    );
    assert_refused(
        f.projects.set_visibility(who(ALICE), id.clone(), false, true).await,
        Status::Conflict,
        VISIBILITY_CHANGED,
    );
    assert!(!f.row("SWG").await.unwrap().public);
    f.projects
        .set_visibility(who(ALICE), id.clone(), true, false)
        .await
        .unwrap();
    assert!(f.row("SWG").await.unwrap().public);
}

#[tokio::test]
async fn an_unreachable_authz_or_an_undeclared_kind_allows_nothing() {
    let f = fixture().await;
    let created = f.create(ALICE, "SWG", true).await.unwrap();
    for (e, msg) in [
        (Error::unavailable("authz down"), "authz down"),
        (Error::not_found(authzapi::UNKNOWN_KIND), KIND_NOT_DECLARED),
    ] {
        *f.authz.down.lock().unwrap() = Some(e);
        assert_refused(f.create(ALICE, "OTHER", false).await, Status::Unavailable, msg);
        assert_refused(
            f.projects.get(who(BOB), created.id.clone()).await,
            Status::Unavailable,
            msg,
        );
        assert_refused(
            f.projects.list(who(BOB), String::new(), 0).await,
            Status::Unavailable,
            msg,
        );
    }
    assert!(f.row("OTHER").await.is_none());
}

#[tokio::test]
async fn list_pages_the_readable_granted_projects_by_key() {
    let f = fixture().await;
    f.authz.holds_globally(BOB, &[CREATE_PROJECT]);
    let mine_a = f.create(ALICE, "AAA", false).await.unwrap();
    let mine_c = f.create(ALICE, "CCC", false).await.unwrap();
    f.create(BOB, "BBB", false).await.unwrap();
    let public = f.create(BOB, "DDD", true).await.unwrap();
    f.pending("EEE", true).await;
    f.authz.grants(CAROL, &mine_c.id, VIEWER_ROLE);

    let mut seen = Vec::new();
    let mut cursor = String::new();
    loop {
        let page = f.projects.list(who(ALICE), cursor, 1).await.unwrap();
        assert!(page.projects.len() <= 1);
        seen.extend(page.projects.iter().map(|p| p.key.clone()));
        if page.next.is_empty() {
            break;
        }
        cursor = page.next;
    }
    assert_eq!(seen, ["AAA", "CCC", "DDD"]);

    let carol = f.projects.list(who(CAROL), String::new(), 0).await.unwrap();
    let keys: Vec<&str> = carol.projects.iter().map(|p| p.key.as_str()).collect();
    assert_eq!(
        keys,
        ["CCC", "DDD"],
        "every read grant, past the first authz page, and the public one"
    );
    assert_eq!(carol.projects[0].actions, ["read"]);
    assert!(carol.next.is_empty());

    f.authz.holds_globally(CAROL, &[READ]);
    let all = f.projects.list(who(CAROL), String::new(), 0).await.unwrap();
    let keys: Vec<&str> = all.projects.iter().map(|p| p.key.as_str()).collect();
    assert_eq!(
        keys,
        ["AAA", "BBB", "CCC", "DDD"],
        "a global reader reads every granted project"
    );
    assert_eq!((mine_a.public, public.public), (false, true));
}

#[tokio::test]
async fn list_refuses_a_negative_limit_and_a_malformed_cursor() {
    let f = fixture().await;
    assert_refused(
        f.projects.list(who(ALICE), String::new(), -1).await,
        Status::Invalid,
        NEGATIVE_LIMIT,
    );
    for cursor in ["swg", "A", &"A".repeat(300)] {
        assert_refused(
            f.projects.list(who(ALICE), cursor.to_string(), 0).await,
            Status::Invalid,
            MALFORMED_CURSOR,
        );
    }
}

/// `tracker.project_readable` answers as `service::readable` for every combination of granted,
/// public and read held globally or on the project.
#[tokio::test]
async fn the_sql_readability_rule_agrees_with_the_rust_one() {
    let _f = fixture().await;
    let pool = testdb::test_pool().await.expect("live Postgres required");
    let id = "00000000-0000-4000-8000-000000000001";
    let read = || vec![READ.to_string()];
    for bits in 0..16u8 {
        let (granted, public, global, on_it) = (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0, bits & 8 != 0);
        let row = ProjectRow {
            id: id.into(),
            key: "SWG".into(),
            name: "SWG".into(),
            description: String::new(),
            public,
            registered_by: ALICE.into(),
            granted,
            repository: String::new(),
        };
        let held = Actions {
            global: if global { read() } else { Vec::new() },
            resource: if on_it { read() } else { Vec::new() },
        };
        let held_on: Vec<String> = if on_it { vec![id.into()] } else { Vec::new() };
        let sql: bool = sqlx::query_scalar("SELECT tracker.project_readable($1, $2, $3::uuid, $4, $5::text[]::uuid[])")
            .bind(granted)
            .bind(public)
            .bind(id)
            .bind(global)
            .bind(&held_on)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(
            sql,
            readable(&row, &held),
            "granted {granted} public {public} global {global} on it {on_it}"
        );
    }
}

#[tokio::test]
async fn projects_accept_key_or_uuid_and_project_by_repository_checks_format_and_visibility() {
    let f = fixture().await;
    let swg = f.create(ALICE, "SWG", false).await.unwrap();
    let pub_proj = f.create(ALICE, "PUB", true).await.unwrap();
    let pending = f.pending("PND", false).await;

    // Lookup by key and by UUID across User ops.
    assert_eq!(f.projects.get(who(ALICE), "SWG".into()).await.unwrap(), swg);
    assert_eq!(f.projects.get(who(ALICE), swg.id.clone()).await.unwrap(), swg);
    assert_refused(
        f.projects.get(who(BOB), "SWG".into()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        f.projects.get(who(BOB), "NOPE".into()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        f.projects.get(who(BOB), "not-a-key".into()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_eq!(f.projects.public_project("PUB".into()).await.unwrap().id, pub_proj.id);
    assert_refused(
        f.projects.public_project("SWG".into()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        f.projects.public_project("PND".into()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );

    f.projects
        .set_visibility(who(ALICE), "SWG".into(), true, false)
        .await
        .unwrap();
    assert!(f.projects.get(who(BOB), "SWG".into()).await.unwrap().public);
    f.projects
        .set_visibility(who(ALICE), "SWG".into(), false, true)
        .await
        .unwrap();

    // project_by_repository: pre-I/O format refusal even with authz down.
    *f.authz.down.lock().unwrap() = Some(Error::unavailable("authz down"));
    for bad in [
        "",
        "abc",
        &"a".repeat(31),
        &"a".repeat(33),
        &"A".repeat(32),
        &"g".repeat(32),
    ] {
        let err = f
            .projects
            .project_by_repository(who(BOB), bad.into())
            .await
            .unwrap_err();
        assert_eq!(err.status, Status::Invalid, "{bad:?}");
    }
    *f.authz.down.lock().unwrap() = None;

    let repo_priv = "0123456789abcdef0123456789abcdef";
    let repo_pub = "fedcba9876543210fedcba9876543210";
    let repo_unlinked = "11111111111111111111111111111111";
    f.authz.holds_lore_on(ALICE, repo_priv, &[lorehubapi::OWNER_ACTION]);
    f.authz.holds_lore_on(ALICE, repo_pub, &[lorehubapi::OWNER_ACTION]);
    f.projects
        .set_repository(who(ALICE), "SWG".into(), repo_priv.into(), String::new())
        .await
        .unwrap();
    f.projects
        .set_repository(who(ALICE), "PUB".into(), repo_pub.into(), String::new())
        .await
        .unwrap();

    let found_priv = f
        .projects
        .project_by_repository(who(ALICE), repo_priv.into())
        .await
        .unwrap();
    assert_eq!(
        (found_priv.key.as_str(), found_priv.repository.as_str()),
        ("SWG", repo_priv)
    );
    assert_refused(
        f.projects.project_by_repository(who(BOB), repo_priv.into()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_eq!(
        f.projects
            .project_by_repository(who(BOB), repo_pub.into())
            .await
            .unwrap()
            .key,
        "PUB"
    );
    assert_refused(
        f.projects.project_by_repository(who(ALICE), repo_unlinked.into()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    let _ = pending;
}
