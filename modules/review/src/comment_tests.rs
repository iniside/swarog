//! `comment`, `resolve` and `review`: threads, verdicts, the close race and the tombstone refusal.

use super::*;

#[tokio::test]
async fn comment_stores_a_thread_and_emits_commented() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, reader) = (user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.authz.grant_write(&reader, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&reader, "Rex#0002");
        let mr = create_plain(&f, &author, &repository, &lore_id(), &target)
            .await
            .unwrap();
        let other = create_plain(&f, &author, &repository, &lore_id(), &target)
            .await
            .unwrap();

        let root = f
            .svc
            .comment(
                Identity::user(&reader),
                mr.id.clone(),
                "Why?".into(),
                "src/a.rs".into(),
                7,
                "new".into(),
                rev('c'),
                String::new(),
                String::new(),
                String::new(),
            )
            .await
            .unwrap();
        assert_eq!(
            (root.author_id.as_str(), root.author_handle.as_str()),
            (reader.as_str(), "Rex#0002")
        );
        assert_eq!(
            (root.file.as_str(), root.line, root.revision.clone(), root.resolved),
            ("src/a.rs", 7, rev('c'), 0)
        );
        assert_eq!(root.thread_root, "");
        // An uppercase spelling of the root names the same comment.
        let reply = comment_on(&f, &author, &mr.id, "Because.", &root.id.to_uppercase())
            .await
            .unwrap();
        assert_eq!(reply.thread_root, root.id);
        let view = f
            .svc
            .get(Identity::user(&reader), mr.id.clone(), String::new(), 0)
            .await
            .unwrap();
        assert_eq!(view.comments, vec![root.clone(), reply.clone()]);
        assert_eq!(view.merge_request.comment_count, 2, "the count holds the reply");
        assert_eq!(root.side, "new");
        assert_eq!(reply.side, "");

        let events = events_of(&p, "review.commented", &mr.id).await;
        assert_eq!(events.len(), 2);
        let first = events
            .iter()
            .find(|e| e["comment_id"] == root.id.as_str())
            .expect("the root's event");
        assert_eq!(first["repository"], repository.as_str());
        assert_eq!(first["title"], "Add the thing");
        assert_eq!(first["author_id"], author.as_str());
        assert_eq!(first["actor_id"], reader.as_str());
        assert_eq!(first["actor_handle"], "Rex#0002");
        assert_eq!(first["body"], "Why?");
        assert_eq!(first["file"], "src/a.rs");
        assert_eq!(first["line"], 7);
        assert_eq!(first["revision"], rev('c').as_str());
        assert_eq!(first["thread_root"], "");
        assert_eq!(first["side"], "new");
        let second = events
            .iter()
            .find(|e| e["comment_id"] == reply.id.as_str())
            .expect("the reply's event");
        assert_eq!(second["thread_root"], root.id.as_str());
        assert_eq!(second["actor_handle"], "Ann#0001");

        let foreign = comment_on(&f, &reader, &other.id, "Elsewhere", "").await.unwrap();
        let listed = f
            .svc
            .list(
                Identity::user(&reader),
                repository.clone(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                0,
                false,
            )
            .await
            .unwrap();
        let counts: Vec<(String, i64)> = listed.items.iter().map(|m| (m.id.clone(), m.comment_count)).collect();
        assert_eq!(
            counts,
            vec![(other.id.clone(), 1), (mr.id.clone(), 2)],
            "each row counts only its own comments"
        );
        let refused = [
            (foreign.id.clone(), NO_THREAD, "another merge request's comment"),
            (reply.id.clone(), REPLY_IS_NOT_A_THREAD, "a reply"),
            (ID.to_string(), NO_THREAD, "no comment"),
            ("not-a-uuid".to_string(), NO_THREAD, "not an id"),
        ];
        for (thread_root, msg, what) in refused {
            assert_err(
                comment_on(&f, &reader, &mr.id, "re", &thread_root).await,
                Status::Invalid,
                msg,
                what,
            );
        }
        let over = comment_on(&f, &reader, &mr.id, "re", &"a".repeat(reviewapi::MAX_ID_BYTES + 1)).await;
        assert_err(
            over,
            Status::Invalid,
            &id_over_cap("thread_root"),
            "an over-cap thread root",
        );
        assert_eq!(comment_count(&p, &mr.id).await, 2, "a refused reply writes nothing");
        assert_eq!(
            events_of(&p, "review.commented", &mr.id).await.len(),
            2,
            "a refused reply emits nothing"
        );
    })
    .await;
}

