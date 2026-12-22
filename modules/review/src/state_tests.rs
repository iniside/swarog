//! `ready`, `set_reviewers`, `close` and `reopen`: the state moves and the merge-vs-reopen race.

use super::*;

#[tokio::test]
async fn ready_clears_a_draft_and_refuses_a_stranger_a_non_draft_and_a_closed_or_merged_request() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, reader, outsider, named) = (user(), user(), user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.authz.grant_read(&reader, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&reader, "Rex#0002");
        f.directory.insert(&named, "Max#0003");
        f.authz.grant_write(&named, &repository);
        let mr = create_with(&f, &author, &repository, &target, 1, &["Max#0003"]).await;
        assert_eq!(mr.draft, 1);

        let stranger = f.svc.ready(Identity::user(&reader), mr.id.clone()).await;
        assert_err(
            stranger,
            Status::Forbidden,
            NOT_AUTHOR,
            "a reader who is not the author",
        );
        let unreadable = f.svc.ready(Identity::user(&outsider), mr.id.clone()).await;
        assert_err(
            unreadable,
            Status::NotFound,
            NO_MERGE_REQUEST,
            "no read on the repository",
        );
        assert!(
            events_of(&p, "review.updated", &mr.id).await.is_empty(),
            "a refused ready emits nothing"
        );

        let ready = f.svc.ready(Identity::user(&author), mr.id.clone()).await.unwrap();
        assert_eq!((ready.draft, ready.state.as_str()), (0, STATE_OPEN));
        let events = events_of(&p, "review.updated", &mr.id).await;
        assert_eq!(events.len(), 1, "ready emits one review.updated");
        assert_eq!(events[0]["change"], "ready");
        assert_eq!(events[0]["draft"], 0);
        assert_eq!(events[0]["actor_handle"], "Ann#0001");
        assert_eq!(strings(&events[0]["reviewer_ids"]), vec![named.clone()]);
        assert!(strings(&events[0]["added_reviewer_ids"]).is_empty());

        let again = f.svc.ready(Identity::user(&author), mr.id.clone()).await;
        assert_err(
            again,
            Status::Invalid,
            NOT_A_DRAFT,
            "ready on a request that is not a draft",
        );
        assert_eq!(
            events_of(&p, "review.updated", &mr.id).await.len(),
            1,
            "a refused ready emits nothing"
        );

        let draft = create_with(&f, &author, &repository, &target, 1, &[]).await;
        for state in ["closed", "merged"] {
            set_state(&p, &draft.id, state).await;
            let readied = f.svc.ready(Identity::user(&author), draft.id.clone()).await;
            assert_err(readied, Status::Conflict, NOT_OPEN, state);
            let set = set_list(&f, &author, &draft.id, &["Max#0003"]).await;
            assert_err(set, Status::Conflict, NOT_OPEN, state);
        }
        let view = f
            .svc
            .get(Identity::user(&author), draft.id.clone(), String::new(), 0)
            .await
            .unwrap();
        assert_eq!(view.merge_request.draft, 1, "a refused ready keeps the draft");
        assert!(view.reviewers.is_empty(), "a refused set_reviewers names nobody");
        assert!(events_of(&p, "review.updated", &draft.id).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn set_reviewers_replaces_the_list_and_keeps_a_staying_reviewers_state() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, rex, max, zed) = (user(), user(), user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        for who in [&author, &rex, &max, &zed] {
            f.authz.grant_write(who, &repository);
        }
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&rex, "Rex#0002");
        f.directory.insert(&max, "Max#0003");
        f.directory.insert(&zed, "Zed#0004");
        f.directory.insert(&user(), "a\0b#0005");
        let mr = create_with(&f, &author, &repository, &target, 0, &["Rex#0002"]).await;

        let stranger = set_list(&f, &rex, &mr.id, &["Max#0003"]).await;
        assert_err(
            stranger,
            Status::Forbidden,
            NOT_AUTHOR,
            "a reader who is not the author",
        );
        f.svc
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
        f.svc
            .review(
                Identity::user(&max),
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

        let own = set_list(&f, &author, &mr.id, &["Ann#0001"]).await;
        assert_err(own, Status::Invalid, "author", "the author's own handle");
        let twice = set_list(&f, &author, &mr.id, &["Zed#0004", "Zed#0004"]).await;
        assert_err(twice, Status::Invalid, "named twice", "a handle named twice");
        let unknown = set_list(&f, &author, &mr.id, &["Nobody#9999"]).await;
        assert_err(unknown, Status::Invalid, UNKNOWN_REVIEWER, "an unknown handle");
        let too_many: Vec<String> = (0..=MAX_REVIEWERS).map(|i| format!("Many#{i:04}")).collect();
        let too_many: Vec<&str> = too_many.iter().map(String::as_str).collect();
        let over = set_list(&f, &author, &mr.id, &too_many).await;
        assert_err(over, Status::Invalid, "at most", "more than MAX_REVIEWERS named");
        let nul = set_list(&f, &author, &mr.id, &["a\0b#0005"]).await;
        assert_err(
            nul,
            Status::Invalid,
            "a reviewer handle must not contain a NUL byte",
            "a NUL in a handle",
        );
        assert!(
            events_of(&p, "review.updated", &mr.id).await.is_empty(),
            "a refused list emits nothing"
        );

        // Max walked in by review and stays with their verdict; Rex is left out; Zed is new.
        let set = set_list(&f, &author, &mr.id, &["Max#0003", "Zed#0004"]).await.unwrap();
        let states: Vec<(&str, &str)> = set.iter().map(|r| (r.user_id.as_str(), r.state.as_str())).collect();
        assert_eq!(
            states,
            vec![
                (max.as_str(), REVIEWER_CHANGES_REQUESTED),
                (zed.as_str(), REVIEWER_REQUESTED)
            ]
        );
        let view = f
            .svc
            .get(Identity::user(&author), mr.id.clone(), String::new(), 0)
            .await
            .unwrap();
        assert_eq!(view.reviewers, set, "get answers the list set_reviewers answered");
        assert_eq!(view.approvals, 0, "a reviewer left out loses their approval");
        let events = events_of(&p, "review.updated", &mr.id).await;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["change"], "reviewers");
        assert_eq!(strings(&events[0]["reviewer_ids"]), vec![max.clone(), zed.clone()]);
        assert_eq!(strings(&events[0]["added_reviewer_ids"]), vec![zed.clone()]);

        let same = set_list(&f, &author, &mr.id, &["Zed#0004", "Max#0003"]).await.unwrap();
        assert_eq!(
            ids(&same),
            vec![max.clone(), zed.clone()],
            "the same reviewers change nothing"
        );
        assert_eq!(
            events_of(&p, "review.updated", &mr.id).await.len(),
            1,
            "an unchanged list emits nothing"
        );

        let cleared = set_list(&f, &author, &mr.id, &[]).await.unwrap();
        assert!(cleared.is_empty(), "[] clears every reviewer");
        let view = f
            .svc
            .get(Identity::user(&author), mr.id.clone(), String::new(), 0)
            .await
            .unwrap();
        assert!(view.reviewers.is_empty(), "the walk-in reviewer is cleared too");
        let events = events_of(&p, "review.updated", &mr.id).await;
        assert_eq!(events.len(), 2);
        assert!(strings(&events[1]["reviewer_ids"]).is_empty());
    })
    .await;
}

