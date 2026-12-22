//! `create` and `get`: the stored request, its number, its event, the refusals and the comment paging.

use lorehubapi::UNKNOWN_BRANCH;

use super::*;

#[tokio::test]
async fn create_stores_the_request_and_emits_opened_in_one_transaction() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let (author, bob) = (user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&bob, "Bob#0002");
        f.authz.grant_write(&bob, &repository);
        let mr = f
            .svc
            .create(
                Identity::user(&author),
                repository.clone(),
                source.clone(),
                target.clone(),
                "Add the thing".to_string(),
                "Why".to_string(),
                1,
                vec!["ui".to_string()],
                vec!["bob#0002".to_string()],
            )
            .await
            .unwrap();
        assert_eq!(mr.state, STATE_OPEN);
        assert_eq!(mr.draft, 1);
        assert_eq!(mr.source_head, head_of(&source));
        assert_eq!(mr.base_head, head_of(&target));
        assert_eq!(mr.author_id, author);
        assert_eq!(mr.author_handle, "Ann#0001");
        assert_eq!(mr.labels, vec!["ui".to_string()]);

        let view = f
            .svc
            .get(Identity::user(&author), mr.id.clone(), String::new(), 0)
            .await
            .unwrap();
        assert_eq!(view.merge_request, mr);
        assert_eq!(view.reviewers.len(), 1);
        assert_eq!(view.reviewers[0].user_id, bob);
        assert_eq!(view.reviewers[0].handle, "Bob#0002");
        assert_eq!(view.reviewers[0].state, REVIEWER_REQUESTED);
        assert_eq!(view.approvals, 0);
        assert!(view.comments.is_empty() && view.next_cursor.is_empty());

        let events = opened_events(&p, &repository).await;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["merge_request_id"], mr.id.as_str());
        assert_eq!(events[0]["author_handle"], "Ann#0001");
        assert_eq!(
            events[0]["description"], "Why",
            "the Opened carries the row's description"
        );
        assert_eq!(events[0]["reviewer_ids"], serde_json::json!([bob]));
    })
    .await;
}

#[tokio::test]
async fn numbers_increase_across_repositories_and_ride_every_event() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (first, second, target) = (lore_id(), lore_id(), lore_id());
    let (author, bob) = (user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![first.clone(), second.clone()], async move {
        for repository in [&first, &second] {
            f.authz.grant_write(&author, repository);
            f.authz.grant_write(&bob, repository);
        }
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&bob, "Bob#0002");
        let a1 = create_plain(&f, &author, &first, &lore_id(), &target).await.unwrap();
        let b1 = create_plain(&f, &author, &second, &lore_id(), &target).await.unwrap();
        let a2 = create_plain(&f, &author, &first, &lore_id(), &target).await.unwrap();
        assert!(
            0 < a1.number && a1.number < b1.number && b1.number < a2.number,
            "one sequence for every repository: {a1:?} {b1:?} {a2:?}"
        );
        let view = f
            .svc
            .get(Identity::user(&author), a2.id.clone(), String::new(), 0)
            .await
            .unwrap();
        assert_eq!(view.merge_request.number, a2.number);

        let mut opened: Vec<(String, i64)> = opened_events(&p, &first)
            .await
            .iter()
            .map(|e| {
                (
                    e["merge_request_id"].as_str().unwrap().to_string(),
                    e["number"].as_i64().unwrap(),
                )
            })
            .collect();
        opened.sort_by_key(|(_, n)| *n);
        assert_eq!(opened, vec![(a1.id.clone(), a1.number), (a2.id.clone(), a2.number)]);

        f.svc
            .edit(
                Identity::user(&author),
                a2.id.clone(),
                "Renamed".to_string(),
                String::new(),
            )
            .await
            .unwrap();
        comment_on(&f, &bob, &a2.id, "Looks right", "").await.unwrap();
        f.svc
            .review(
                Identity::user(&bob),
                a2.id.clone(),
                reviewapi::VERDICT_APPROVE.to_string(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                Vec::new(),
            )
            .await
            .unwrap();
        f.svc.close(Identity::user(&author), a2.id.clone()).await.unwrap();
        f.svc.reopen(Identity::user(&author), a2.id.clone()).await.unwrap();
        for topic in [
            "review.updated",
            "review.commented",
            "review.reviewed",
            "review.closed",
            "review.reopened",
        ] {
            let events = events_of(&p, topic, &a2.id).await;
            assert_eq!(events.len(), 1, "{topic}");
            assert_eq!(
                events[0]["number"].as_i64(),
                Some(a2.number),
                "{topic} carries the number"
            );
        }
    })
    .await;
}

