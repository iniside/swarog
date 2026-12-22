use reviewapi::{
    TimelineEvent, MAX_TIMELINE_LIMIT, TIMELINE_CLOSED, TIMELINE_EDITED, TIMELINE_MERGED, TIMELINE_OPENED,
    TIMELINE_OVERRIDDEN, TIMELINE_PUSHED, TIMELINE_READY, TIMELINE_REOPENED, TIMELINE_RESOLVED, TIMELINE_REVIEWED,
    TIMELINE_REVIEWERS,
};

use super::merge_checks::{pass, push_by, PASSES};
use super::purge::{user_deleted, with_purge_cleanup};
use super::*;
use crate::merge_checks::Outcome;
use crate::purge::MRS_PER_FIRE;

async fn all_timeline(f: &Fixture, caller: &str, merge_request_id: &str) -> Vec<TimelineEvent> {
    f.svc
        .timeline(
            Identity::user(caller),
            merge_request_id.to_string(),
            String::new(),
            MAX_TIMELINE_LIMIT,
        )
        .await
        .unwrap()
        .items
}

#[tokio::test]
async fn every_timeline_kind_is_recorded_in_tx() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (_bad_ctx, bad) = wired_with_failing_bus(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let (author, rex, max) = (user(), user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        for fixture in [&f, &bad] {
            for who in [&author, &rex, &max] {
                fixture.authz.grant_write(who, &repository);
            }
            fixture.directory.insert(&author, "Ann#0001");
            fixture.directory.insert(&rex, "Rex#0002");
            fixture.directory.insert(&max, "Max#0003");
            fixture.lore.repositories.lock().unwrap().push(repository.clone());
        }

        let mr = create_with(&f, &author, &repository, &target, 1, &[]).await;
        let _ = f.svc.ready(Identity::user(&author), mr.id.clone()).await.unwrap();
        let _ = f
            .svc
            .edit(Identity::user(&author), mr.id.clone(), "Updated".into(), "desc".into())
            .await
            .unwrap();
        let _ = f
            .svc
            .edit(Identity::user(&author), mr.id.clone(), "Updated".into(), "desc".into())
            .await
            .unwrap();
        let _ = set_list(&f, &author, &mr.id, &["Rex#0002", "Max#0003"]).await.unwrap();
        let _ = set_list(&f, &author, &mr.id, &["Max#0003", "Rex#0002"]).await.unwrap();
        let _ = set_list(&f, &author, &mr.id, &["Max#0003"]).await.unwrap();

        let pushed_head = rev('c');
        let mut tx = p.begin().await.unwrap();
        f.svc
            .store
            .track_push_tx(
                &mut tx,
                &repository,
                &mr.source_branch,
                &mr.source_head,
                &pushed_head,
                Some(&author),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();

        f.svc
            .review(
                Identity::user(&max),
                mr.id.clone(),
                "request_changes".into(),
                "needs fix".into(),
                pushed_head.clone(),
                String::new(),
                String::new(),
                Vec::new(),
            )
            .await
            .unwrap();
        f.svc
            .override_review(
                Identity::user(&author),
                mr.id.clone(),
                pushed_head.clone(),
                "hotfix".into(),
            )
            .await
            .unwrap();

        let file_comment = f
            .svc
            .comment(
                Identity::user(&max),
                mr.id.clone(),
                "nit".into(),
                "src/lib.rs".into(),
                12,
                reviewapi::SIDE_NEW.into(),
                pushed_head.clone(),
                String::new(),
                String::new(),
                String::new(),
            )
            .await
            .unwrap();
        let general_comment = comment_on(&f, &max, &mr.id, "general", "").await.unwrap();
        f.svc
            .resolve(Identity::user(&author), mr.id.clone(), file_comment.id.clone())
            .await
            .unwrap();
        f.svc
            .resolve(Identity::user(&author), mr.id.clone(), general_comment.id.clone())
            .await
            .unwrap();

        f.svc.close(Identity::user(&max), mr.id.clone()).await.unwrap();
        f.svc.reopen(Identity::user(&max), mr.id.clone()).await.unwrap();

        assert!(bad.svc.close(Identity::user(&author), mr.id.clone()).await.is_err());

        let _ = pass(&f, &repository).await;

        let merge_rev = rev('e');
        f.lore.merged.lock().unwrap().push(pushed_head.clone());
        f.lore
            .matches
            .lock()
            .unwrap()
            .insert(pushed_head.clone(), merge_rev.clone());
        push_by(&f, &p, &repository, &target, &rev('a'), &rev('d'), Some(&rex)).await;
        assert_eq!(
            pass(&f, &repository).await,
            vec![Outcome::Done {
                merged: 1,
                truncated: false
            }]
        );

        let items = all_timeline(&f, &author, &mr.id).await;
        let summary: Vec<(&str, &str, &str, &str)> = items
            .iter()
            .map(|e| {
                (
                    e.kind.as_str(),
                    e.actor_id.as_str(),
                    e.actor_handle.as_str(),
                    e.detail.as_str(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                (TIMELINE_OPENED, author.as_str(), "Ann#0001", ""),
                (TIMELINE_READY, author.as_str(), "Ann#0001", ""),
                (TIMELINE_EDITED, author.as_str(), "Ann#0001", ""),
                (TIMELINE_REVIEWERS, author.as_str(), "Ann#0001", "+Rex#0002,+Max#0003"),
                (TIMELINE_REVIEWERS, author.as_str(), "Ann#0001", "-Rex#0002"),
                (TIMELINE_PUSHED, author.as_str(), "", pushed_head.as_str()),
                (TIMELINE_REVIEWED, max.as_str(), "Max#0003", "request_changes"),
                (TIMELINE_OVERRIDDEN, author.as_str(), "Ann#0001", pushed_head.as_str()),
                (TIMELINE_RESOLVED, author.as_str(), "Ann#0001", "src/lib.rs"),
                (
                    TIMELINE_RESOLVED,
                    author.as_str(),
                    "Ann#0001",
                    general_comment.id.as_str()
                ),
                (TIMELINE_CLOSED, max.as_str(), "Max#0003", ""),
                (TIMELINE_REOPENED, max.as_str(), "Max#0003", ""),
                (TIMELINE_MERGED, rex.as_str(), "Rex#0002", merge_rev.as_str()),
            ],
        );
        let _ = source;
    })
    .await;
}

#[tokio::test]
async fn idempotent_resolve_writes_only_one_resolved_row() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, resolver) = (user(), user());
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.authz.grant_write(&resolver, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&resolver, "Rex#0002");
        let mr = create_plain(&f, &author, &repository, &lore_id(), &target)
            .await
            .unwrap();
        let thread = comment_on(&f, &author, &mr.id, "check this", "").await.unwrap();

        f.svc
            .resolve(Identity::user(&resolver), mr.id.clone(), thread.id.clone())
            .await
            .unwrap();
        f.svc
            .resolve(Identity::user(&author), mr.id.clone(), thread.id.clone())
            .await
            .unwrap();

        let items = all_timeline(&f, &author, &mr.id).await;
        let resolved: Vec<&TimelineEvent> = items.iter().filter(|e| e.kind == TIMELINE_RESOLVED).collect();
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].actor_id, resolver);
        assert_eq!(resolved[0].actor_handle, "Rex#0002");
        assert_eq!(resolved[0].detail, thread.id);
    })
    .await;
}

