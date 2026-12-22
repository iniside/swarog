//! Activity: only readable repositories without a purge tombstone, newest first through a
//! `(created_at, id)` keyset, each actor labelled agent, person or unknown from accounts, a failed
//! lookup never failing the page.

use reviewapi::{
    ReviewActivityEvent, ACTOR_AGENT, ACTOR_PERSON, ACTOR_UNKNOWN, MAX_ACTIVITY_LIMIT, TIMELINE_CLOSED,
    TIMELINE_OPENED, TIMELINE_READY, TIMELINE_REVIEWED,
};

use super::*;

async fn activity(f: &Fixture, caller: &str, cursor: &str, limit: i64) -> Result<reviewapi::ReviewActivityPage, Error> {
    f.svc.activity(Identity::user(caller), cursor.to_string(), limit).await
}

/// Every event of `merge_request_id` on the pages `caller` reads, to the last page.
async fn events_of(f: &Fixture, caller: &str, merge_request_id: &str) -> Vec<ReviewActivityEvent> {
    let mut found = Vec::new();
    let mut cursor = String::new();
    for _ in 0..200 {
        let page = activity(f, caller, &cursor, MAX_ACTIVITY_LIMIT).await.unwrap();
        found.extend(
            page.items
                .into_iter()
                .filter(|e| e.merge_request_id == merge_request_id),
        );
        if page.next_cursor.is_empty() {
            return found;
        }
        cursor = page.next_cursor;
    }
    panic!("the activity pages never ended");
}

#[tokio::test]
async fn an_unreadable_repositorys_event_is_absent() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (readable, hidden, target) = (lore_id(), lore_id(), lore_id());
    let (author, reader) = (user(), user());
    with_cleanup(&pool, vec![readable.clone(), hidden.clone()], async move {
        f.authz.grant_write(&author, &readable);
        f.authz.grant_write(&author, &hidden);
        f.authz.grant_read(&reader, &readable);
        f.directory.insert(&author, "Ann#0001");
        let seen = create_with(&f, &author, &readable, &target, 0, &[]).await;
        let unseen = create_with(&f, &author, &hidden, &target, 0, &[]).await;

        let page = activity(&f, &reader, "", 0).await.unwrap();
        assert_eq!(page.next_cursor, "");
        let ids: Vec<&str> = page.items.iter().map(|e| e.merge_request_id.as_str()).collect();
        assert_eq!(ids, vec![seen.id.as_str()], "only the readable repository's event");
        let opened = &page.items[0];
        assert_eq!(opened.kind, TIMELINE_OPENED);
        assert_eq!(opened.repository, readable);
        assert_eq!(opened.number, seen.number);
        assert_eq!(opened.title, seen.title);
        assert_eq!(opened.actor_id, author);
        assert_eq!(opened.actor_handle, "Ann#0001");
        assert_eq!(opened.actor_kind, ACTOR_PERSON);
        assert_eq!(opened.agent_of_handle, None);
        assert_eq!(opened.verdict, "");
        assert!(
            events_of(&f, &author, &unseen.id).await.len() == 1,
            "the author reads the other one"
        );
    })
    .await;
}

#[tokio::test]
async fn an_unregistered_repositorys_event_is_absent_before_the_purge_fire() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (kept, gone, target) = (lore_id(), lore_id(), lore_id());
    let (author, reader) = (user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![kept.clone(), gone.clone()], async move {
        let _serial = PURGES.lock().await;
        f.authz.grant_write(&author, &kept);
        f.authz.grant_write(&author, &gone);
        f.authz.grant_global_read(&reader);
        f.directory.insert(&author, "Ann#0001");
        let unregistered = create_with(&f, &author, &gone, &target, 0, &[]).await;
        let registered = create_with(&f, &author, &kept, &target, 0, &[]).await;
        assert_eq!(
            events_of(&f, &reader, &unregistered.id).await.len(),
            1,
            "shown before the tombstone"
        );

        sqlx::query("INSERT INTO review.purged_repositories (repository) VALUES ($1)")
            .bind(&gone)
            .execute(&p)
            .await
            .unwrap();
        assert!(
            events_of(&f, &reader, &unregistered.id).await.is_empty(),
            "a tombstoned repository is left out with read on every one"
        );
        assert_eq!(
            events_of(&f, &reader, &registered.id).await.len(),
            1,
            "the other repository stays"
        );
        assert_eq!(rows_in(&p, &gone).await, 1, "the rows wait for the purge fire");
    })
    .await;
}

#[tokio::test]
async fn an_agents_approval_names_the_agent_and_its_owner() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, agent, owner) = (user(), user(), user());
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.authz.grant_review(&agent, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&agent, "Bot#0002");
        f.directory.insert(&owner, "Own#0003");
        f.agents.insert(&agent, &owner);
        let mr = create_with(&f, &author, &repository, &target, 0, &["Bot#0002"]).await;
        f.svc
            .review(
                Identity::user(&agent),
                mr.id.clone(),
                "approve".into(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                Vec::new(),
            )
            .await
            .unwrap();

        let page = activity(&f, &author, "", 0).await.unwrap();
        let kinds: Vec<&str> = page.items.iter().map(|e| e.kind.as_str()).collect();
        assert_eq!(kinds, vec![TIMELINE_REVIEWED, TIMELINE_OPENED], "newest first");
        let reviewed = &page.items[0];
        assert_eq!(reviewed.actor_id, agent);
        assert_eq!(reviewed.actor_handle, "Bot#0002");
        assert_eq!(reviewed.actor_kind, ACTOR_AGENT);
        assert_eq!(reviewed.agent_of_handle.as_deref(), Some("Own#0003"));
        assert!(!reviewed.verdict.is_empty(), "a review carries its verdict");
        assert_eq!(page.items[1].actor_kind, ACTOR_PERSON);
    })
    .await;
}