#[tokio::test]
async fn a_failing_append_leaves_no_merge_request() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired_with_failing_bus(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let author = user();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        let e = create_plain(&f, &author, &repository, &source, &target)
            .await
            .unwrap_err();
        assert_eq!(e.status, Status::Internal, "{}", e.msg);
        assert_eq!(
            rows_in(&p, &repository).await,
            0,
            "the insert must roll back with its event"
        );
        assert!(opened_events(&p, &repository).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_repository_the_caller_cannot_read_is_not_found() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let (author, stranger, admin) = (user(), user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.authz.grant_global_read(&admin);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&stranger, "Sam#0003");

        assert_err(
            create_plain(&f, &stranger, &repository, &source, &target).await,
            Status::NotFound,
            NO_REPOSITORY,
            "create",
        );
        assert_eq!(rows_in(&p, &repository).await, 0);
        let mr = create_plain(&f, &author, &repository, &source, &target).await.unwrap();

        let list = f
            .svc
            .list(
                Identity::user(&stranger),
                repository.clone(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                0,
                false,
            )
            .await;
        assert_err(list, Status::NotFound, NO_REPOSITORY, "list");
        // The same answer as a merge request that does not exist: no oracle.
        let get = f
            .svc
            .get(Identity::user(&stranger), mr.id.clone(), String::new(), 0)
            .await;
        assert_err(get, Status::NotFound, NO_MERGE_REQUEST, "get");
        let missing = f
            .svc
            .get(Identity::user(&author), ID.to_string(), String::new(), 0)
            .await;
        assert_err(missing, Status::NotFound, NO_MERGE_REQUEST, "get unknown");

        // A global read is enough.
        let page = f
            .svc
            .list(
                Identity::user(&admin),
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
        assert_eq!(page.items, vec![mr.clone()]);
        f.svc
            .get(Identity::user(&admin), mr.id.clone(), String::new(), 0)
            .await
            .unwrap();
    })
    .await;
}

#[tokio::test]
async fn authz_down_or_undeclared_is_unavailable() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let author = user();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        let mr = create_plain(&f, &author, &repository, &source, &target).await.unwrap();
        let other = lore_id();
        for mode in [AuthzMode::Down, AuthzMode::Undeclared] {
            f.authz.set_mode(mode);
            let who = Identity::user(&author);
            let created = create_plain(&f, &author, &repository, &other, &target).await;
            assert_eq!(created.unwrap_err().status, Status::Unavailable);
            let listed = f
                .svc
                .list(
                    who.clone(),
                    repository.clone(),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    0,
                    false,
                )
                .await;
            assert_eq!(listed.unwrap_err().status, Status::Unavailable);
            let across = f
                .svc
                .list(
                    who.clone(),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    0,
                    false,
                )
                .await;
            assert_eq!(across.unwrap_err().status, Status::Unavailable);
            let got = f.svc.get(who, mr.id.clone(), String::new(), 0).await;
            assert_eq!(got.unwrap_err().status, Status::Unavailable);
        }
        assert_eq!(rows_in(&p, &repository).await, 1);
    })
    .await;
}

#[tokio::test]
async fn a_second_open_request_for_the_same_branches_is_conflict() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let (author, other) = (user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        for who in [&author, &other] {
            f.authz.grant_write(who, &repository);
        }
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&other, "Oli#0004");
        create_plain(&f, &author, &repository, &source, &target).await.unwrap();
        // Another author does not make it a different request.
        assert_err(
            create_plain(&f, &other, &repository, &source, &target).await,
            Status::Conflict,
            OPEN_EXISTS,
            "repeat",
        );
        // The reverse direction is a different request.
        create_plain(&f, &author, &repository, &target, &source).await.unwrap();
        assert_eq!(rows_in(&p, &repository).await, 2);
        assert_eq!(opened_events(&p, &repository).await.len(), 2);
    })
    .await;
}

