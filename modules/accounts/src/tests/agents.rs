use super::*;
use crate::store::{AgentInsert, SUSPENDED_BY_PARENT};

async fn parent(svc: &Service, name: &str) -> String {
    svc.register(
        format!("agents-{name}-{}@test.local", suffix()),
        "pw".into(),
        name.into(),
        test_client(),
    )
    .await
    .unwrap()
    .user_id
}

async fn agent(svc: &Service, conn: &mut sqlx::PgConnection, parent_id: &str, name: &str) -> String {
    match svc.store.insert_agent_user_tx(conn, parent_id, name).await.unwrap() {
        AgentInsert::Created(user) => user.id,
        other => panic!("agent not created: {other:?}"),
    }
}

/// Deletes `parent_id`'s agents, then the parent (the RESTRICT key refuses the reverse).
async fn cleanup_family(pool: &PgPool, parent_id: &str) {
    let _ = sqlx::query(
        "DELETE FROM accounts.users WHERE id IN \
         (SELECT agent_id FROM accounts.agents WHERE parent_id = $1::uuid)",
    )
    .bind(parent_id)
    .execute(pool)
    .await;
    cleanup_user(pool, parent_id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_boot_keeps_agents_and_suspensions() {
    let Some(pool) = test_pool().await else { return };
    let (ctx, svc) = wired(&pool).await;
    let pid = parent(&svc, "AgBoot").await;
    let mut tx = pool.begin().await.unwrap();
    let aid = agent(&svc, &mut tx, &pid, "AgBootBot").await;
    assert!(svc.store.suspend_tx(&mut tx, &aid, SUSPENDED_BY_PARENT).await.unwrap());
    tx.commit().await.unwrap();

    let second = {
        let _no_ghost = GHOST_USER.read().await;
        Accounts::with_signing_kek(dev_kek()).migrate(&ctx).await
    };
    let mut conn = pool.acquire().await.unwrap();
    let parent_of = svc.store.parent_of_tx(&mut conn, &aid).await.unwrap();
    let suspended = svc.store.suspended_tx(&mut conn, &aid).await.unwrap();
    drop(conn);
    cleanup_family(&pool, &pid).await;

    second.expect("a second boot on the same database");
    assert_eq!(parent_of.as_deref(), Some(pid.as_str()));
    assert!(suspended);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_cap_refuses_one_agent_past_the_limit() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let pid = parent(&svc, "AgCap").await;
    let mut tx = pool.begin().await.unwrap();
    for i in 0..accountsapi::MAX_AGENTS_PER_PARENT {
        agent(&svc, &mut tx, &pid, &format!("AgCap{i}")).await;
    }
    let past = svc
        .store
        .insert_agent_user_tx(&mut tx, &pid, "AgCapOver")
        .await
        .unwrap();
    let listed = svc.store.agents_of_tx(&mut tx, &pid).await.unwrap();
    let missing = svc
        .store
        .insert_agent_user_tx(&mut tx, "00000000-0000-4000-8000-000000000000", "AgNone")
        .await
        .unwrap();
    let garbage = svc
        .store
        .insert_agent_user_tx(&mut tx, "not-a-uuid", "AgNone")
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    cleanup_family(&pool, &pid).await;

    assert_eq!(past, AgentInsert::CapReached);
    assert_eq!(listed.len(), accountsapi::MAX_AGENTS_PER_PARENT);
    assert_eq!(missing, AgentInsert::NoParent);
    assert_eq!(garbage, AgentInsert::NoParent);
}

/// The insert counts the cap under the parent's row lock even when its caller took none.
#[tokio::test(flavor = "multi_thread")]
async fn the_insert_waits_for_the_parent_row_lock() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let pid = parent(&svc, "AgLock").await;
    let mut holder = pool.begin().await.unwrap();
    assert!(svc.store.lock_user_row_tx(&mut holder, &pid).await.unwrap());
    let holder_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *holder)
        .await
        .unwrap();

    let (store, inserting) = (svc.clone(), pid.clone());
    let insert = tokio::spawn(async move {
        let mut tx = store.store.pool.begin().await.unwrap();
        let out = store
            .store
            .insert_agent_user_tx(&mut tx, &inserting, "AgLockBot")
            .await
            .unwrap();
        tx.rollback().await.unwrap();
        out
    });
    let blocked = blocked_query(&pool, holder_pid).await;
    holder.rollback().await.unwrap();
    let out = insert.await.unwrap();
    cleanup_family(&pool, &pid).await;

    assert!(
        blocked.as_ref().is_some_and(|q| q.contains("FOR UPDATE")),
        "the insert must wait on the parent's lock: {blocked:?}"
    );
    assert!(matches!(out, AgentInsert::Created(_)));
}