#[tokio::test]
async fn track_push_tx_writes_pushed_only_for_open_mrs_and_omits_purged_pusher() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let (author, active_pusher, gone_pusher) = (user(), user(), user());
    let p = pool.clone();
    with_purge_cleanup(&pool, vec![repository.clone()], vec![gone_pusher.clone()], async move {
        let _purges = PURGES.lock().await;
        f.authz.grant_write(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&active_pusher, "Act#0002");
        f.directory.insert(&gone_pusher, "Gus#0003");

        let closed_mr = create_plain(&f, &author, &repository, &source, &target).await.unwrap();
        f.svc
            .close(Identity::user(&author), closed_mr.id.clone())
            .await
            .unwrap();
        let open_mr = create_plain(&f, &author, &repository, &source, &target).await.unwrap();

        user_deleted(&f, &p, &gone_pusher).await;
        let mut sweep_tx = p.begin().await.unwrap();
        f.svc.sweep_purged(&mut sweep_tx, MRS_PER_FIRE).await.unwrap();
        sweep_tx.commit().await.unwrap();

        let head1 = rev('b');
        let mut tx = p.begin().await.unwrap();
        f.svc
            .store
            .track_push_tx(
                &mut tx,
                &repository,
                &source,
                &open_mr.source_head,
                &head1,
                Some(&active_pusher),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let head2 = rev('c');
        let mut tx = p.begin().await.unwrap();
        f.svc
            .store
            .track_push_tx(&mut tx, &repository, &source, &head1, &head2, Some(&gone_pusher))
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let closed_timeline = all_timeline(&f, &author, &closed_mr.id).await;
        assert!(
            closed_timeline.iter().all(|e| e.kind != TIMELINE_PUSHED),
            "closed MR gets no pushed row"
        );

        let open_timeline = all_timeline(&f, &author, &open_mr.id).await;
        let pushed: Vec<(&str, &str, &str)> = open_timeline
            .iter()
            .filter(|e| e.kind == TIMELINE_PUSHED)
            .map(|e| (e.actor_id.as_str(), e.actor_handle.as_str(), e.detail.as_str()))
            .collect();
        assert_eq!(
            pushed,
            vec![(active_pusher.as_str(), "", head1.as_str()), ("", "", head2.as_str()),],
        );
    })
    .await;
}

