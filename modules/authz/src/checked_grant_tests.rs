//! `AuthzWrite::grant_checked` and `revoke_checked`, and their global-role pair
//! `grant_global_checked` and `revoke_global_checked`: each writes only while the principal's
//! role on the resource (or its global role on the kind) is the one the caller expected, and
//! otherwise answers its named Conflict and keeps the role, even when the role held is already
//! the one the call asked for. `AuthzQuery::global_role` reads the global role.

use super::*;
use authzapi::{AuthzQuery, AuthzWrite, ALREADY_GRANTED, GRANT_CHANGED, RESOURCE_DROPPED, UNKNOWN_ROLE};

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

    // A dropped resource holds no grant: revoking the role it showed is refused too.
    grant(&svc, &kind, "r2", &a, "reader").await.unwrap();
    svc.drop_resource(kind.clone(), "r2".into()).await.unwrap();
    assert_eq!(grant_of(&pool, &kind, "r2", &a).await, None);
    let dropped = svc.revoke_checked(kind.clone(), "r2".into(), user(&a), "reader".into()).await;
    expect_err(dropped, Status::Conflict, GRANT_CHANGED);

    expect_invalid(revoke(&a, "Not A Name").await);
    let undeclared = unique_kind(&pool, "rc").await;
    let unknown = svc.revoke_checked(undeclared, "r1".into(), user(&a), "reader".into()).await;
    expect_err(unknown, Status::NotFound, UNKNOWN_KIND);
    cleanup(&pool, &[&kind], &[&a, &b]).await;
}

#[tokio::test]
async fn grant_global_checked_writes_only_over_the_expected_role() {
    let Some(pool) = test_pool().await else { return };
    let (a, b, stranger) = (unique_player(&pool).await, unique_player(&pool).await, unique_player(&pool).await);
    let (_ctx, svc) = wired(&pool, Some(&[&a, &b])).await;
    let kind = unique_kind(&pool, "ggc").await;
    declare(&svc, &kind, &["read", "write"]).await;
    svc.create_role(&kind, "reader", strings(&["read"])).await.unwrap();
    svc.create_role(&kind, "writer", strings(&["read", "write"])).await.unwrap();
    let checked = |who: &str, expected: Option<&str>, role: &str| {
        svc.grant_global_checked(kind.clone(), user(who), expected.map(String::from), role.into())
    };

    // Absent: expected None inserts; a second None meets the global role and keeps it, the
    // same role included.
    checked(&a, None, "reader").await.unwrap();
    assert_eq!(global_of(&pool, &kind, &a).await.as_deref(), Some("reader"));
    expect_err(checked(&a, None, "writer").await, Status::Conflict, ALREADY_GRANTED);
    expect_err(checked(&a, None, "reader").await, Status::Conflict, ALREADY_GRANTED);
    assert_eq!(global_of(&pool, &kind, &a).await.as_deref(), Some("reader"));

    // Held: the expected role is replaced; a stale one is refused and the role stays, even
    // when the role held is the one asked for.
    checked(&a, Some("reader"), "writer").await.unwrap();
    assert_eq!(global_of(&pool, &kind, &a).await.as_deref(), Some("writer"));
    expect_err(checked(&a, Some("reader"), "writer").await, Status::Conflict, GRANT_CHANGED);
    expect_err(checked(&a, Some("reader"), "reader").await, Status::Conflict, GRANT_CHANGED);
    assert_eq!(global_of(&pool, &kind, &a).await.as_deref(), Some("writer"));

    // Changed to none: an expected role on a principal with no global role writes nothing.
    expect_err(checked(&b, Some("reader"), "writer").await, Status::Conflict, GRANT_CHANGED);
    assert_eq!(global_of(&pool, &kind, &b).await, None);

    // `grant`'s own checks, in its order: the names (`expected` included) and the principal
    // before the kind, then the role.
    expect_invalid(checked(&b, Some("Not A Name"), "reader").await);
    let undeclared = unique_kind(&pool, "ggc").await;
    let e = svc.grant_global_checked(undeclared.clone(), user(&b), Some("Not A Name".into()), "reader".into()).await;
    assert!(e.unwrap_err().msg.starts_with("expected:"), "the expected name is checked before the kind");
    let e = svc.grant_global_checked(undeclared.clone(), user("not-a-uuid"), None, "reader".into()).await;
    expect_err(e, Status::Invalid, MALFORMED_PLAYER_ID);
    let unknown_first = svc.grant_global_checked(undeclared.clone(), user(&stranger), None, "reader".into()).await;
    expect_err(unknown_first, Status::NotFound, UNKNOWN_PLAYER);
    let no_kind = svc.grant_global_checked(undeclared, user(&b), None, "reader".into()).await;
    expect_err(no_kind, Status::NotFound, UNKNOWN_KIND);
    expect_err(checked(&b, None, "nope").await, Status::NotFound, UNKNOWN_ROLE);
    assert_eq!(global_of(&pool, &kind, &b).await, None);
    cleanup(&pool, &[&kind], &[&a, &b]).await;
}