#[tokio::test(flavor = "multi_thread")]
async fn agents_resolve_to_their_parent() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let pid = parent(&svc, "AgPar").await;
    let other = parent(&svc, "AgOther").await;
    let mut tx = pool.begin().await.unwrap();
    let a = agent(&svc, &mut tx, &pid, "AgParA").await;
    let b = agent(&svc, &mut tx, &pid, "AgParB").await;
    tx.commit().await.unwrap();

    let mut conn = pool.acquire().await.unwrap();
    let listed = svc.store.agents_of_tx(&mut conn, &pid).await.unwrap();
    let none = svc.store.agents_of_tx(&mut conn, &other).await.unwrap();
    let of_agent = svc.store.parent_of_tx(&mut conn, &a).await.unwrap();
    let of_parent = svc.store.parent_of_tx(&mut conn, &pid).await.unwrap();
    let of_garbage = svc.store.parent_of_tx(&mut conn, "nope").await.unwrap();
    let identities: i64 = sqlx::query_scalar("SELECT count(*) FROM accounts.identities WHERE user_id = $1::uuid")
        .bind(&a)
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    let handle = handle_of(&svc, &a).await;
    drop(conn);
    let parents = svc
        .store
        .parents_of(&[a.clone(), b.clone(), pid.clone(), "nope".into()])
        .await
        .unwrap();
    let restricted = sqlx::query("DELETE FROM accounts.users WHERE id = $1::uuid")
        .bind(&pid)
        .execute(&pool)
        .await;
    cleanup_family(&pool, &pid).await;
    cleanup_user(&pool, &other).await;

    let mut ids = vec![a.clone(), b.clone()];
    ids.sort();
    assert_eq!(
        listed.iter().map(|r| r.id.clone()).collect::<Vec<_>>(),
        ids,
        "ordered by id"
    );
    assert_eq!(listed.iter().find(|r| r.id == a).unwrap().handle, handle);
    assert!(none.is_empty());
    assert_eq!(of_agent.as_deref(), Some(pid.as_str()));
    assert_eq!(of_parent, None);
    assert_eq!(of_garbage, None);
    assert_eq!(identities, 0, "an agent has no identity");
    assert_eq!(parents.len(), 2);
    assert_eq!(parents.get(&a), Some(&pid));
    assert_eq!(parents.get(&b), Some(&pid));
    let code = restricted
        .as_ref()
        .err()
        .and_then(|e| e.as_database_error())
        .and_then(|e| e.code())
        .map(|c| c.into_owned());
    assert_eq!(
        code.as_deref(),
        Some("23001"),
        "RESTRICT keeps a parent with agents: {restricted:?}"
    );
}