#[tokio::test]
async fn comment_refuses_bad_input_a_stranger_and_a_closed_or_merged_request() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, stranger) = (user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&stranger, "Sam#0003");
        let mr = create_plain(&f, &author, &repository, &lore_id(), &target)
            .await
            .unwrap();
        let who = Identity::user(&author);
        let cases: Vec<(String, String, i64, &str, String, &str)> = vec![
            (String::new(), String::new(), 0, "", String::new(), "an empty body"),
            (
                "b".repeat(MAX_BODY_BYTES + 1),
                String::new(),
                0,
                "",
                String::new(),
                "a body over the cap",
            ),
            ("a\0b".into(), String::new(), 0, "", String::new(), "a NUL in the body"),
            (
                "x".into(),
                "f".repeat(MAX_FILE_BYTES + 1),
                0,
                "",
                String::new(),
                "a file over the cap",
            ),
            ("x".into(), "a\0b".into(), 0, "", String::new(), "a NUL in the file"),
            ("x".into(), "src/a.rs".into(), -1, "", String::new(), "a negative line"),
            (
                "x".into(),
                String::new(),
                3,
                "new",
                String::new(),
                "a line without a file",
            ),
            (
                "x".into(),
                "src/a.rs".into(),
                3,
                "",
                String::new(),
                "a line without a side",
            ),
            (
                "x".into(),
                "src/a.rs".into(),
                3,
                "both",
                String::new(),
                "a line with an unknown side",
            ),
            (
                "x".into(),
                "src/a.rs".into(),
                3,
                "New",
                String::new(),
                "a side in another case",
            ),
            (
                "x".into(),
                "src/a.rs".into(),
                0,
                "old",
                String::new(),
                "a side without a line",
            ),
            (
                "x".into(),
                String::new(),
                0,
                "new",
                String::new(),
                "a side on a whole-request comment",
            ),
            (
                "x".into(),
                String::new(),
                0,
                "",
                "c".repeat(REVISION_LEN - 1),
                "a short revision",
            ),
            (
                "x".into(),
                String::new(),
                0,
                "",
                "C".repeat(REVISION_LEN),
                "an uppercase revision",
            ),
        ];
        for (body, file, line, side, revision, what) in cases {
            let result = f
                .svc
                .comment(
                    who.clone(),
                    mr.id.clone(),
                    body,
                    file,
                    line,
                    side.into(),
                    revision,
                    String::new(),
                    String::new(),
                    String::new(),
                )
                .await;
            assert_eq!(result.unwrap_err().status, Status::Invalid, "{what}");
        }
        let at_cap = f
            .svc
            .comment(
                who.clone(),
                mr.id.clone(),
                "b".repeat(MAX_BODY_BYTES),
                "f".repeat(MAX_FILE_BYTES),
                1,
                "old".into(),
                rev('d'),
                String::new(),
                String::new(),
                String::new(),
            )
            .await
            .expect("every field at its cap");
        assert_eq!(at_cap.side, "old");
        let on_new = f
            .svc
            .comment(
                who.clone(),
                mr.id.clone(),
                "x".into(),
                "src/a.rs".into(),
                2,
                "new".into(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
            )
            .await
            .expect("a line on the new side");
        assert_eq!(on_new.side, "new");
        let stored: Vec<String> =
            sqlx::query_scalar("SELECT side FROM review.comments WHERE merge_request_id = $1::uuid ORDER BY line")
                .bind(&mr.id)
                .fetch_all(&p)
                .await
                .unwrap();
        assert_eq!(stored, ["old", "new"]);
        let mut sides: Vec<String> = events_of(&p, "review.commented", &mr.id)
            .await
            .iter()
            .map(|e| e["side"].as_str().unwrap_or_default().to_string())
            .collect();
        sides.sort();
        assert_eq!(sides, ["new", "old"]);
        assert_eq!(comment_count(&p, &mr.id).await, 2);

        assert_err(
            comment_on(&f, &stranger, &mr.id, "x", "").await,
            Status::NotFound,
            NO_MERGE_REQUEST,
            "a stranger",
        );
        f.authz.set_mode(AuthzMode::Down);
        assert_eq!(
            comment_on(&f, &author, &mr.id, "x", "").await.unwrap_err().status,
            Status::Unavailable
        );
        let bad_side = f
            .svc
            .comment(
                who.clone(),
                mr.id.clone(),
                "x".into(),
                "src/a.rs".into(),
                3,
                "both".into(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
            )
            .await;
        assert_eq!(
            bad_side.unwrap_err().status,
            Status::Invalid,
            "the side is checked before the read"
        );
        f.authz.set_mode(AuthzMode::Up);
        for state in ["closed", "merged"] {
            set_state(&p, &mr.id, state).await;
            assert_err(
                comment_on(&f, &author, &mr.id, "x", "").await,
                Status::Conflict,
                NOT_OPEN,
                state,
            );
        }
        assert_eq!(comment_count(&p, &mr.id).await, 2);
        assert_eq!(events_of(&p, "review.commented", &mr.id).await.len(), 2);
    })
    .await;
}

