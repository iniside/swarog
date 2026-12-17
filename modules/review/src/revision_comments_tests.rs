use reviewapi::{
    RevisionComment, DEFAULT_PAGE_LIMIT, LORE_ID_LEN, MAX_BODY_BYTES, MAX_CURSOR_BYTES, MAX_FILE_BYTES, MAX_ID_BYTES,
    MAX_REVISION_COMMENTS_LIMIT, REVISION_LEN, SIDE_NEW, SIDE_OLD,
};

use super::purge::{
    handle_repositories, reader, repository_changed, sweep, tombstone, user_deleted, user_swept, with_purge_cleanup,
};
use super::*;
use crate::checks::{NO_REVISION_THREAD, REPLY_IS_NOT_A_THREAD};
use crate::purge::MRS_PER_FIRE;

async fn comment_rev(
    f: &Fixture,
    caller: &str,
    repository: &str,
    revision: &str,
    body: &str,
    at: (&str, i64, &str),
    thread_root: &str,
) -> Result<RevisionComment, Error> {
    f.svc
        .comment_revision(
            Identity::user(caller),
            repository.to_string(),
            revision.to_string(),
            body.to_string(),
            at.0.to_string(),
            at.1,
            at.2.to_string(),
            thread_root.to_string(),
        )
        .await
}

async fn rev_comment_count(pool: &PgPool, repository: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM review.revision_comments WHERE repository = $1")
        .bind(repository)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn revision_comments_round_trip_and_paginate_by_keyset() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let revision = rev('a');
    let other_revision = rev('b');
    let (alice, bob) = (user(), user());
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&alice, &repository);
        f.authz.grant_read(&bob, &repository);
        f.directory.insert(&alice, "Ann#0001");
        f.directory.insert(&bob, "Bob#0002");

        let general = comment_rev(
            &f,
            &alice,
            &repository,
            &revision,
            "Overall looks solid",
            ("", 0, ""),
            "",
        )
        .await
        .unwrap();
        assert_eq!(
            (
                general.repository.as_str(),
                general.revision.as_str(),
                general.author_id.as_str(),
                general.author_handle.as_str(),
                general.body.as_str(),
                general.file.as_str(),
                general.line,
                general.side.as_str(),
                general.thread_root.as_str(),
            ),
            (
                repository.as_str(),
                revision.as_str(),
                alice.as_str(),
                "Ann#0001",
                "Overall looks solid",
                "",
                0,
                "",
                "",
            ),
        );
        assert!(!general.created_at.is_empty());

        let file_level = comment_rev(
            &f,
            &bob,
            &repository,
            &revision,
            "Check imports",
            ("src/lib.rs", 0, ""),
            "",
        )
        .await
        .unwrap();
        let line_old = comment_rev(
            &f,
            &alice,
            &repository,
            &revision,
            "Removed check",
            ("src/lib.rs", 12, SIDE_OLD),
            "",
        )
        .await
        .unwrap();
        let line_new = comment_rev(
            &f,
            &bob,
            &repository,
            &revision,
            "Edge case here",
            ("src/lib.rs", 15, SIDE_NEW),
            "",
        )
        .await
        .unwrap();
        let reply = comment_rev(
            &f,
            &alice,
            &repository,
            &revision,
            "Fixed in next commit",
            ("", 0, ""),
            &line_new.id.to_uppercase(),
        )
        .await
        .unwrap();
        assert_eq!(reply.thread_root, line_new.id);

        let unrelated = comment_rev(&f, &alice, &repository, &other_revision, "Other rev", ("", 0, ""), "")
            .await
            .unwrap();

        let expected = vec![general, file_level, line_old, line_new, reply];
        let mut collected = Vec::new();
        let mut cursor = String::new();
        loop {
            let page = f
                .svc
                .revision_comments(Identity::user(&alice), repository.clone(), revision.clone(), cursor, 2)
                .await
                .unwrap();
            assert!(!page.items.is_empty());
            collected.extend(page.items);
            if page.next_cursor.is_empty() {
                break;
            }
            cursor = page.next_cursor;
        }
        assert_eq!(collected, expected);

        let default_page = f
            .svc
            .revision_comments(
                Identity::user(&bob),
                repository.clone(),
                revision.clone(),
                String::new(),
                0,
            )
            .await
            .unwrap();
        assert_eq!(default_page.items, expected);
        assert!(default_page.items.len() < DEFAULT_PAGE_LIMIT as usize);
        assert_eq!(default_page.next_cursor, "");

        let clamped_page = f
            .svc
            .revision_comments(
                Identity::user(&bob),
                repository.clone(),
                revision.clone(),
                String::new(),
                MAX_REVISION_COMMENTS_LIMIT + 50,
            )
            .await
            .unwrap();
        assert_eq!(clamped_page.items, expected);

        let other_page = f
            .svc
            .revision_comments(Identity::user(&alice), repository, other_revision, String::new(), 0)
            .await
            .unwrap();
        assert_eq!(other_page.items, vec![unrelated]);
    })
    .await;
}