#[tokio::test]
async fn close_and_reopen_move_the_state_and_refuse_a_merged_or_duplicate_request() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let (author, reader, outsider) = (user(), user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.authz.grant_write(&reader, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&reader, "Rex#0002");
        let mr = create_plain(&f, &author, &repository, &source, &target).await.unwrap();

        let unreadable = f.svc.close(Identity::user(&outsider), mr.id.clone()).await;
        assert_err(
            unreadable,
            Status::NotFound,
            NO_MERGE_REQUEST,
            "no read on the repository",
        );
        let reopen_open = f.svc.reopen(Identity::user(&reader), mr.id.clone()).await;
        assert_err(reopen_open, Status::Conflict, NOT_CLOSED, "reopen of an open request");

        let closed = f.svc.close(Identity::user(&reader), mr.id.clone()).await.unwrap();
        assert_eq!(closed.state, "closed", "anyone with read closes");
        assert_eq!(closed.closed_by_handle, "Rex#0002");
        assert!(!closed.closed_at.is_empty());
        assert_eq!(
            closed_by(&p, &mr.id).await,
            (Some(reader.clone()), "Rex#0002".to_string(), true)
        );
        let read = f
            .svc
            .get(Identity::user(&author), mr.id.clone(), String::new(), 0)
            .await
            .unwrap();
        assert_eq!(
            (read.merge_request.closed_by_handle, read.merge_request.closed_at),
            ("Rex#0002".to_string(), closed.closed_at.clone())
        );
        let events = events_of(&p, "review.closed", &mr.id).await;
        assert_eq!(events.len(), 1);
        assert_eq!(
            (events[0]["actor_id"].as_str(), events[0]["actor_handle"].as_str()),
            (Some(reader.as_str()), Some("Rex#0002"))
        );
        let twice = f.svc.close(Identity::user(&author), mr.id.clone()).await;
        assert_err(twice, Status::Conflict, NOT_OPEN, "close of a closed request");

        let second = create_plain(&f, &author, &repository, &source, &target).await.unwrap();
        let duplicate = f.svc.reopen(Identity::user(&reader), mr.id.clone()).await;
        assert_err(
            duplicate,
            Status::Conflict,
            OPEN_EXISTS,
            "reopen beside an open request for the same branches",
        );
        assert!(
            events_of(&p, "review.reopened", &mr.id).await.is_empty(),
            "a refused reopen emits nothing"
        );
        f.svc.close(Identity::user(&author), second.id.clone()).await.unwrap();

        let reopened = f.svc.reopen(Identity::user(&reader), mr.id.clone()).await.unwrap();
        assert_eq!(reopened.state, STATE_OPEN);
        assert_eq!(
            (reopened.closed_by_handle.as_str(), reopened.closed_at.as_str()),
            ("", ""),
            "a reopen clears closed-by"
        );
        assert_eq!(closed_by(&p, &mr.id).await, (None, String::new(), false));
        assert_eq!(events_of(&p, "review.reopened", &mr.id).await.len(), 1);

        set_state(&p, &mr.id, "merged").await;
        *f.lore.unavailable.lock().unwrap() = true;
        let reopen_merged = f.svc.reopen(Identity::user(&author), mr.id.clone()).await;
        assert_err(
            reopen_merged,
            Status::Conflict,
            MERGED_IS_FINAL,
            "reopen of a merged request, lorehub down or not",
        );
        let close_merged = f.svc.close(Identity::user(&author), mr.id.clone()).await;
        assert_err(close_merged, Status::Conflict, NOT_OPEN, "close of a merged request");
        assert_eq!(
            events_of(&p, "review.reopened", &mr.id).await.len(),
            1,
            "a refused reopen emits nothing"
        );
        assert_eq!(
            events_of(&p, "review.closed", &mr.id).await.len(),
            1,
            "a refused close emits nothing"
        );
    })
    .await;
}