#[tokio::test]
async fn a_tombstoned_repository_refuses_every_write_on_its_merge_request() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, reviewer) = (user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _purges = PURGES.lock().await;
        f.authz.grant_write(&author, &repository);
        f.authz.grant_write(&reviewer, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&reviewer, "Rex#0002");
        let mr = create_plain(&f, &author, &repository, &lore_id(), &target)
            .await
            .unwrap();
        let root = comment_on(&f, &author, &mr.id, "root", "").await.unwrap();
        sqlx::query("INSERT INTO review.purged_repositories (repository) VALUES ($1)")
            .bind(&repository)
            .execute(&p)
            .await
            .unwrap();

        let commented = comment_on(&f, &reviewer, &mr.id, "x", "").await;
        assert_err(commented, Status::NotFound, NO_MERGE_REQUEST, "comment");
        let resolved = f
            .svc
            .resolve(Identity::user(&author), mr.id.clone(), root.id.clone())
            .await;
        assert_err(resolved, Status::NotFound, NO_MERGE_REQUEST, "resolve");
        let reviewed = f
            .svc
            .review(
                Identity::user(&reviewer),
                mr.id.clone(),
                "approve".into(),
                "Fine".into(),
                String::new(),
                String::new(),
                String::new(),
                Vec::new(),
            )
            .await;
        assert_err(reviewed, Status::NotFound, NO_MERGE_REQUEST, "review");
        assert_err(
            mark(&f, &reviewer, &mr.id, "src/a.rs", &rev('d'), 1).await,
            Status::NotFound,
            NO_MERGE_REQUEST,
            "viewed",
        );
        let readied = f.svc.ready(Identity::user(&author), mr.id.clone()).await;
        assert_err(readied, Status::NotFound, NO_MERGE_REQUEST, "ready");
        let set = f
            .svc
            .set_reviewers(Identity::user(&author), mr.id.clone(), vec!["Rex#0002".into()])
            .await;
        assert_err(set, Status::NotFound, NO_MERGE_REQUEST, "set_reviewers");
        assert_err(
            f.svc.close(Identity::user(&reviewer), mr.id.clone()).await,
            Status::NotFound,
            NO_MERGE_REQUEST,
            "close",
        );
        set_state(&p, &mr.id, "closed").await;
        assert_err(
            f.svc.reopen(Identity::user(&reviewer), mr.id.clone()).await,
            Status::NotFound,
            NO_MERGE_REQUEST,
            "reopen",
        );
        set_state(&p, &mr.id, "open").await;
        for topic in ["review.updated", "review.closed", "review.reopened"] {
            assert!(
                events_of(&p, topic, &mr.id).await.is_empty(),
                "a refused write emits no {topic}"
            );
        }
        assert_eq!(comment_count(&p, &mr.id).await, 1, "a refused write adds no comment");
        assert_eq!(
            events_of(&p, "review.commented", &mr.id).await.len(),
            1,
            "a refused comment emits nothing"
        );
        assert!(
            events_of(&p, "review.reviewed", &mr.id).await.is_empty(),
            "a refused review emits nothing"
        );
        let view = f
            .svc
            .get(Identity::user(&author), mr.id.clone(), String::new(), 0)
            .await
            .unwrap();
        assert_eq!(view.comments[0].resolved, 0, "a refused resolve leaves the thread open");
        assert!(view.reviewers.is_empty(), "a refused review records no verdict");
        let viewed = viewed_page(&f, &reviewer, &mr.id, "", 0).await.unwrap();
        assert!(viewed.items.is_empty(), "a refused mark records no file");
    })
    .await;
}

