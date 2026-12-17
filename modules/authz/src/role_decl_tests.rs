use super::*;
use authzapi::{RoleDecl, RoleInfo, MAX_ROLE_DECLS};

fn decl(name: &str, actions: &[&str]) -> RoleDecl {
    RoleDecl {
        name: name.into(),
        actions: strings(actions),
    }
}

fn info(name: &str, actions: &[&str]) -> RoleInfo {
    RoleInfo {
        name: name.into(),
        actions: strings(actions),
    }
}

async fn role_count(pool: &PgPool, kind: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM authz.roles WHERE kind = $1")
        .bind(kind)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn declare_roles_adds_missing_roles_and_leaves_existing_ones() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool, Some(&[])).await;
    let kind = unique_kind(&pool, "roles").await;
    declare(&svc, &kind, &["presign", "read", "write"]).await;

    let first = vec![
        decl("viewer", &["read", "presign"]),
        decl("developer", &["read", "presign", "write"]),
    ];
    svc.declare_roles(kind.clone(), OWNER.into(), first).await.unwrap();
    assert_eq!(
        role_state(&pool, &kind, "viewer").await,
        Some((strings(&["presign", "read"]), false, 1))
    );
    assert_eq!(
        role_state(&pool, &kind, "developer").await,
        Some((strings(&["presign", "read", "write"]), false, 1))
    );

    let edited = svc.update_role(&kind, "viewer", strings(&["read"]), 1).await.unwrap();
    let again = vec![
        decl("viewer", &["read", "presign"]),
        decl("developer", &["read", "presign", "write"]),
        decl("lead", &["read", "write"]),
    ];
    svc.declare_roles(kind.clone(), OWNER.into(), again.clone())
        .await
        .unwrap();
    assert_eq!(
        role_state(&pool, &kind, "viewer").await,
        Some((strings(&["read"]), false, edited))
    );
    assert_eq!(
        role_state(&pool, &kind, "lead").await,
        Some((strings(&["read", "write"]), false, 1))
    );
    svc.declare_roles(kind.clone(), OWNER.into(), again).await.unwrap();
    assert_eq!(
        role_count(&pool, &kind).await,
        4,
        "creator and the three declared roles"
    );
    cleanup(&pool, &[&kind], &[]).await;
}

#[tokio::test]
async fn declare_roles_refuses_another_owner_and_unknown_actions() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool, Some(&[])).await;
    let kind = unique_kind(&pool, "roles-refused").await;
    declare(&svc, &kind, &["read", "write"]).await;

    let r = svc
        .declare_roles(kind.clone(), "owner-b".into(), vec![decl("viewer", &["read"])])
        .await;
    expect_err(r, Status::Conflict, KIND_OWNED_ELSEWHERE);
    let mixed = vec![decl("viewer", &["read"]), decl("lead", &["push"])];
    let r = svc.declare_roles(kind.clone(), OWNER.into(), mixed).await;
    expect_err(r, Status::Invalid, UNKNOWN_ACTION);
    let undeclared = unique_kind(&pool, "roles-none").await;
    let r = svc
        .declare_roles(undeclared, OWNER.into(), vec![decl("viewer", &["read"])])
        .await;
    expect_err(r, Status::NotFound, UNKNOWN_KIND);
    assert_eq!(role_count(&pool, &kind).await, 1, "only the creator role");

    // An existing role's declared actions are checked against the catalog too, though they are not stored.
    svc.declare_roles(kind.clone(), OWNER.into(), vec![decl("viewer", &["read"])])
        .await
        .unwrap();
    let r = svc
        .declare_roles(kind.clone(), OWNER.into(), vec![decl("viewer", &["push"])])
        .await;
    expect_err(r, Status::Invalid, UNKNOWN_ACTION);
    assert_eq!(
        role_state(&pool, &kind, "viewer").await,
        Some((strings(&["read"]), false, 1))
    );

    expect_invalid(
        svc.declare_roles(kind.clone(), OWNER.into(), vec![decl("Viewer", &["read"])])
            .await,
    );
    expect_invalid(
        svc.declare_roles(kind.clone(), OWNER.into(), vec![decl("viewer", &["read", "read"])])
            .await,
    );
    let twice = vec![decl("viewer", &["read"]), decl("viewer", &["write"])];
    expect_invalid(svc.declare_roles(kind.clone(), OWNER.into(), twice).await);
    let too_many: Vec<RoleDecl> = (0..=MAX_ROLE_DECLS)
        .map(|i| decl(&format!("r{i}"), &["read"]))
        .collect();
    expect_invalid(svc.declare_roles(kind.clone(), OWNER.into(), too_many).await);
    let most: Vec<RoleDecl> = (0..MAX_ROLE_DECLS).map(|i| decl(&format!("r{i}"), &["read"])).collect();
    svc.declare_roles(kind.clone(), OWNER.into(), most).await.unwrap();
    assert_eq!(
        role_count(&pool, &kind).await,
        2 + MAX_ROLE_DECLS as i64,
        "creator, viewer and the declared roles"
    );
    cleanup(&pool, &[&kind], &[]).await;
}

#[tokio::test]
async fn roles_filters_by_the_current_catalog() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool, Some(&[])).await;
    let kind = unique_kind(&pool, "roles-list").await;
    declare(&svc, &kind, &["read", "write"]).await;
    let roles = vec![decl("viewer", &["read"]), decl("developer", &["write", "read"])];
    svc.declare_roles(kind.clone(), OWNER.into(), roles).await.unwrap();

    assert_eq!(
        svc.roles(kind.clone()).await.unwrap(),
        vec![
            info(CREATOR_ROLE, &["read", "write"]),
            info("developer", &["read", "write"]),
            info("viewer", &["read"])
        ]
    );
    declare(&svc, &kind, &["delete", "read"]).await;
    assert_eq!(
        svc.roles(kind.clone()).await.unwrap(),
        vec![
            info(CREATOR_ROLE, &["delete", "read"]),
            info("developer", &["read"]),
            info("viewer", &["read"])
        ]
    );

    let undeclared = unique_kind(&pool, "roles-list-none").await;
    expect_err(svc.roles(undeclared).await, Status::NotFound, UNKNOWN_KIND);
    expect_invalid(svc.roles("Bad".into()).await);
    cleanup(&pool, &[&kind], &[]).await;
}