#[tokio::test]
async fn timeline_keyset_pagination_and_validation() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, outsider) = (user(), user());
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.directory.insert(&author, "Ann#0001");

        let mr = create_with(&f, &author, &repository, &target, 1, &[]).await;
        f.svc.ready(Identity::user(&author), mr.id.clone()).await.unwrap();
        f.svc
            .edit(Identity::user(&author), mr.id.clone(), "T1".into(), String::new())
            .await
            .unwrap();
        f.svc
            .edit(Identity::user(&author), mr.id.clone(), "T2".into(), String::new())
            .await
            .unwrap();
        f.svc.close(Identity::user(&author), mr.id.clone()).await.unwrap();
        f.svc.reopen(Identity::user(&author), mr.id.clone()).await.unwrap();

        let full = all_timeline(&f, &author, &mr.id).await;
        assert_eq!(full.len(), 6);

        let mut collected = Vec::new();
        let mut cursor = String::new();
        loop {
            let page = f
                .svc
                .timeline(Identity::user(&author), mr.id.clone(), cursor, 2)
                .await
                .unwrap();
            assert!(!page.items.is_empty());
            collected.extend(page.items);
            if page.next_cursor.is_empty() {
                break;
            }
            cursor = page.next_cursor;
        }
        assert_eq!(collected, full);

        assert_err(
            f.svc
                .timeline(Identity::user(&outsider), mr.id.clone(), String::new(), 0)
                .await,
            Status::NotFound,
            NO_MERGE_REQUEST,
            "unread repository",
        );
        assert_err(
            f.svc
                .timeline(Identity::user(&author), "not-a-uuid".into(), String::new(), 0)
                .await,
            Status::NotFound,
            NO_MERGE_REQUEST,
            "malformed uuid",
        );
        assert_err(
            f.svc
                .timeline(Identity::user(&author), "a".repeat(MAX_ID_BYTES + 1), String::new(), 0)
                .await,
            Status::Invalid,
            &id_over_cap("merge request id"),
            "oversized id",
        );
        assert_err(
            f.svc
                .timeline(Identity::user(&author), mr.id.clone(), "!!".into(), 0)
                .await,
            Status::Invalid,
            MALFORMED_CURSOR,
            "malformed cursor",
        );
        assert_err(
            f.svc
                .timeline(
                    Identity::user(&author),
                    mr.id.clone(),
                    "A".repeat(MAX_CURSOR_BYTES + 1),
                    0,
                )
                .await,
            Status::Invalid,
            &cursor_over_cap(MAX_CURSOR_BYTES),
            "oversized cursor",
        );
        assert_err(
            f.svc
                .timeline(Identity::user(&author), mr.id.clone(), String::new(), -1)
                .await,
            Status::Invalid,
            "limit",
            "negative limit",
        );

        let default_page = f
            .svc
            .timeline(Identity::user(&author), mr.id.clone(), String::new(), 0)
            .await
            .unwrap();
        assert_eq!(default_page.items, full);
        let over_page = f
            .svc
            .timeline(
                Identity::user(&author),
                mr.id.clone(),
                String::new(),
                MAX_TIMELINE_LIMIT + 50,
            )
            .await
            .unwrap();
        assert_eq!(over_page.items, full);
    })
    .await;
}