/// The open check reads the state under the row lock: a close committed while the write waits on
/// that lock is seen, though the unlocked read before it saw the request open.
#[tokio::test]
async fn a_close_committed_while_a_comment_waits_on_the_row_lock_refuses_it() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let author = user();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        let mr = create_plain(&f, &author, &repository, &lore_id(), &target)
            .await
            .unwrap();

        let mut closing = p.begin().await.unwrap();
        let closer: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *closing)
            .await
            .unwrap();
        sqlx::query("UPDATE review.merge_requests SET state = 'closed' WHERE id = $1::uuid")
            .bind(&mr.id)
            .execute(&mut *closing)
            .await
            .unwrap();

        let commenting = {
            let svc = f.svc.clone();
            let (id, who) = (mr.id.clone(), Identity::user(&author));
            tokio::spawn(async move {
                svc.comment(
                    who,
                    id,
                    "x".into(),
                    String::new(),
                    0,
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                )
                .await
            })
        };
        wait_blocked_by(&p, closer, &commenting, "the comment").await;
        closing.commit().await.unwrap();

        assert_err(
            commenting.await.unwrap(),
            Status::Conflict,
            NOT_OPEN,
            "closed under the lock",
        );
        assert_eq!(comment_count(&p, &mr.id).await, 0);
        assert!(events_of(&p, "review.commented", &mr.id).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_failing_append_leaves_no_comment_or_review() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, good) = wired(&pool).await;
    let (_bad_ctx, bad) = wired_with_failing_bus(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, reviewer) = (user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        for f in [&good, &bad] {
            f.authz.grant_write(&author, &repository);
            f.authz.grant_write(&reviewer, &repository);
            f.directory.insert(&author, "Ann#0001");
            f.directory.insert(&reviewer, "Rex#0002");
        }
        let mr = create_plain(&good, &author, &repository, &lore_id(), &target)
            .await
            .unwrap();
        let commented = comment_on(&bad, &reviewer, &mr.id, "x", "").await;
        assert_eq!(
            commented.expect_err("the comment's append fails").status,
            Status::Internal
        );
        let reviewed = bad
            .svc
            .review(
                Identity::user(&reviewer),
                mr.id.clone(),
                "approve".into(),
                "Fine".into(),
                String::new(),
                String::new(),
                String::new(),
                Vec::new(),
            )
            .await;
        assert_eq!(
            reviewed.expect_err("the review's append fails").status,
            Status::Internal
        );
        assert_eq!(
            comment_count(&p, &mr.id).await,
            0,
            "the comment rolls back with its event"
        );
        let view = good
            .svc
            .get(Identity::user(&author), mr.id.clone(), String::new(), 0)
            .await
            .unwrap();
        assert!(view.reviewers.is_empty(), "the verdict rolls back with its event");
    })
    .await;
}