/// `reopen` takes the same row lock as `close` and every other write: a merge committed while the
/// reopen waits on that lock is seen, though the unlocked read before it saw the request closed.
#[tokio::test]
async fn a_merge_committed_while_a_reopen_waits_on_the_row_lock_refuses_it() {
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
        f.svc.close(Identity::user(&author), mr.id.clone()).await.unwrap();

        let mut merging = p.begin().await.unwrap();
        let merger: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *merging)
            .await
            .unwrap();
        sqlx::query("UPDATE review.merge_requests SET state = 'merged' WHERE id = $1::uuid")
            .bind(&mr.id)
            .execute(&mut *merging)
            .await
            .unwrap();

        let reopening = {
            let svc = f.svc.clone();
            let (id, who) = (mr.id.clone(), Identity::user(&author));
            tokio::spawn(async move { svc.reopen(who, id).await })
        };
        wait_blocked_by(&p, merger, &reopening, "the reopen").await;
        merging.commit().await.unwrap();

        assert_err(
            reopening.await.unwrap(),
            Status::Conflict,
            MERGED_IS_FINAL,
            "merged under the lock",
        );
        assert!(events_of(&p, "review.reopened", &mr.id).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_failing_append_leaves_the_state_the_draft_and_the_reviewers() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, good) = wired(&pool).await;
    let (_bad_ctx, bad) = wired_with_failing_bus(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, rex) = (user(), user());
    with_cleanup(&pool, vec![repository.clone()], async move {
        for f in [&good, &bad] {
            f.authz.grant_write(&author, &repository);
            f.authz.grant_write(&rex, &repository);
            f.directory.insert(&author, "Ann#0001");
            f.directory.insert(&rex, "Rex#0002");
        }
        let mr = create_with(&good, &author, &repository, &target, 1, &[]).await;
        let readied = bad.svc.ready(Identity::user(&author), mr.id.clone()).await;
        assert_eq!(readied.expect_err("the ready's append fails").status, Status::Internal);
        let set = set_list(&bad, &author, &mr.id, &["Rex#0002"]).await;
        assert_eq!(
            set.expect_err("the set_reviewers' append fails").status,
            Status::Internal
        );
        let closed = bad.svc.close(Identity::user(&author), mr.id.clone()).await;
        assert_eq!(closed.expect_err("the close's append fails").status, Status::Internal);
        let view = good
            .svc
            .get(Identity::user(&author), mr.id.clone(), String::new(), 0)
            .await
            .unwrap();
        assert_eq!(
            (view.merge_request.state.as_str(), view.merge_request.draft),
            (STATE_OPEN, 1)
        );
        assert!(view.reviewers.is_empty(), "the reviewer list rolls back with its event");

        good.svc.close(Identity::user(&author), mr.id.clone()).await.unwrap();
        let reopened = bad.svc.reopen(Identity::user(&author), mr.id.clone()).await;
        assert_eq!(
            reopened.expect_err("the reopen's append fails").status,
            Status::Internal
        );
        let view = good
            .svc
            .get(Identity::user(&author), mr.id.clone(), String::new(), 0)
            .await
            .unwrap();
        assert_eq!(
            view.merge_request.state, "closed",
            "the reopen rolls back with its event"
        );
    })
    .await;
}