#[tokio::test]
async fn user_purge_clears_timeline_actor_on_non_authored_mrs_and_cascades_authored() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, repo_push_only, target) = (lore_id(), lore_id(), lore_id());
    let (author, gone) = (user(), user());
    let p = pool.clone();
    with_purge_cleanup(&pool, vec![repository.clone(), repo_push_only.clone()], vec![gone.clone()], async move {
        let _purges = PURGES.lock().await;
        f.authz.grant_write(&author, &repository);
        f.authz.grant_write(&author, &repo_push_only);
        f.authz.grant_write(&gone, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&gone, "Gus#0003");

        let authored_mr = create_plain(&f, &gone, &repository, &lore_id(), &target).await.unwrap();
        let other_mr = create_plain(&f, &author, &repository, &lore_id(), &target).await.unwrap();
        f.svc.review(Identity::user(&gone), other_mr.id.clone(), "approve".into(), String::new(), String::new(), String::new(), String::new(), Vec::new()).await.unwrap();
        f.svc.close(Identity::user(&gone), other_mr.id.clone()).await.unwrap();

        let push_mr = create_plain(&f, &author, &repo_push_only, &lore_id(), &target).await.unwrap();
        let mut tx = p.begin().await.unwrap();
        f.svc.store.track_push_tx(&mut tx, &repo_push_only, &push_mr.source_branch, &push_mr.source_head, &rev('b'), Some(&gone)).await.unwrap();
        tx.commit().await.unwrap();

        let before_count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM review.timeline_events WHERE merge_request_id = $1::uuid",
        )
        .bind(&authored_mr.id)
        .fetch_one(&p)
        .await
        .unwrap();
        assert_eq!(before_count, 1);

        user_deleted(&f, &p, &gone).await;
        let mut sweep_tx = p.begin().await.unwrap();
        f.svc.sweep_purged(&mut sweep_tx, MRS_PER_FIRE).await.unwrap();
        sweep_tx.commit().await.unwrap();

        let after_count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM review.timeline_events WHERE merge_request_id = $1::uuid",
        )
        .bind(&authored_mr.id)
        .fetch_one(&p)
        .await
        .unwrap();
        assert_eq!(after_count, 0, "authored MR timeline cascades on delete");

        let other_events = all_timeline(&f, &author, &other_mr.id).await;
        assert_eq!(other_events.len(), 3);
        assert_eq!((other_events[0].kind.as_str(), other_events[0].actor_id.as_str(), other_events[0].actor_handle.as_str()), (TIMELINE_OPENED, author.as_str(), "Ann#0001"));
        assert_eq!((other_events[1].kind.as_str(), other_events[1].actor_id.as_str(), other_events[1].actor_handle.as_str()), (TIMELINE_REVIEWED, "", ""));
        assert_eq!((other_events[2].kind.as_str(), other_events[2].actor_id.as_str(), other_events[2].actor_handle.as_str()), (TIMELINE_CLOSED, "", ""));

        let push_events = all_timeline(&f, &author, &push_mr.id).await;
        assert_eq!(push_events.len(), 2);
        assert_eq!((push_events[1].kind.as_str(), push_events[1].actor_id.as_str(), push_events[1].actor_handle.as_str()), (TIMELINE_PUSHED, "", ""));

        let remaining_nulls: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM review.timeline_events WHERE merge_request_id = ANY($1::uuid[]) AND actor_id IS NOT NULL AND actor_id = $2",
        )
        .bind([other_mr.id.as_str(), push_mr.id.as_str()])
        .bind(&gone)
        .fetch_one(&p)
        .await
        .unwrap();
        assert_eq!(remaining_nulls, 0);
    })
    .await;
}