#[tokio::test]
async fn resolve_marks_a_thread_and_refuses_a_reply_or_a_foreign_comment() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, stranger) = (user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        let mr = create_plain(&f, &author, &repository, &lore_id(), &target)
            .await
            .unwrap();
        let other = create_plain(&f, &author, &repository, &lore_id(), &target)
            .await
            .unwrap();
        let root = comment_on(&f, &author, &mr.id, "root", "").await.unwrap();
        let reply = comment_on(&f, &author, &mr.id, "reply", &root.id).await.unwrap();
        let foreign = comment_on(&f, &author, &other.id, "foreign", "").await.unwrap();
        let who = Identity::user(&author);
        let resolve = |comment: String| f.svc.resolve(who.clone(), mr.id.clone(), comment);

        resolve(root.id.clone()).await.unwrap();
        resolve(root.id.clone())
            .await
            .expect("resolving a resolved thread is Ok");
        let view = f.svc.get(who.clone(), mr.id.clone(), String::new(), 0).await.unwrap();
        let resolved: Vec<i64> = view.comments.iter().map(|c| c.resolved).collect();
        assert_eq!(resolved, vec![1, 0], "only the thread's root carries the flag");

        assert_err(
            resolve(reply.id.clone()).await,
            Status::Invalid,
            REPLY_IS_NOT_A_THREAD,
            "a reply",
        );
        assert_err(
            resolve(foreign.id.clone()).await,
            Status::Invalid,
            NO_THREAD,
            "another merge request's comment",
        );
        assert_err(resolve(ID.to_string()).await, Status::Invalid, NO_THREAD, "no comment");
        let over = resolve("a".repeat(reviewapi::MAX_ID_BYTES + 1)).await;
        assert_err(over, Status::Invalid, &id_over_cap("comment_id"), "an over-cap id");
        let foreign_view = f
            .svc
            .get(who.clone(), other.id.clone(), String::new(), 0)
            .await
            .unwrap();
        assert_eq!(foreign_view.comments[0].resolved, 0);
        let by_stranger = f
            .svc
            .resolve(Identity::user(&stranger), mr.id.clone(), root.id.clone())
            .await;
        assert_err(by_stranger, Status::NotFound, NO_MERGE_REQUEST, "a stranger");
        for state in ["closed", "merged"] {
            set_state(&p, &mr.id, state).await;
            resolve(root.id.clone())
                .await
                .unwrap_or_else(|e| panic!("resolve when {state}: {}", e.msg));
        }
    })
    .await;
}