#[tokio::test]
async fn revoke_global_checked_removes_only_the_shown_role() {
    let Some(pool) = test_pool().await else { return };
    let (a, b) = (unique_player(&pool).await, unique_player(&pool).await);
    let (_ctx, svc) = wired(&pool, Some(&[&a, &b])).await;
    let kind = unique_kind(&pool, "rgc").await;
    declare(&svc, &kind, &["read", "write"]).await;
    svc.create_role(&kind, "reader", strings(&["read"])).await.unwrap();
    svc.create_role(&kind, "writer", strings(&["read", "write"])).await.unwrap();
    svc.set_global_role(&kind, &user(&a), "writer").await.unwrap();
    let revoke = |who: &str, shown: &str| svc.revoke_global_checked(kind.clone(), user(who), shown.into());

    // Changed: another role is refused and kept.
    expect_err(revoke(&a, "reader").await, Status::Conflict, GRANT_CHANGED);
    assert_eq!(global_of(&pool, &kind, &a).await.as_deref(), Some("writer"));
    // Held: the shown role goes.
    revoke(&a, "writer").await.unwrap();
    assert_eq!(global_of(&pool, &kind, &a).await, None);
    // Absent: a repeat of the landed revoke, or a principal with no global role, is refused.
    expect_err(revoke(&a, "writer").await, Status::Conflict, GRANT_CHANGED);
    expect_err(revoke(&b, "reader").await, Status::Conflict, GRANT_CHANGED);

    // In its order: the shown name before the kind's, the principal before the kind.
    expect_invalid(revoke(&a, "Not A Name").await);
    let e = svc.revoke_global_checked("Not A Kind".into(), user(&a), "Not A Name".into()).await;
    assert!(e.unwrap_err().msg.starts_with("shown:"), "the shown name is checked before the kind");
    let undeclared = unique_kind(&pool, "rgc").await;
    let e = svc.revoke_global_checked(undeclared.clone(), user("not-a-uuid"), "reader".into()).await;
    expect_err(e, Status::Invalid, MALFORMED_PLAYER_ID);
    let unknown = svc.revoke_global_checked(undeclared, user(&a), "reader".into()).await;
    expect_err(unknown, Status::NotFound, UNKNOWN_KIND);
    cleanup(&pool, &[&kind], &[&a, &b]).await;
}

/// A client principal: the checked global pair writes and refuses for a client the
/// ClientDirectory knows as for a player. The grant asks the directory before the kind, so an
/// unknown client is NotFound even on an undeclared kind; the revoke asks it nothing.
#[tokio::test]
async fn checked_global_pair_takes_a_client_principal() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired_with_clients(&pool, Some(&[]), Some(&["svc-a"])).await;
    let kind = unique_kind(&pool, "ggcc").await;
    declare(&svc, &kind, &["read"]).await;
    svc.create_role(&kind, "reader", strings(&["read"])).await.unwrap();
    let bot = || client("svc-a");
    let global = || svc.global_role(bot(), kind.clone());

    svc.grant_global_checked(kind.clone(), bot(), None, "reader".into()).await.unwrap();
    assert_eq!(global().await.unwrap().as_deref(), Some("reader"));
    let held = svc.grant_global_checked(kind.clone(), bot(), None, "reader".into()).await;
    expect_err(held, Status::Conflict, ALREADY_GRANTED);
    let stale = svc.revoke_global_checked(kind.clone(), bot(), "writer".into()).await;
    expect_err(stale, Status::Conflict, GRANT_CHANGED);
    assert_eq!(global().await.unwrap().as_deref(), Some("reader"));
    svc.revoke_global_checked(kind.clone(), bot(), "reader".into()).await.unwrap();
    assert_eq!(global().await.unwrap(), None);
    let gone = svc.revoke_global_checked(kind.clone(), bot(), "reader".into()).await;
    expect_err(gone, Status::Conflict, GRANT_CHANGED);

    let undeclared = unique_kind(&pool, "ggcc").await;
    let stranger = || client("svc-b");
    let unknown = svc.grant_global_checked(undeclared.clone(), stranger(), None, "reader".into()).await;
    expect_err(unknown, Status::NotFound, UNKNOWN_CLIENT);
    let unknown = svc.grant_global_checked(kind.clone(), stranger(), None, "reader".into()).await;
    expect_err(unknown, Status::NotFound, UNKNOWN_CLIENT);
    let absent = svc.revoke_global_checked(kind.clone(), stranger(), "reader".into()).await;
    expect_err(absent, Status::Conflict, GRANT_CHANGED);
    let no_kind = svc.revoke_global_checked(undeclared.clone(), stranger(), "reader".into()).await;
    expect_err(no_kind, Status::NotFound, UNKNOWN_KIND);
    // An id over the cap is Invalid before the kind is looked up.
    let oversized = || client(&"c".repeat(MAX_PRINCIPAL_ID_BYTES + 1));
    expect_invalid(svc.grant_global_checked(undeclared.clone(), oversized(), None, "reader".into()).await);
    expect_invalid(svc.revoke_global_checked(undeclared, oversized(), "reader".into()).await);
    assert_eq!(principal_rows(&pool, &kind, "client", "svc-b").await, 0);
    cleanup(&pool, &[&kind], &[]).await;
}