#[tokio::test]
async fn revision_comment_refuses_bad_thread_roots() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repo_a, repo_b) = (lore_id(), lore_id());
    let (rev_1, rev_2) = (rev('1'), rev('2'));
    let author = user();
    let p = pool.clone();
    with_cleanup(&pool, vec![repo_a.clone(), repo_b.clone()], async move {
        f.authz.grant_read(&author, &repo_a);
        f.authz.grant_read(&author, &repo_b);
        f.directory.insert(&author, "Ann#0001");

        let root = comment_rev(&f, &author, &repo_a, &rev_1, "root", ("", 0, ""), "")
            .await
            .unwrap();
        let reply = comment_rev(&f, &author, &repo_a, &rev_1, "reply", ("", 0, ""), &root.id)
            .await
            .unwrap();
        let other_rev = comment_rev(&f, &author, &repo_a, &rev_2, "other rev", ("", 0, ""), "")
            .await
            .unwrap();
        let other_repo = comment_rev(&f, &author, &repo_b, &rev_1, "other repo", ("", 0, ""), "")
            .await
            .unwrap();

        let cases = [
            (&other_rev.id, NO_REVISION_THREAD, "cross-revision thread_root"),
            (&other_repo.id, NO_REVISION_THREAD, "cross-repository thread_root"),
            (&reply.id, REPLY_IS_NOT_A_THREAD, "nested reply-to-reply thread_root"),
            (&ID.to_string(), NO_REVISION_THREAD, "missing thread_root uuid"),
            (&"not-a-uuid".to_string(), NO_REVISION_THREAD, "non-uuid thread_root"),
        ];
        for (thread_root, msg, what) in cases {
            assert_err(
                comment_rev(&f, &author, &repo_a, &rev_1, "bad", ("", 0, ""), thread_root).await,
                Status::Invalid,
                msg,
                what,
            );
        }
        assert_err(
            comment_rev(
                &f,
                &author,
                &repo_a,
                &rev_1,
                "bad",
                ("", 0, ""),
                &"a".repeat(MAX_ID_BYTES + 1),
            )
            .await,
            Status::Invalid,
            &id_over_cap("thread_root"),
            "oversized thread_root",
        );
        assert_eq!(rev_comment_count(&p, &repo_a).await, 3);
    })
    .await;
}