/// What, the refusal's message, title, description, draft, labels and reviewers of one refused
/// `create`.
type CreateCase = (&'static str, String, String, String, i64, Vec<String>, Vec<String>);

#[tokio::test]
async fn malformed_ids_same_branch_and_bounds_are_invalid() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let author = user();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        let same = create_plain(&f, &author, &repository, &source, &source).await;
        assert_err(same, Status::Invalid, "must differ", "source == target");
        for bad in [repository.to_uppercase(), repository[1..].to_string(), String::new()] {
            let refused = create_plain(&f, &author, &bad, &source, &target).await;
            assert_err(
                refused,
                Status::Invalid,
                "repository must be",
                &format!("repository {bad}"),
            );
            let refused = create_plain(&f, &author, &repository, &bad, &target).await;
            assert_err(
                refused,
                Status::Invalid,
                "source_branch must be",
                &format!("source {bad}"),
            );
            let refused = create_plain(&f, &author, &repository, &source, &bad).await;
            assert_err(
                refused,
                Status::Invalid,
                "target_branch must be",
                &format!("target {bad}"),
            );
        }

        // Every reviewer handle is a known writer, so only a bound can refuse them.
        let handles: Vec<String> = (0..=MAX_REVIEWERS).map(|i| format!("Rev{i}#{i:04}")).collect();
        let long_handle = "h".repeat(MAX_HANDLE_BYTES + 1);
        let nul_handle = "a\0b#0001".to_string();
        for handle in handles.iter().chain([&long_handle, &nul_handle]) {
            let reviewer = user();
            f.directory.insert(&reviewer, handle);
            f.authz.grant_global_read(&reviewer);
            f.authz.grant_action(&reviewer, None, lorehubapi::WRITE_ACTION);
        }
        let ok_title = "t".to_string();
        let label = |n: usize| (0..n).map(|i| format!("l{i}")).collect::<Vec<_>>();
        let cases: Vec<CreateCase> = vec![
            (
                "empty title",
                "title must be".into(),
                String::new(),
                String::new(),
                0,
                vec![],
                vec![],
            ),
            (
                "long title",
                "title must be".into(),
                "t".repeat(MAX_TITLE_BYTES + 1),
                String::new(),
                0,
                vec![],
                vec![],
            ),
            (
                "long description",
                "description exceeds".into(),
                ok_title.clone(),
                "d".repeat(MAX_DESCRIPTION_BYTES + 1),
                0,
                vec![],
                vec![],
            ),
            (
                "draft 2",
                "draft must be".into(),
                ok_title.clone(),
                String::new(),
                2,
                vec![],
                vec![],
            ),
            (
                "draft -1",
                "draft must be".into(),
                ok_title.clone(),
                String::new(),
                -1,
                vec![],
                vec![],
            ),
            (
                "too many labels",
                format!("at most {MAX_LABELS} labels"),
                ok_title.clone(),
                String::new(),
                0,
                label(MAX_LABELS + 1),
                vec![],
            ),
            (
                "empty label",
                "a label must be".into(),
                ok_title.clone(),
                String::new(),
                0,
                vec![String::new()],
                vec![],
            ),
            (
                "long label",
                "a label must be".into(),
                ok_title.clone(),
                String::new(),
                0,
                vec!["l".repeat(MAX_LABEL_BYTES + 1)],
                vec![],
            ),
            (
                "repeated label",
                "a label is repeated".into(),
                ok_title.clone(),
                String::new(),
                0,
                vec!["a".into(), "a".into()],
                vec![],
            ),
            (
                "too many reviewers",
                format!("at most {MAX_REVIEWERS} reviewers"),
                ok_title.clone(),
                String::new(),
                0,
                vec![],
                handles.clone(),
            ),
            (
                "long handle",
                "a reviewer handle exceeds".into(),
                ok_title.clone(),
                String::new(),
                0,
                vec![],
                vec![long_handle.clone()],
            ),
            (
                "NUL handle",
                "a reviewer handle must not contain a NUL byte".into(),
                ok_title.clone(),
                String::new(),
                0,
                vec![],
                vec![nul_handle.clone()],
            ),
        ];
        for (what, msg, title, description, draft, labels, reviewers) in cases {
            let refused = f
                .svc
                .create(
                    Identity::user(&author),
                    repository.clone(),
                    source.clone(),
                    target.clone(),
                    title,
                    description,
                    draft,
                    labels,
                    reviewers,
                )
                .await;
            assert_err(refused, Status::Invalid, &msg, what);
        }
        // The caps themselves are accepted: the longest title, description and labels, the most
        // labels and the most (known) reviewers.
        let cap_labels: Vec<String> = (0..MAX_LABELS).map(|i| format!("{i:l<MAX_LABEL_BYTES$}")).collect();
        let at_cap = f
            .svc
            .create(
                Identity::user(&author),
                repository.clone(),
                source.clone(),
                target.clone(),
                "t".repeat(MAX_TITLE_BYTES),
                "d".repeat(MAX_DESCRIPTION_BYTES),
                0,
                cap_labels.clone(),
                handles[..MAX_REVIEWERS].to_vec(),
            )
            .await
            .unwrap();
        assert_eq!(at_cap.labels, cap_labels);
        let view = f
            .svc
            .get(Identity::user(&author), at_cap.id.clone(), String::new(), 0)
            .await
            .unwrap();
        let named: Vec<String> = view.reviewers.into_iter().map(|r| r.handle).collect();
        assert_eq!(named, handles[..MAX_REVIEWERS].to_vec());
        assert_eq!(rows_in(&p, &repository).await, 1);
    })
    .await;
}