async fn suspended_by(pool: &PgPool, user_id: &str) -> Option<String> {
    sqlx::query_scalar("SELECT suspended_by FROM accounts.suspensions WHERE user_id = $1::uuid")
        .bind(user_id)
        .fetch_optional(pool)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_operator_suspension_outranks_a_parent_one() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let pid = parent(&svc, "AgSus").await;
    let mut conn = pool.acquire().await.unwrap();
    let aid = agent(&svc, &mut conn, &pid, "AgSusBot").await;
    let s = &svc.store;

    let by_parent = s.suspend_tx(&mut conn, &aid, SUSPENDED_BY_PARENT).await.unwrap();
    let parent_again = s.suspend_tx(&mut conn, &aid, SUSPENDED_BY_PARENT).await.unwrap();
    let by_operator = s.suspend_tx(&mut conn, &aid, "operator:alice").await.unwrap();
    let after_operator = suspended_by(&pool, &aid).await;
    let second_operator = s.suspend_tx(&mut conn, &aid, "operator:bob").await.unwrap();
    let parent_over_operator = s.suspend_tx(&mut conn, &aid, SUSPENDED_BY_PARENT).await.unwrap();
    let kept = suspended_by(&pool, &aid).await;
    let parent_lift = s
        .unsuspend_tx(&mut conn, &aid, Some(SUSPENDED_BY_PARENT))
        .await
        .unwrap();
    let still = s.suspended_tx(&mut conn, &aid).await.unwrap();
    let operator_lift = s.unsuspend_tx(&mut conn, &aid, None).await.unwrap();
    let lifted = s.suspended_tx(&mut conn, &aid).await.unwrap();
    s.suspend_tx(&mut conn, &aid, SUSPENDED_BY_PARENT).await.unwrap();
    let parent_lifts_own = s
        .unsuspend_tx(&mut conn, &aid, Some(SUSPENDED_BY_PARENT))
        .await
        .unwrap();
    drop(conn);
    cleanup_family(&pool, &pid).await;

    assert!(by_parent);
    assert!(!parent_again);
    assert!(by_operator, "an operator takes over a parent's suspension");
    assert_eq!(after_operator.as_deref(), Some("operator:alice"));
    assert!(!second_operator);
    assert!(!parent_over_operator, "a parent never overwrites an operator");
    assert_eq!(kept.as_deref(), Some("operator:alice"));
    assert!(!parent_lift, "a parent cannot lift an operator's suspension");
    assert!(still);
    assert!(operator_lift);
    assert!(!lifted);
    assert!(parent_lifts_own);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_suspended_parent_suspends_its_agents() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let pid = parent(&svc, "AgSp").await;
    let other = parent(&svc, "AgSpOther").await;
    let mut conn = pool.acquire().await.unwrap();
    let aid = agent(&svc, &mut conn, &pid, "AgSpBot").await;
    let s = &svc.store;

    let before = (
        s.suspended_tx(&mut conn, &pid).await.unwrap(),
        s.suspended_tx(&mut conn, &aid).await.unwrap(),
    );
    s.suspend_tx(&mut conn, &pid, "operator:alice").await.unwrap();
    let during = (
        s.suspended_tx(&mut conn, &pid).await.unwrap(),
        s.suspended_tx(&mut conn, &aid).await.unwrap(),
    );
    let bystander = s.suspended_tx(&mut conn, &other).await.unwrap();
    s.unsuspend_tx(&mut conn, &pid, None).await.unwrap();
    s.suspend_tx(&mut conn, &aid, SUSPENDED_BY_PARENT).await.unwrap();
    let agent_only = (
        s.suspended_tx(&mut conn, &pid).await.unwrap(),
        s.suspended_tx(&mut conn, &aid).await.unwrap(),
    );
    let garbage = s.suspended_tx(&mut conn, "nope").await.unwrap();
    drop(conn);
    cleanup_family(&pool, &pid).await;
    cleanup_user(&pool, &other).await;

    assert_eq!(before, (false, false));
    assert_eq!(during, (true, true), "a parent's suspension covers its agents");
    assert!(!bystander);
    assert_eq!(agent_only, (false, true), "an agent's suspension leaves its parent");
    assert!(!garbage);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_cannot_own_an_agent() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let pid = parent(&svc, "AgNest").await;
    let mut tx = pool.begin().await.unwrap();
    let aid = agent(&svc, &mut tx, &pid, "AgNestBot").await;
    let nested = svc
        .store
        .insert_agent_user_tx(&mut tx, &aid, "AgNestGrand")
        .await
        .unwrap();
    let under_agent = svc.store.agents_of_tx(&mut tx, &aid).await.unwrap();
    let under_parent = svc.store.agents_of_tx(&mut tx, &pid).await.unwrap();
    tx.rollback().await.unwrap();
    cleanup_family(&pool, &pid).await;

    assert_eq!(nested, AgentInsert::ParentIsAgent);
    assert!(under_agent.is_empty(), "nothing inserted under the agent");
    assert_eq!(under_parent.len(), 1, "no stray agent row for the parent either");
}

/// A malformed id never reaches the uuid cast, so the caller's transaction stays usable.
#[tokio::test(flavor = "multi_thread")]
async fn a_malformed_id_leaves_the_transaction_usable() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let mut tx = pool.begin().await.unwrap();
    let suspended = svc
        .store
        .suspend_tx(&mut tx, "not-a-uuid", "operator:alice")
        .await
        .unwrap();
    let lifted = svc.store.unsuspend_tx(&mut tx, "not-a-uuid", None).await.unwrap();
    let after: i32 = sqlx::query_scalar("SELECT 1").fetch_one(&mut *tx).await.unwrap();
    tx.rollback().await.unwrap();

    assert!(!suspended);
    assert!(!lifted);
    assert_eq!(after, 1);
}

/// `Agents::parents_of` answers each agent with its parent and leaves out a parent, an unknown id and
/// a malformed one; past `MAX_LOOKUP_IDS` ids is `Invalid` before the store.
#[tokio::test(flavor = "multi_thread")]
async fn parents_of_answers_agents_only_and_caps_the_batch() {
    use accountsapi::Agents as _;
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let pid = parent(&svc, "AgPoPar").await;
    let mut tx = pool.begin().await.unwrap();
    let a = agent(&svc, &mut tx, &pid, "AgPoA").await;
    tx.commit().await.unwrap();

    let ids = vec![
        a.clone(),
        pid.clone(),
        "nope".to_string(),
        "00000000-0000-4000-8000-00000000ffff".to_string(),
    ];
    let answered = svc.parents_of(ids).await;
    let too_many = svc
        .parents_of(vec!["x".to_string(); accountsapi::MAX_LOOKUP_IDS + 1])
        .await;
    let at_cap = svc.parents_of(vec!["x".to_string(); accountsapi::MAX_LOOKUP_IDS]).await;
    cleanup_family(&pool, &pid).await;

    assert_eq!(
        answered.unwrap(),
        vec![accountsapi::AgentParent {
            agent_id: a,
            parent_id: pid
        }]
    );
    assert_eq!(too_many.unwrap_err().status, opsapi::Status::Invalid);
    assert_eq!(at_cap.unwrap(), vec![]);
}