#[tokio::test]
async fn revision_comment_ops_refuse_invalid_inputs_before_authz_and_not_found_on_unread_repo() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let revision = rev('c');
    let (reader_id, stranger) = (user(), user());
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_read(&reader_id, &repository);
        f.directory.insert(&reader_id, "Ann#0001");
        f.authz.set_mode(AuthzMode::Down);

        let bad_list_cases = [
            (
                "short-repo".to_string(),
                revision.clone(),
                String::new(),
                0,
                "bad repository id",
            ),
            (
                "A".repeat(LORE_ID_LEN),
                revision.clone(),
                String::new(),
                0,
                "uppercase repository id",
            ),
            (
                repository.clone(),
                "deadbeef".to_string(),
                String::new(),
                0,
                "short revision",
            ),
            (
                repository.clone(),
                "C".repeat(REVISION_LEN),
                String::new(),
                0,
                "uppercase revision",
            ),
            (
                repository.clone(),
                revision.clone(),
                "!!".to_string(),
                0,
                "malformed cursor",
            ),
            (
                repository.clone(),
                revision.clone(),
                "A".repeat(MAX_CURSOR_BYTES + 1),
                0,
                "oversized cursor",
            ),
            (
                repository.clone(),
                revision.clone(),
                String::new(),
                -1,
                "negative limit",
            ),
        ];
        for (repo, rev_sig, cursor, limit, what) in bad_list_cases {
            let err = f
                .svc
                .revision_comments(Identity::user(&reader_id), repo, rev_sig, cursor, limit)
                .await
                .unwrap_err();
            assert_eq!(err.status, Status::Invalid, "list {what}: {}", err.msg);
        }

        let bad_write_cases = [
            (
                "bad-repo".to_string(),
                revision.clone(),
                "hi".into(),
                String::new(),
                0,
                "",
                "bad repository id",
            ),
            (
                repository.clone(),
                "bad-rev".to_string(),
                "hi".into(),
                String::new(),
                0,
                "",
                "bad revision",
            ),
            (
                repository.clone(),
                revision.clone(),
                String::new(),
                String::new(),
                0,
                "",
                "empty body",
            ),
            (
                repository.clone(),
                revision.clone(),
                "b".repeat(MAX_BODY_BYTES + 1),
                String::new(),
                0,
                "",
                "over-cap body",
            ),
            (
                repository.clone(),
                revision.clone(),
                "a\0b".into(),
                String::new(),
                0,
                "",
                "NUL body",
            ),
            (
                repository.clone(),
                revision.clone(),
                "hi".into(),
                "f".repeat(MAX_FILE_BYTES + 1),
                0,
                "",
                "over-cap file",
            ),
            (
                repository.clone(),
                revision.clone(),
                "hi".into(),
                "a\0b".into(),
                0,
                "",
                "NUL file",
            ),
            (
                repository.clone(),
                revision.clone(),
                "hi".into(),
                "a.rs".into(),
                -1,
                "",
                "negative line",
            ),
            (
                repository.clone(),
                revision.clone(),
                "hi".into(),
                String::new(),
                4,
                SIDE_NEW,
                "line without file",
            ),
            (
                repository.clone(),
                revision.clone(),
                "hi".into(),
                "a.rs".into(),
                4,
                "",
                "line without side",
            ),
            (
                repository.clone(),
                revision.clone(),
                "hi".into(),
                "a.rs".into(),
                4,
                "both",
                "unknown side",
            ),
            (
                repository.clone(),
                revision.clone(),
                "hi".into(),
                "a.rs".into(),
                0,
                SIDE_OLD,
                "side without line",
            ),
        ];
        for (repo, rev_sig, body, file, line, side, what) in bad_write_cases {
            let err = comment_rev(&f, &reader_id, &repo, &rev_sig, &body, (&file, line, side), "")
                .await
                .unwrap_err();
            assert_eq!(err.status, Status::Invalid, "write {what}: {}", err.msg);
        }

        assert_eq!(
            f.svc
                .revision_comments(
                    Identity::user(&reader_id),
                    repository.clone(),
                    revision.clone(),
                    String::new(),
                    0
                )
                .await
                .unwrap_err()
                .status,
            Status::Unavailable,
        );
        assert_eq!(
            comment_rev(&f, &reader_id, &repository, &revision, "hi", ("", 0, ""), "")
                .await
                .unwrap_err()
                .status,
            Status::Unavailable,
        );

        f.authz.set_mode(AuthzMode::Up);
        assert_err(
            f.svc
                .revision_comments(
                    Identity::user(&stranger),
                    repository.clone(),
                    revision.clone(),
                    String::new(),
                    0,
                )
                .await,
            Status::NotFound,
            NO_REPOSITORY,
            "unread revision_comments",
        );
        assert_err(
            comment_rev(&f, &stranger, &repository, &revision, "hi", ("", 0, ""), "").await,
            Status::NotFound,
            NO_REPOSITORY,
            "unread comment_revision",
        );
    })
    .await;
}