#[tokio::test]
async fn review_records_the_verdict_and_emits_reviewed() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, named, walk_in, stranger) = (user(), user(), user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        for who in [&author, &named, &walk_in] {
            f.authz.grant_write(who, &repository);
        }
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&named, "Rex#0002");
        f.directory.insert(&walk_in, "Max#0003");
        let mr = f
            .svc
            .create(
                Identity::user(&author),
                repository.clone(),
                lore_id(),
                target.clone(),
                "Add the thing".into(),
                String::new(),
                0,
                Vec::new(),
                vec!["Rex#0002".into()],
            )
            .await
            .unwrap();

        let approved = f
            .svc
            .review(
                Identity::user(&named),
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
        assert_eq!(
            (
                approved.user_id.as_str(),
                approved.handle.as_str(),
                approved.state.as_str()
            ),
            (named.as_str(), "Rex#0002", REVIEWER_APPROVED)
        );
        let changes = f
            .svc
            .review(
                Identity::user(&walk_in),
                mr.id.clone(),
                "request_changes".into(),
                "Needs tests".into(),
                String::new(),
                String::new(),
                String::new(),
                Vec::new(),
            )
            .await
            .unwrap();
        assert_eq!(
            (changes.handle.as_str(), changes.state.as_str()),
            ("Max#0003", REVIEWER_CHANGES_REQUESTED)
        );

        let view = f
            .svc
            .get(Identity::user(&author), mr.id.clone(), String::new(), 0)
            .await
            .unwrap();
        assert_eq!(
            view.reviewers,
            vec![approved.clone(), changes.clone()],
            "a walk-in joins after the named reviewers"
        );
        assert_eq!(view.approvals, 1);
        assert_eq!(view.comments.len(), 1);
        let stored = &view.comments[0];
        assert_eq!(
            (
                stored.author_id.as_str(),
                stored.body.as_str(),
                stored.thread_root.as_str()
            ),
            (walk_in.as_str(), "Needs tests", "")
        );

        assert!(
            events_of(&p, "review.commented", &mr.id).await.is_empty(),
            "a review body is no comment event"
        );
        let events = events_of(&p, "review.reviewed", &mr.id).await;
        assert_eq!(events.len(), 2);
        let plain = events
            .iter()
            .find(|e| e["actor_id"] == named.as_str())
            .expect("the approval's event");
        assert_eq!(
            (
                plain["verdict"].as_str(),
                plain["body"].as_str(),
                plain["comment_id"].as_str()
            ),
            (Some("approve"), Some(""), Some(""))
        );
        assert_eq!(plain["actor_handle"], "Rex#0002");
        assert_eq!(plain["author_id"], author.as_str());
        assert_eq!(plain["title"], "Add the thing");
        assert_eq!(plain["repository"], repository.as_str());
        let with_body = events
            .iter()
            .find(|e| e["actor_id"] == walk_in.as_str())
            .expect("the request's event");
        assert_eq!(with_body["verdict"], "request_changes");
        assert_eq!(with_body["body"], "Needs tests");
        assert_eq!(with_body["comment_id"], stored.id.as_str());

        let flipped = f
            .svc
            .review(
                Identity::user(&named),
                mr.id.clone(),
                "request_changes".into(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                Vec::new(),
            )
            .await
            .unwrap();
        assert_eq!(flipped.state, REVIEWER_CHANGES_REQUESTED);
        let view = f
            .svc
            .get(Identity::user(&author), mr.id.clone(), String::new(), 0)
            .await
            .unwrap();
        assert_eq!(
            view.reviewers.iter().map(|r| r.user_id.clone()).collect::<Vec<_>>(),
            vec![named.clone(), walk_in.clone()]
        );
        assert_eq!(view.approvals, 0);

        let who = Identity::user(&named);
        let own = f
            .svc
            .review(
                Identity::user(&author),
                mr.id.clone(),
                "approve".into(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                Vec::new(),
            )
            .await;
        assert_eq!(own.unwrap_err().status, Status::Invalid, "the author's own review");
        let bad_verdict = f
            .svc
            .review(
                who.clone(),
                mr.id.clone(),
                "lgtm".into(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                Vec::new(),
            )
            .await;
        assert_eq!(bad_verdict.unwrap_err().status, Status::Invalid);
        let long = f
            .svc
            .review(
                who.clone(),
                mr.id.clone(),
                "approve".into(),
                "b".repeat(MAX_BODY_BYTES + 1),
                String::new(),
                String::new(),
                String::new(),
                Vec::new(),
            )
            .await;
        assert_eq!(long.unwrap_err().status, Status::Invalid);
        let nul = f
            .svc
            .review(
                who.clone(),
                mr.id.clone(),
                "approve".into(),
                "a\0b".into(),
                String::new(),
                String::new(),
                String::new(),
                Vec::new(),
            )
            .await;
        assert_eq!(nul.unwrap_err().status, Status::Invalid);
        let by_stranger = f
            .svc
            .review(
                Identity::user(&stranger),
                mr.id.clone(),
                "approve".into(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                Vec::new(),
            )
            .await;
        assert_err(by_stranger, Status::NotFound, NO_MERGE_REQUEST, "a stranger");
        for state in ["closed", "merged"] {
            set_state(&p, &mr.id, state).await;
            let late = f
                .svc
                .review(
                    who.clone(),
                    mr.id.clone(),
                    "approve".into(),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    Vec::new(),
                )
                .await;
            assert_err(late, Status::Conflict, NOT_OPEN, state);
        }
        assert_eq!(events_of(&p, "review.reviewed", &mr.id).await.len(), 3);
    })
    .await;
}

#[tokio::test]
async fn review_records_the_head_time_and_round_of_each_verdict() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, rex, max) = (user(), user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        for who in [&author, &rex, &max] {
            f.authz.grant_write(who, &repository);
        }
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&rex, "Rex#0002");
        f.directory.insert(&max, "Max#0003");
        let mr = create_with(&f, &author, &repository, &target, 0, &["Rex#0002"]).await;
        let first_head = mr.source_head.clone();

        let approved = f
            .svc
            .review(
                Identity::user(&rex),
                mr.id.clone(),
                "approve".into(),
                String::new(),
                first_head.clone(),
                String::new(),
                String::new(),
                Vec::new(),
            )
            .await
            .unwrap();
        assert_eq!(
            (approved.reviewed_head.as_str(), approved.rounds, approved.current),
            (first_head.as_str(), 1, true)
        );
        assert!(!approved.reviewed_at.is_empty());
        let view = f
            .svc
            .get(Identity::user(&author), mr.id.clone(), String::new(), 0)
            .await
            .unwrap();
        assert_eq!(view.reviewers, vec![approved.clone()]);
        assert_eq!(view.approvals, 1);

        let stale = f
            .svc
            .review(
                Identity::user(&max),
                mr.id.clone(),
                "approve".into(),
                "Looks fine".into(),
                rev('f'),
                String::new(),
                String::new(),
                Vec::new(),
            )
            .await;
        assert_err(
            stale,
            Status::Conflict,
            HEAD_MOVED,
            "a head the merge request never had",
        );
        assert_eq!(
            ids(&f
                .svc
                .get(Identity::user(&author), mr.id.clone(), String::new(), 0)
                .await
                .unwrap()
                .reviewers),
            vec![rex.clone()]
        );
        assert_eq!(comment_count(&p, &mr.id).await, 0, "a refused review stores no body");
        assert_eq!(events_of(&p, "review.reviewed", &mr.id).await.len(), 1, "nor emits");

        let listed = set_list(&f, &author, &mr.id, &["Max#0003", "Rex#0002"]).await.unwrap();
        assert_eq!(listed[1], approved, "a kept reviewer keeps their head, time and rounds");
        let added = &listed[0];
        assert_eq!(
            (
                added.state.as_str(),
                added.reviewed_head.as_str(),
                added.reviewed_at.as_str(),
                added.rounds,
                added.current
            ),
            (REVIEWER_REQUESTED, "", "", 0, false),
        );

        super::merge_checks::push_by(&f, &p, &repository, &mr.source_branch, &first_head, &rev('d'), None).await;
        let view = f
            .svc
            .get(Identity::user(&author), mr.id.clone(), String::new(), 0)
            .await
            .unwrap();
        let after_push = &view.reviewers[1];
        assert_eq!(
            (
                after_push.state.as_str(),
                after_push.reviewed_head.as_str(),
                after_push.rounds,
                after_push.current
            ),
            (REVIEWER_APPROVED, first_head.as_str(), 1, false),
            "a push leaves the verdict at its head",
        );
        assert_eq!(view.approvals, 0, "an approval of an older head does not count");

        let old = f
            .svc
            .review(
                Identity::user(&rex),
                mr.id.clone(),
                "approve".into(),
                String::new(),
                first_head.clone(),
                String::new(),
                String::new(),
                Vec::new(),
            )
            .await;
        assert_err(old, Status::Conflict, HEAD_MOVED, "the head before the push");
        let second = f
            .svc
            .review(
                Identity::user(&rex),
                mr.id.clone(),
                "request_changes".into(),
                String::new(),
                rev('d'),
                String::new(),
                String::new(),
                Vec::new(),
            )
            .await
            .unwrap();
        assert_eq!(
            (
                second.state.as_str(),
                second.reviewed_head.as_str(),
                second.rounds,
                second.current
            ),
            (REVIEWER_CHANGES_REQUESTED, rev('d').as_str(), 2, true)
        );
        let unpinned = f
            .svc
            .review(
                Identity::user(&max),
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
        assert_eq!(
            (unpinned.reviewed_head.as_str(), unpinned.rounds, unpinned.current),
            (rev('d').as_str(), 1, true),
            "an empty head reviews the current one"
        );
        let view = f
            .svc
            .get(Identity::user(&author), mr.id.clone(), String::new(), 0)
            .await
            .unwrap();
        assert_eq!(view.reviewers, vec![unpinned, second]);
        assert_eq!(view.approvals, 1);
    })
    .await;
}

