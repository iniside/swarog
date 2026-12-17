//! `AuthzQuery::grants_of`: a principal's grants on one kind, paged by resource.

use super::*;
use authzapi::{AuthzQuery, AuthzWrite, Grant, GrantsPage};

use crate::service::{GRANTS_OF_CURSOR, RESOURCES_CURSOR};

fn row(resource: &str, role: &str) -> Grant {
    Grant {
        resource: resource.into(),
        role: role.into(),
    }
}

#[tokio::test]
async fn grants_of_pages_one_principals_grants_on_one_kind_by_resource() {
    let Some(pool) = test_pool().await else { return };
    let users = [unique_user(&pool).await, unique_user(&pool).await];
    let ids: Vec<&str> = users.iter().map(String::as_str).collect();
    let (_ctx, svc) = wired(&pool, Some(&ids)).await;
    let kind = unique_kind(&pool, "go").await;
    let other = unique_kind(&pool, "go").await;
    for k in [&kind, &other] {
        declare(&svc, k, &["read", "write"]).await;
        svc.create_role(k, "reader", strings(&["read"])).await.unwrap();
    }
    svc.create_role(&kind, "writer", strings(&["read", "write"]))
        .await
        .unwrap();
    // Granted out of resource order; r4 is dropped, the other kind and the other principals
    // hold grants the answer leaves out.
    grant(&svc, &kind, "r3", ids[0], "reader").await.unwrap();
    grant(&svc, &kind, "r1", ids[0], "writer").await.unwrap();
    grant(&svc, &kind, "r4", ids[0], "reader").await.unwrap();
    grant(&svc, &kind, "r2", ids[0], "reader").await.unwrap();
    svc.drop_resource(kind.clone(), "r4".into()).await.unwrap();
    grant(&svc, &other, "r0", ids[0], "reader").await.unwrap();
    grant(&svc, &kind, "r0", ids[1], "reader").await.unwrap();
    plant_client_grant(&pool, &kind, "r5", "svc-go", "writer").await;

    let page = |cursor: Option<String>| svc.grants_of(user(ids[0]), kind.clone(), cursor, 2);
    let first = page(None).await.unwrap();
    assert_eq!(first.grants, vec![row("r1", "writer"), row("r2", "reader")]);
    let second = page(first.next.clone()).await.unwrap();
    assert_eq!(
        second,
        GrantsPage {
            grants: vec![row("r3", "reader")],
            next: None
        }
    );
    assert_eq!(
        svc.grants_of(client("svc-go"), kind.clone(), None, 10).await.unwrap(),
        GrantsPage {
            grants: vec![row("r5", "writer")],
            next: None
        }
    );

    expect_err(page(Some(B64_GARBAGE.into())).await, Status::Invalid, MALFORMED_CURSOR);
    // `resources_for`'s cursor has the same shape and is still not this op's.
    let foreign = encode_cursor(RESOURCES_CURSOR, &["r1"]);
    expect_err(page(Some(foreign)).await, Status::Invalid, MALFORMED_CURSOR);
    expect_err(
        page(Some(encode_cursor(GRANTS_OF_CURSOR, &[""]))).await,
        Status::Invalid,
        MALFORMED_CURSOR,
    );
    expect_invalid(svc.grants_of(user(ids[0]), kind.clone(), None, 0).await);
    expect_err(
        svc.grants_of(user("not-a-uuid"), kind.clone(), None, 1).await,
        Status::Invalid,
        MALFORMED_USER_ID,
    );
    let undeclared = unique_kind(&pool, "go").await;
    expect_err(
        svc.grants_of(user(ids[0]), undeclared, None, 1).await,
        Status::NotFound,
        UNKNOWN_KIND,
    );
    cleanup(&pool, &[&kind, &other], &ids).await;
}

#[tokio::test]
async fn grants_of_a_deleted_user_is_an_empty_page() {
    let Some(pool) = test_pool().await else { return };
    let _purge = PURGE_LOCK.lock().await;
    let p = unique_user(&pool).await;
    let (_ctx, svc) = wired(&pool, Some(&[p.as_str()])).await;
    let kind = unique_kind(&pool, "gd").await;
    declare(&svc, &kind, &["read"]).await;
    svc.create_role(&kind, "reader", strings(&["read"])).await.unwrap();
    grant(&svc, &kind, "r1", &p, "reader").await.unwrap();
    assert_eq!(
        svc.grants_of(user(&p), kind.clone(), None, 10).await.unwrap().grants,
        vec![row("r1", "reader")]
    );

    // The grant row stays until the purge sweep; the answer leaves it out at once.
    plant_purged(&pool, &p).await;
    assert_eq!(
        svc.grants_of(user(&p), kind.clone(), None, 10).await.unwrap(),
        GrantsPage {
            grants: vec![],
            next: None
        }
    );
    cleanup(&pool, &[&kind], &[p.as_str()]).await;
}

#[tokio::test]
async fn grants_of_orders_resources_bytewise_across_the_cursor() {
    let Some(pool) = test_pool().await else { return };
    let p = unique_user(&pool).await;
    let (_ctx, svc) = wired(&pool, Some(&[p.as_str()])).await;
    let kind = unique_kind(&pool, "gb").await;
    declare(&svc, &kind, &["read"]).await;
    svc.create_role(&kind, "reader", strings(&["read"])).await.unwrap();
    // A linguistic collation puts "a" before "B"; bytewise "B" (0x42) comes first.
    grant(&svc, &kind, "a", &p, "reader").await.unwrap();
    grant(&svc, &kind, "B", &p, "reader").await.unwrap();

    let first = svc.grants_of(user(&p), kind.clone(), None, 1).await.unwrap();
    assert_eq!(first.grants, vec![row("B", "reader")]);
    let second = svc.grants_of(user(&p), kind.clone(), first.next, 1).await.unwrap();
    assert_eq!(
        second,
        GrantsPage {
            grants: vec![row("a", "reader")],
            next: None
        }
    );
    cleanup(&pool, &[&kind], &[p.as_str()]).await;
}

#[tokio::test]
async fn grants_of_keeps_a_client_and_a_user_with_the_same_id_apart() {
    let Some(pool) = test_pool().await else { return };
    let p = unique_user(&pool).await;
    let (_ctx, svc) = wired(&pool, Some(&[p.as_str()])).await;
    let kind = unique_kind(&pool, "gk").await;
    declare(&svc, &kind, &["read", "write"]).await;
    svc.create_role(&kind, "reader", strings(&["read"])).await.unwrap();
    svc.create_role(&kind, "writer", strings(&["read", "write"]))
        .await
        .unwrap();
    grant(&svc, &kind, "r1", &p, "reader").await.unwrap();
    plant_client_grant(&pool, &kind, "r2", &p, "writer").await;

    assert_eq!(
        svc.grants_of(user(&p), kind.clone(), None, 10).await.unwrap(),
        GrantsPage {
            grants: vec![row("r1", "reader")],
            next: None
        }
    );
    assert_eq!(
        svc.grants_of(client(&p), kind.clone(), None, 10).await.unwrap(),
        GrantsPage {
            grants: vec![row("r2", "writer")],
            next: None
        }
    );
    cleanup(&pool, &[&kind], &[p.as_str()]).await;
}