#[tokio::test]
async fn repository_purge_deletes_revision_comments_and_generation_refuses_reregister_race() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, kept) = (lore_id(), lore_id());
    let revision = rev('d');
    let p = pool.clone();
    with_purge_cleanup(&pool, vec![repository.clone(), kept.clone()], Vec::new(), async move {
        let _purges = PURGES.lock().await;
        let author = reader(&f, &repository, "Ann#0001");
        f.authz.grant_read(&author, &kept);

        let root = comment_rev(&f, &author, &repository, &revision, "root", ("a.rs", 5, SIDE_NEW), "")
            .await
            .unwrap();
        comment_rev(&f, &author, &repository, &revision, "reply", ("", 0, ""), &root.id)
            .await
            .unwrap();
        let survivor = comment_rev(&f, &author, &kept, &revision, "kept", ("", 0, ""), "")
            .await
            .unwrap();

        repository_changed(&f, &p, &repository, lorehubevents::CHANGE_UNREGISTERED).await;
        assert_eq!(rev_comment_count(&p, &repository).await, 2);
        assert_err(
            comment_rev(&f, &author, &repository, &revision, "while pending", ("", 0, ""), "").await,
            Status::Unavailable,
            REPOSITORY_PURGING,
            "pending tombstone",
        );

        sweep(&f, &p, MRS_PER_FIRE).await;
        assert_eq!(rev_comment_count(&p, &repository).await, 0);
        assert_eq!(rev_comment_count(&p, &kept).await, 1);
        let kept_list = f
            .svc
            .revision_comments(
                Identity::user(&author),
                kept.clone(),
                revision.clone(),
                String::new(),
                0,
            )
            .await
            .unwrap();
        assert_eq!(kept_list.items, vec![survivor]);
        assert_err(
            comment_rev(&f, &author, &repository, &revision, "after sweep", ("", 0, ""), "").await,
            Status::NotFound,
            NO_REPOSITORY,
            "swept tombstone",
        );

        repository_changed(&f, &p, &repository, lorehubevents::CHANGE_REGISTERED).await;
        sweep(&f, &p, MRS_PER_FIRE).await;
        assert_eq!(tombstone(&p, &repository).await, None);

        let mut cycling = p.begin().await.unwrap();
        let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *cycling)
            .await
            .unwrap();
        f.svc.store.lock_repository_tx(&mut cycling, &repository).await.unwrap();
        let racer = f.clone();
        let (r, a, rev_sig) = (repository.clone(), author.clone(), revision.clone());
        let racing = tokio::spawn(async move { comment_rev(&racer, &a, &r, &rev_sig, "raced", ("", 0, ""), "").await });
        wait_blocked_by(&p, blocker, &racing, "comment_revision").await;
        f.svc
            .store
            .plant_purged_repository_tx(&mut cycling, &repository)
            .await
            .unwrap();
        f.svc
            .store
            .clear_after_sweep_tx(&mut cycling, &repository)
            .await
            .unwrap();
        f.svc.sweep_purged(&mut cycling, MRS_PER_FIRE).await.unwrap();
        cycling.commit().await.unwrap();

        assert_err(
            racing.await.unwrap(),
            Status::Unavailable,
            REPOSITORY_PURGING,
            "generation race",
        );
        assert_eq!(rev_comment_count(&p, &repository).await, 0);

        comment_rev(&f, &author, &repository, &revision, "fresh", ("", 0, ""), "")
            .await
            .unwrap();
        assert_eq!(rev_comment_count(&p, &repository).await, 1);
    })
    .await;
}

#[tokio::test]
async fn user_purge_clears_author_handle_on_revision_comments_and_refuses_new_ones() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let revision = rev('e');
    let p = pool.clone();
    let gone = user();
    with_purge_cleanup(&pool, vec![repository.clone()], vec![gone.clone()], async move {
        let _purges = PURGES.lock().await;
        f.authz.grant_read(&gone, &repository);
        f.directory.insert(&gone, "Gus#0003");
        let kept = reader(&f, &repository, "Ann#0001");

        let by_gone = comment_rev(
            &f,
            &gone,
            &repository,
            &revision,
            "still kept body",
            ("src/a.rs", 9, SIDE_OLD),
            "",
        )
        .await
        .unwrap();
        let by_kept = comment_rev(&f, &kept, &repository, &revision, "kept user", ("", 0, ""), "")
            .await
            .unwrap();
        assert_eq!(handle_repositories(&p, &gone).await, 1);

        user_deleted(&f, &p, &gone).await;
        assert!(sweep(&f, &p, MRS_PER_FIRE).await >= 1);
        assert!(user_swept(&p, &gone).await);
        assert_eq!(handle_repositories(&p, &gone).await, 0);

        let page = f
            .svc
            .revision_comments(
                Identity::user(&kept),
                repository.clone(),
                revision.clone(),
                String::new(),
                0,
            )
            .await
            .unwrap();
        assert_eq!(page.items.len(), 2);
        assert_eq!(
            (
                page.items[0].id.as_str(),
                page.items[0].author_id.as_str(),
                page.items[0].author_handle.as_str(),
                page.items[0].body.as_str(),
            ),
            (by_gone.id.as_str(), gone.as_str(), "", "still kept body"),
        );
        assert_eq!(
            (
                page.items[1].id.as_str(),
                page.items[1].author_id.as_str(),
                page.items[1].author_handle.as_str(),
            ),
            (by_kept.id.as_str(), kept.as_str(), "Ann#0001"),
        );

        assert_err(
            comment_rev(&f, &gone, &repository, &revision, "after purge", ("", 0, ""), "").await,
            Status::NotFound,
            NO_REPOSITORY,
            "purged user comment_revision",
        );
    })
    .await;
}