#[tokio::test]
async fn verdict_comment_persists_overwrites_and_clears_only_when_removed() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, rex, max) = (user(), user(), user());
    with_cleanup(&pool, vec![repository.clone()], async move {
        for who in [&author, &rex, &max] {
            f.authz.grant_write(who, &repository);
        }
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&rex, "Rex#0002");
        f.directory.insert(&max, "Max#0003");
        let mr = create_with(&f, &author, &repository, &target, 0, &["Rex#0002", "Max#0003"]).await;

        let first = f
            .svc
            .review(
                Identity::user(&rex),
                mr.id.clone(),
                "request_changes".into(),
                "Needs tests".into(),
                String::new(),
                String::new(),
                String::new(),
                Vec::new(),
            )
            .await
            .unwrap();
        assert_eq!(first.verdict_comment, "Needs tests");

        // Kept reviewer preserves verdict_comment; removed-then-re-added reviewer starts with "".
        let kept = set_list(&f, &author, &mr.id, &["Rex#0002"]).await.unwrap();
        assert_eq!(kept[0].verdict_comment, "Needs tests");
        let re_added = set_list(&f, &author, &mr.id, &["Max#0003"]).await.unwrap();
        assert_eq!(re_added[0].verdict_comment, "");
        let re_added_rex = set_list(&f, &author, &mr.id, &["Rex#0002", "Max#0003"]).await.unwrap();
        assert_eq!(
            re_added_rex[0].verdict_comment, "",
            "removed and re-added reviewer clears verdict_comment"
        );

        // Overwrite with non-empty, then overwrite with empty on re-review.
        let second = f
            .svc
            .review(
                Identity::user(&rex),
                mr.id.clone(),
                "request_changes".into(),
                "Still needs tests".into(),
                String::new(),
                String::new(),
                String::new(),
                Vec::new(),
            )
            .await
            .unwrap();
        assert_eq!(second.verdict_comment, "Still needs tests");
        let cleared = f
            .svc
            .review(
                Identity::user(&rex),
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
        assert_eq!(cleared.verdict_comment, "");
        let view = f
            .svc
            .get(Identity::user(&author), mr.id.clone(), String::new(), 0)
            .await
            .unwrap();
        assert_eq!(view.reviewers[0].verdict_comment, "");
    })
    .await;
}