#[tokio::test]
async fn global_role_reads_the_principals_global_role() {
    let Some(pool) = test_pool().await else { return };
    let a = unique_player(&pool).await;
    let (_ctx, svc) = wired(&pool, Some(&[&a])).await;
    let kind = unique_kind(&pool, "gr").await;
    declare(&svc, &kind, &["read"]).await;
    svc.create_role(&kind, "reader", strings(&["read"])).await.unwrap();

    assert_eq!(svc.global_role(user(&a), kind.clone()).await.unwrap(), None);
    // A grant on one resource is not a global role.
    grant(&svc, &kind, "r1", &a, "reader").await.unwrap();
    assert_eq!(svc.global_role(user(&a), kind.clone()).await.unwrap(), None);
    svc.set_global_role(&kind, &user(&a), "reader").await.unwrap();
    assert_eq!(svc.global_role(user(&a), kind.clone()).await.unwrap().as_deref(), Some("reader"));
    // The uppercase spelling of the uuid names the same player.
    let upper = svc.global_role(user(&a.to_uppercase()), kind.clone()).await.unwrap();
    assert_eq!(upper.as_deref(), Some("reader"));

    expect_invalid(svc.global_role(user("not-a-uuid"), kind.clone()).await);
    expect_invalid(svc.global_role(client(&"c".repeat(MAX_PRINCIPAL_ID_BYTES + 1)), kind.clone()).await);
    expect_invalid(svc.global_role(user(&a), "Not A Name".into()).await);
    let undeclared = unique_kind(&pool, "gr").await;
    expect_err(svc.global_role(user(&a), undeclared).await, Status::NotFound, UNKNOWN_KIND);
    cleanup(&pool, &[&kind], &[&a]).await;
}

/// A deleted player: the checked global grant is refused, and its global role, until the sweep
/// takes it, reads as none.
#[tokio::test]
async fn a_deleted_player_has_no_global_role() {
    let Some(pool) = test_pool().await else { return };
    let _purge = PURGE_LOCK.lock().await;
    let (gone, fresh) = (unique_player(&pool).await, unique_player(&pool).await);
    let (_ctx, svc) = wired(&pool, Some(&[&gone, &fresh])).await;
    let kind = unique_kind(&pool, "grdel").await;
    declare(&svc, &kind, &["read"]).await;
    svc.set_global_role(&kind, &user(&gone), CREATOR_ROLE).await.unwrap();
    plant_purged(&pool, &gone).await;
    plant_purged(&pool, &fresh).await;

    assert_eq!(svc.global_role(user(&gone), kind.clone()).await.unwrap(), None);
    assert_eq!(global_of(&pool, &kind, &gone).await.as_deref(), Some(CREATOR_ROLE));
    let refused = svc.grant_global_checked(kind.clone(), user(&fresh), None, CREATOR_ROLE.into()).await;
    expect_err(refused, Status::Conflict, PLAYER_DELETED);
    assert_eq!(global_of(&pool, &kind, &fresh).await, None);
    cleanup(&pool, &[&kind], &[&gone, &fresh]).await;
}