#[tokio::test]
async fn accounts_down_labels_every_actor_unknown() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, agent, owner, gone) = (user(), user(), user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.authz.grant_review(&agent, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&agent, "Bot#0002");
        f.directory.insert(&owner, "Own#0003");
        f.agents.insert(&agent, &owner);
        let mr = create_with(&f, &author, &repository, &target, 0, &["Bot#0002"]).await;
        f.svc
            .review(
                Identity::user(&agent),
                mr.id.clone(),
                "approve".into(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                Vec::new(),
            )
            .await
            .unwrap();

        *f.agents.down.lock().unwrap() = true;
        let page = activity(&f, &author, "", 0).await.unwrap();
        assert_eq!(page.items.len(), 2);
        for event in &page.items {
            assert_eq!(
                event.actor_kind, ACTOR_UNKNOWN,
                "{}: no person without the parents lookup",
                event.kind
            );
            assert_eq!(event.agent_of_handle, None);
            assert!(!event.actor_handle.is_empty(), "the stored handle stays");
        }
        *f.agents.down.lock().unwrap() = false;

        *f.directory.down.lock().unwrap() = true;
        let page = activity(&f, &author, "", 0).await.unwrap();
        assert!(
            page.items.iter().all(|e| e.actor_kind == ACTOR_UNKNOWN),
            "no person without the handles lookup"
        );
        *f.directory.down.lock().unwrap() = false;

        // An actor accounts no longer knows, with a blank stored handle, is unknown and stays blank.
        sqlx::query(
            "INSERT INTO review.timeline_events (id, merge_request_id, kind, actor_id, actor_handle) \
             VALUES (gen_random_uuid(), $1::uuid, $2, $3, '')",
        )
        .bind(&mr.id)
        .bind(TIMELINE_CLOSED)
        .bind(&gone)
        .execute(&p)
        .await
        .unwrap();
        let page = activity(&f, &author, "", 0).await.unwrap();
        let closed = &page.items[0];
        assert_eq!(
            (
                closed.kind.as_str(),
                closed.actor_kind.as_str(),
                closed.actor_handle.as_str()
            ),
            (TIMELINE_CLOSED, ACTOR_UNKNOWN, "")
        );
        assert_eq!(page.items[1].actor_kind, ACTOR_AGENT);
    })
    .await;
}

#[tokio::test]
async fn the_keyset_splits_events_at_an_equal_created_at() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let author = user();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        let mr = create_with(&f, &author, &repository, &target, 0, &[]).await;
        // Three events at one instant after the opening, ordered only by id; `edited` is never shown.
        let at = "2100-01-01T00:00:00.000001Z";
        let prefix = format!("{:08x}", unique() as u32);
        for (id, kind) in [
            ("00000000-0000-4000-8000-000000000001", TIMELINE_READY),
            ("00000000-0000-4000-8000-000000000002", reviewapi::TIMELINE_EDITED),
            ("00000000-0000-4000-8000-000000000003", TIMELINE_CLOSED),
            ("00000000-0000-4000-8000-000000000004", TIMELINE_READY),
        ] {
            sqlx::query(
                "INSERT INTO review.timeline_events (id, merge_request_id, kind, actor_id, actor_handle, created_at) \
                 VALUES ($1::uuid, $2::uuid, $3, $4, 'Ann#0001', $5::timestamptz)",
            )
            .bind(id.replacen("00000000", &prefix, 1))
            .bind(&mr.id)
            .bind(kind)
            .bind(&author)
            .bind(at)
            .execute(&p)
            .await
            .unwrap();
        }
        let mut seen = Vec::new();
        let mut cursor = String::new();
        loop {
            let page = activity(&f, &author, &cursor, 1).await.unwrap();
            assert!(page.items.len() <= 1);
            seen.extend(page.items.into_iter().map(|e| (e.kind, e.at)));
            if page.next_cursor.is_empty() {
                break;
            }
            cursor = page.next_cursor;
        }
        let kinds: Vec<&str> = seen.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            kinds,
            vec![TIMELINE_READY, TIMELINE_CLOSED, TIMELINE_READY, TIMELINE_OPENED],
            "each once, by id at one instant"
        );
        assert!(seen[..3].iter().all(|(_, a)| a == at));
    })
    .await;
}

#[tokio::test]
async fn a_negative_limit_or_a_malformed_cursor_is_invalid() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let caller = user();
    assert_eq!(activity(&f, &caller, "", -1).await.unwrap_err().status, Status::Invalid);
    assert_eq!(
        activity(&f, &caller, "!!", 1).await.unwrap_err().status,
        Status::Invalid
    );
    assert_eq!(
        activity(&f, &caller, "", 0).await.unwrap(),
        reviewapi::ReviewActivityPage::default(),
        "reads nothing"
    );
}