#[tokio::test]
async fn resolve_sets_resolver_handle_once_and_preserves_it_on_idempotent_calls() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, rex) = (user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.authz.grant_write(&rex, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&rex, "Rex#0002");
        let mr = create_plain(&f, &author, &repository, &lore_id(), &target)
            .await
            .unwrap();
        let root = comment_on(&f, &author, &mr.id, "root", "").await.unwrap();
        assert_eq!(root.resolved_by_handle, "");

        f.svc
            .resolve(Identity::user(&rex), mr.id.clone(), root.id.clone())
            .await
            .unwrap();
        f.svc
            .resolve(Identity::user(&author), mr.id.clone(), root.id.clone())
            .await
            .unwrap();

        let view = f
            .svc
            .get(Identity::user(&author), mr.id.clone(), String::new(), 0)
            .await
            .unwrap();
        assert_eq!(view.comments[0].resolved, 1);
        assert_eq!(view.comments[0].resolved_by_handle, "Rex#0002");
        let stored: (Option<String>, String) =
            sqlx::query_as("SELECT resolved_by_id, resolved_by_handle FROM review.comments WHERE id = $1::uuid")
                .bind(&root.id)
                .fetch_one(&p)
                .await
                .unwrap();
        assert_eq!(stored, (Some(rex), "Rex#0002".to_string()));
    })
    .await;
}
