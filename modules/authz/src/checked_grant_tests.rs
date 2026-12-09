//! `AuthzWrite::grant_checked` and `revoke_checked`: each writes only while the principal's
//! role on the resource is the one the caller expected, and otherwise answers its named
//! Conflict and keeps the role, even when the role held is already the one the call asked for.

use super::*;
use authzapi::{AuthzWrite, ALREADY_GRANTED, GRANT_CHANGED, RESOURCE_DROPPED, UNKNOWN_ROLE};

#[tokio::test]
async fn grant_checked_writes_only_over_the_expected_role() {
    let Some(pool) = test_pool().await else { return };
    let (a, b) = (unique_player(&pool).await, unique_player(&pool).await);
    let (_ctx, svc) = wired(&pool, Some(&[&a, &b])).await;
    let kind = unique_kind(&pool, "gc").await;
    declare(&svc, &kind, &["read", "write"]).await;
    svc.create_role(&kind, "reader", strings(&["read"])).await.unwrap();
    svc.create_role(&kind, "writer", strings(&["read", "write"])).await.unwrap();
    let checked = |who: &str, expected: Option<&str>, role: &str| {
        svc.grant_checked(kind.clone(), "r1".into(), user(who), expected.map(String::from), role.into())
    };

    // Absent: expected None inserts; a second None meets a held role and keeps it, the same
    // role included.
    checked(&a, None, "reader").await.unwrap();
    assert_eq!(grant_of(&pool, &kind, "r1", &a).await.as_deref(), Some("reader"));
    expect_err(checked(&a, None, "writer").await, Status::Conflict, ALREADY_GRANTED);
    expect_err(checked(&a, None, "reader").await, Status::Conflict, ALREADY_GRANTED);
    assert_eq!(grant_of(&pool, &kind, "r1", &a).await.as_deref(), Some("reader"));

    // Held: the expected role is replaced; a stale one is refused and the role stays, even
    // when the role held is the one asked for.
    checked(&a, Some("reader"), "writer").await.unwrap();
    assert_eq!(grant_of(&pool, &kind, "r1", &a).await.as_deref(), Some("writer"));
    expect_err(checked(&a, Some("reader"), "writer").await, Status::Conflict, GRANT_CHANGED);
    assert_eq!(grant_of(&pool, &kind, "r1", &a).await.as_deref(), Some("writer"));
    expect_err(checked(&a, Some("reader"), "reader").await, Status::Conflict, GRANT_CHANGED);
    assert_eq!(grant_of(&pool, &kind, "r1", &a).await.as_deref(), Some("writer"));

    // Changed to none: an expected role on a principal with no grant writes nothing.
    expect_err(checked(&b, Some("reader"), "writer").await, Status::Conflict, GRANT_CHANGED);
    assert_eq!(grant_of(&pool, &kind, "r1", &b).await, None);

    // `grant`'s own checks still answer first.
    expect_err(checked(&b, None, "nope").await, Status::NotFound, UNKNOWN_ROLE);
    expect_invalid(checked(&b, Some("Not A Name"), "reader").await);
    svc.drop_resource(kind.clone(), "r2".into()).await.unwrap();
    let dropped = svc.grant_checked(kind.clone(), "r2".into(), user(&b), None, "reader".into()).await;
    expect_err(dropped, Status::Conflict, RESOURCE_DROPPED);
    cleanup(&pool, &[&kind], &[&a, &b]).await;
}

#[tokio::test]
async fn revoke_checked_removes_only_the_shown_role() {
    let Some(pool) = test_pool().await else { return };
    let (a, b) = (unique_player(&pool).await, unique_player(&pool).await);
    let (_ctx, svc) = wired(&pool, Some(&[&a, &b])).await;
    let kind = unique_kind(&pool, "rc").await;
    declare(&svc, &kind, &["read", "write"]).await;
    svc.create_role(&kind, "reader", strings(&["read"])).await.unwrap();
    svc.create_role(&kind, "writer", strings(&["read", "write"])).await.unwrap();
    grant(&svc, &kind, "r1", &a, "writer").await.unwrap();
    let revoke = |who: &str, shown: &str| svc.revoke_checked(kind.clone(), "r1".into(), user(who), shown.into());

    // Changed: another role is refused and kept.
    expect_err(revoke(&a, "reader").await, Status::Conflict, GRANT_CHANGED);
    assert_eq!(grant_of(&pool, &kind, "r1", &a).await.as_deref(), Some("writer"));
    // Held: the shown role goes.
    revoke(&a, "writer").await.unwrap();
    assert_eq!(grant_of(&pool, &kind, "r1", &a).await, None);
    // Absent: a repeat of the landed revoke, or a principal never granted, is refused.
    expect_err(revoke(&a, "writer").await, Status::Conflict, GRANT_CHANGED);
    expect_err(revoke(&b, "reader").await, Status::Conflict, GRANT_CHANGED);
    assert_eq!(grant_of(&pool, &kind, "r1", &b).await, None);

    expect_invalid(revoke(&a, "Not A Name").await);
    let undeclared = unique_kind(&pool, "rc").await;
    let unknown = svc.revoke_checked(undeclared, "r1".into(), user(&a), "reader".into()).await;
    expect_err(unknown, Status::NotFound, UNKNOWN_KIND);
    cleanup(&pool, &[&kind], &[&a, &b]).await;
}