#[tokio::test]
async fn unknown_own_or_repeated_reviewer_is_invalid_and_a_down_directory_unavailable() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let (author, bob) = (user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&bob, "Bob#0002");
        f.authz.grant_write(&bob, &repository);
        let with = |reviewers: Vec<&str>| {
            let f = f.clone();
            let (author, repository, source, target) =
                (author.clone(), repository.clone(), source.clone(), target.clone());
            let reviewers: Vec<String> = reviewers.into_iter().map(str::to_string).collect();
            async move {
                f.svc
                    .create(
                        Identity::user(&author),
                        repository,
                        source,
                        target,
                        "t".to_string(),
                        String::new(),
                        0,
                        Vec::new(),
                        reviewers,
                    )
                    .await
            }
        };
        assert_err(
            with(vec!["Nobody#9999"]).await,
            Status::Invalid,
            UNKNOWN_REVIEWER,
            "unknown",
        );
        assert_err(with(vec!["ann#0001"]).await, Status::Invalid, "author", "own");
        assert_err(
            with(vec!["Bob#0002", "BOB#0002"]).await,
            Status::Invalid,
            "twice",
            "repeated",
        );
        *f.directory.down.lock().unwrap() = true;
        assert_eq!(with(vec!["Bob#0002"]).await.unwrap_err().status, Status::Unavailable);
        assert_eq!(
            with(vec![]).await.unwrap_err().status,
            Status::Unavailable,
            "the author handle lookup"
        );
        assert_eq!(rows_in(&p, &repository).await, 0);
        *f.directory.down.lock().unwrap() = false;
        with(vec!["Bob#0002"]).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_tombstoned_repository_or_unknown_branch_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target, gone) = (lore_id(), lore_id(), lore_id(), lore_id());
    let author = user();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _purges = PURGES.lock().await;
        f.authz.grant_write(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.lore.unknown.lock().unwrap().push(gone.clone());
        assert_err(
            create_plain(&f, &author, &repository, &gone, &target).await,
            Status::NotFound,
            UNKNOWN_BRANCH,
            "source",
        );
        assert_err(
            create_plain(&f, &author, &repository, &source, &gone).await,
            Status::NotFound,
            UNKNOWN_BRANCH,
            "target",
        );

        sqlx::query("INSERT INTO review.purged_repositories (repository) VALUES ($1)")
            .bind(&repository)
            .execute(&p)
            .await
            .unwrap();
        let refused = create_plain(&f, &author, &repository, &source, &target).await;
        assert_err(refused, Status::Unavailable, REPOSITORY_PURGING, "tombstoned");
        assert_eq!(rows_in(&p, &repository).await, 0);
        assert!(opened_events(&p, &repository).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn get_pages_comments_oldest_first() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let author = user();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        let mr = create_plain(&f, &author, &repository, &source, &target).await.unwrap();
        for body in ["one", "two", "three"] {
            f.svc
                .comment(
                    Identity::user(&author),
                    mr.id.clone(),
                    body.into(),
                    String::new(),
                    0,
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                )
                .await
                .unwrap();
        }
        let who = Identity::user(&author);
        let first = f.svc.get(who.clone(), mr.id.clone(), String::new(), 2).await.unwrap();
        assert_eq!(
            first.comments.iter().map(|c| c.body.as_str()).collect::<Vec<_>>(),
            vec!["one", "two"]
        );
        assert!(!first.next_cursor.is_empty());
        let second = f
            .svc
            .get(who.clone(), mr.id.clone(), first.next_cursor, 2)
            .await
            .unwrap();
        assert_eq!(
            second.comments.iter().map(|c| c.body.as_str()).collect::<Vec<_>>(),
            vec!["three"]
        );
        assert!(second.next_cursor.is_empty());
        assert_eq!(
            second.merge_request,
            MergeRequest {
                comment_count: 3,
                ..mr.clone()
            },
            "the count is the comments since"
        );
        // An uppercase spelling of the id is the same request.
        f.svc
            .get(who.clone(), mr.id.to_uppercase(), String::new(), 0)
            .await
            .unwrap();
        let long = "a".repeat(reviewapi::MAX_ID_BYTES + 1);
        assert_eq!(
            f.svc.get(who, long, String::new(), 0).await.unwrap_err().status,
            Status::Invalid
        );
    })
    .await;
}

#[tokio::test]
async fn a_nul_in_a_stored_create_string_is_invalid() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let author = user();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        let cases: [(&str, &str, Vec<String>); 3] = [
            ("a\0b", "", Vec::new()),
            ("title", "a\0b", Vec::new()),
            ("title", "", vec!["a\0b".into()]),
        ];
        for (title, description, labels) in cases {
            let created = f
                .svc
                .create(
                    Identity::user(&author),
                    repository.clone(),
                    lore_id(),
                    target.clone(),
                    title.into(),
                    description.into(),
                    0,
                    labels,
                    Vec::new(),
                )
                .await;
            assert_err(created, Status::Invalid, "NUL", title);
        }
        assert_eq!(rows_in(&p, &repository).await, 0);
    })
    .await;
}
