//! Decisions 1 and 2 of the security hardening plan: a reader without `write` may comment and mark
//! files viewed, but may not open, review, close, reopen or resolve, nor be named a reviewer; only a
//! reviewer holding `write` or `review` now counts toward the merge gate, and `review` alone opens nothing; the author's override and reviewer list
//! need `write` too.

use super::*;

#[tokio::test]
async fn a_reader_without_write_is_forbidden_each_outcome_write_and_a_writer_or_the_author_succeeds() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, reader, writer) = (user(), user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.authz.grant_read(&reader, &repository);
        f.authz.grant_write(&writer, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&reader, "Rex#0002");
        f.directory.insert(&writer, "Wes#0003");

        let opened = create_plain(&f, &reader, &repository, &lore_id(), &target).await;
        assert_err(opened, Status::Forbidden, NOT_WRITER, "create by a reader");
        assert_eq!(rows_in(&p, &repository).await, 0, "a refused create stores nothing");

        let mr = create_with(&f, &author, &repository, &target, 0, &["Wes#0003"]).await;
        let review = |who: &str| {
            f.svc.review(
                Identity::user(who),
                mr.id.clone(),
                reviewapi::VERDICT_APPROVE.to_string(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                Vec::new(),
            )
        };
        assert_err(
            review(&reader).await,
            Status::Forbidden,
            NOT_REVIEWER,
            "review by a reader",
        );
        assert!(
            events_of(&p, "review.reviewed", &mr.id).await.is_empty(),
            "a refused review emits nothing"
        );
        review(&writer).await.expect("review by a writer");

        let author_root = comment_on(&f, &author, &mr.id, "author's thread", "").await.unwrap();
        let reader_root = comment_on(&f, &reader, &mr.id, "reader's thread", "")
            .await
            .expect("a reader comments");
        let other_reader_root = comment_on(&f, &reader, &mr.id, "another reader's thread", "")
            .await
            .unwrap();
        mark(&f, &reader, &mr.id, "src/lib.rs", &rev('a'), 1)
            .await
            .expect("a reader marks a file viewed");
        let resolve = |who: &str, comment: &str| f.svc.resolve(Identity::user(who), mr.id.clone(), comment.to_string());
        assert_err(
            resolve(&reader, &author_root.id).await,
            Status::Forbidden,
            NOT_WRITER,
            "a reader resolves another's thread",
        );
        resolve(&reader, &reader_root.id)
            .await
            .expect("a reader resolves their own thread");
        resolve(&writer, &author_root.id)
            .await
            .expect("a writer resolves another's thread");
        resolve(&author, &other_reader_root.id)
            .await
            .expect("the author resolves a reader's thread");

        let close = |who: &str| f.svc.close(Identity::user(who), mr.id.clone());
        let reopen = |who: &str| f.svc.reopen(Identity::user(who), mr.id.clone());
        assert_err(close(&reader).await, Status::Forbidden, NOT_WRITER, "close by a reader");
        assert!(
            events_of(&p, "review.closed", &mr.id).await.is_empty(),
            "a refused close emits nothing"
        );
        close(&writer).await.expect("close by a writer who is not the author");
        assert_err(
            reopen(&reader).await,
            Status::Forbidden,
            NOT_WRITER,
            "reopen by a reader",
        );
        assert!(
            events_of(&p, "review.reopened", &mr.id).await.is_empty(),
            "a refused reopen emits nothing"
        );
        reopen(&writer).await.expect("reopen by a writer who is not the author");
        close(&author).await.expect("close by the author");
        reopen(&author).await.expect("reopen by the author");
    })
    .await;
}

#[tokio::test]
async fn an_author_holding_only_read_closes_reopens_and_resolves_on_their_own_merge_request() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, reader) = (user(), user());
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.authz.grant_read(&reader, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&reader, "Rex#0002");
        let mr = create_with(&f, &author, &repository, &target, 0, &[]).await;
        f.authz.revoke_write(&author, &repository);
        let refused = create_plain(&f, &author, &repository, &lore_id(), &target).await;
        assert_err(
            refused,
            Status::Forbidden,
            NOT_WRITER,
            "the author no longer holds write",
        );

        let reader_root = comment_on(&f, &reader, &mr.id, "reader's thread", "").await.unwrap();
        f.svc
            .resolve(Identity::user(&author), mr.id.clone(), reader_root.id.clone())
            .await
            .expect("the author resolves a reader's thread");
        f.svc
            .close(Identity::user(&author), mr.id.clone())
            .await
            .expect("close by the author");
        f.svc
            .reopen(Identity::user(&author), mr.id.clone())
            .await
            .expect("reopen by the author");
    })
    .await;
}

#[tokio::test]
async fn naming_a_reviewer_without_write_is_invalid() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, reader, writer) = (user(), user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.authz.grant_read(&reader, &repository);
        f.authz.grant_write(&writer, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&reader, "Rex#0002");
        f.directory.insert(&writer, "Wes#0003");

        let opened = f
            .svc
            .create(
                Identity::user(&author),
                repository.clone(),
                lore_id(),
                target.clone(),
                "Add the thing".to_string(),
                String::new(),
                0,
                Vec::new(),
                vec!["Rex#0002".to_string()],
            )
            .await;
        assert_err(opened, Status::Invalid, UNKNOWN_REVIEWER, "create naming a reader");
        assert_eq!(rows_in(&p, &repository).await, 0, "a refused create stores nothing");

        let mr = create_with(&f, &author, &repository, &target, 0, &["Wes#0003"]).await;
        let set = set_list(&f, &author, &mr.id, &["Wes#0003", "Rex#0002"]).await;
        assert_err(set, Status::Invalid, UNKNOWN_REVIEWER, "set_reviewers naming a reader");
        let view = f
            .svc
            .get(Identity::user(&author), mr.id.clone(), String::new(), 0)
            .await
            .unwrap();
        assert_eq!(
            ids(&view.reviewers),
            vec![writer.clone()],
            "a refused set_reviewers keeps the list"
        );
    })
    .await;
}

#[tokio::test]
async fn a_review_holder_is_named_and_its_verdict_counts_but_it_may_not_open_and_a_reader_may_not_review() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, vic, reader) = (user(), user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.authz.grant_review(&vic, &repository);
        f.authz.grant_read(&reader, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&reader, "Rex#0002");
        f.directory.insert(&vic, "Vic#0004");
        f.lore.repositories.lock().unwrap().push(repository.clone());
        f.lore.public.lock().unwrap().push(repository.clone());

        let opened = create_plain(&f, &vic, &repository, &lore_id(), &target).await;
        assert_err(opened, Status::Forbidden, NOT_WRITER, "create by a review holder");
        assert_eq!(rows_in(&p, &repository).await, 0, "a refused create stores nothing");

        let mr = create_with(&f, &author, &repository, &target, 0, &["Vic#0004"]).await;
        let set = set_list(&f, &author, &mr.id, &["Vic#0004", "Rex#0002"]).await;
        assert_err(set, Status::Invalid, UNKNOWN_REVIEWER, "set_reviewers naming a reader");
        let named = set_list(&f, &author, &mr.id, &["Vic#0004"])
            .await
            .expect("set_reviewers naming a review holder");
        assert_eq!(ids(&named), vec![vic.clone()]);

        let review = |who: &str| {
            f.svc.review(
                Identity::user(who),
                mr.id.clone(),
                reviewapi::VERDICT_APPROVE.to_string(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                Vec::new(),
            )
        };
        assert_err(
            review(&reader).await,
            Status::Forbidden,
            NOT_REVIEWER,
            "review by a reader",
        );
        let none_yet = (
            0,
            false,
            vec!["0 of 1 required approvals at the current head".to_string()],
        );
        assert_eq!(
            gates(&f, &author, &mr.id).await,
            [none_yet.clone(), none_yet.clone()],
            "no verdict yet"
        );
        review(&vic).await.expect("review by a review holder");
        let lifted = (1, true, Vec::new());
        assert_eq!(
            gates(&f, &author, &mr.id).await,
            [lifted.clone(), lifted],
            "a review holder's approval"
        );
        f.authz.revoke_action(&vic, &repository, lorehubapi::REVIEW_ACTION);
        assert_eq!(
            gates(&f, &author, &mr.id).await,
            [none_yet.clone(), none_yet],
            "an approval by a user who lost review"
        );
    })
    .await;
}

async fn gates(f: &Fixture, caller: &str, merge_request_id: &str) -> [(i64, bool, Vec<String>); 2] {
    let get = f
        .svc
        .get(Identity::user(caller), merge_request_id.to_string(), String::new(), 0)
        .await
        .unwrap();
    let public = f
        .svc
        .public_get(merge_request_id.to_string(), String::new(), 0)
        .await
        .unwrap();
    [
        (get.approvals, get.merge_allowed, get.merge_blockers),
        (public.approvals, public.merge_allowed, public.merge_blockers),
    ]
}

#[tokio::test]
async fn only_a_reviewer_holding_write_now_counts_toward_the_gate_in_get_and_public_get() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, wes, rex, admin) = (user(), user(), user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        for who in [&author, &wes, &rex] {
            f.authz.grant_write(who, &repository);
        }
        f.authz.grant_read(&admin, &repository);
        f.authz
            .grant_action(&admin, Some(&repository), lorehubapi::ADMIN_ACTION);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&wes, "Wes#0002");
        f.directory.insert(&rex, "Rex#0003");
        f.lore.repositories.lock().unwrap().push(repository.clone());
        f.lore.public.lock().unwrap().push(repository.clone());
        let none_yet = (
            0,
            false,
            vec!["0 of 1 required approvals at the current head".to_string()],
        );

        let approved = create_with(&f, &author, &repository, &target, 0, &["Wes#0002"]).await;
        f.svc
            .review(
                Identity::user(&wes),
                approved.id.clone(),
                reviewapi::VERDICT_APPROVE.to_string(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                Vec::new(),
            )
            .await
            .unwrap();
        let lifted = (1, true, Vec::new());
        assert_eq!(
            gates(&f, &author, &approved.id).await,
            [lifted.clone(), lifted.clone()],
            "a writer's approval"
        );
        f.authz.revoke_write(&wes, &repository);
        assert_eq!(
            gates(&f, &author, &approved.id).await,
            [none_yet.clone(), none_yet.clone()],
            "an approval by a user who lost write"
        );
        let view = f
            .svc
            .get(Identity::user(&author), approved.id.clone(), String::new(), 0)
            .await
            .unwrap();
        assert_eq!(ids(&view.reviewers), vec![wes.clone()], "the reviewer row stays listed");
        f.authz.grant_write(&wes, &repository);
        assert_eq!(
            gates(&f, &author, &approved.id).await,
            [lifted.clone(), lifted],
            "write again, the approval counts again"
        );

        let one_round = reviewapi::RepositoryRules {
            review_required: true,
            round_limit: 1,
            approvals_required: 1,
            override_allowed: true,
            revision: 0,
            required_checks: Default::default(),
            branch_cleanup: Default::default(),
            branch_approvals: Default::default(),
            path_owners: Default::default(),
        };
        f.svc
            .set_rules(Identity::user(&admin), repository.clone(), one_round, 0)
            .await
            .unwrap();
        let limited = create_with(&f, &author, &repository, &target, 0, &["Rex#0003"]).await;
        f.svc
            .review(
                Identity::user(&rex),
                limited.id.clone(),
                reviewapi::VERDICT_REQUEST_CHANGES.to_string(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                Vec::new(),
            )
            .await
            .unwrap();
        let asked = (
            0,
            false,
            vec!["Rex#0003 requested changes at the current head".to_string()],
        );
        assert_eq!(
            gates(&f, &author, &limited.id).await,
            [asked.clone(), asked.clone()],
            "changes requested by a writer at the round limit still block"
        );
        f.authz.revoke_write(&rex, &repository);
        assert_eq!(
            gates(&f, &author, &limited.id).await,
            [none_yet.clone(), none_yet.clone()],
            "the changes requested and the round limit of a user who lost write"
        );
        f.authz.grant_write(&rex, &repository);
        assert_eq!(
            gates(&f, &author, &limited.id).await,
            [asked.clone(), asked],
            "write again, the changes requested count again"
        );
        super::merge_checks::push_by(
            &f,
            &p,
            &repository,
            &limited.source_branch,
            &limited.source_head,
            &rev('f'),
            None,
        )
        .await;
        let at_limit = (0, true, Vec::new());
        assert_eq!(
            gates(&f, &author, &limited.id).await,
            [at_limit.clone(), at_limit.clone()],
            "a writer at the round limit lifts the approvals"
        );
        f.authz.revoke_write(&rex, &repository);
        assert_eq!(
            gates(&f, &author, &limited.id).await,
            [none_yet.clone(), none_yet],
            "the round limit of a user who lost write"
        );
        f.authz.grant_write(&rex, &repository);
        assert_eq!(
            gates(&f, &author, &limited.id).await,
            [at_limit.clone(), at_limit],
            "write again, the round limit counts again"
        );

        f.authz.unreachable_for(&rex);
        let get = f
            .svc
            .get(Identity::user(&author), limited.id.clone(), String::new(), 0)
            .await;
        assert_eq!(
            get.unwrap_err().status,
            Status::Unavailable,
            "get with authz unreachable for a reviewer"
        );
        let public = f.svc.public_get(limited.id.clone(), String::new(), 0).await;
        assert_eq!(
            public.unwrap_err().status,
            Status::Unavailable,
            "public_get with authz unreachable for a reviewer"
        );
    })
    .await;
}

#[tokio::test]
async fn get_answers_over_more_walk_in_reviewers_than_max_reviewers_with_at_most_that_many_checks_in_flight() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let author = user();
    let walk_ins: Vec<String> = (0..reviewapi::MAX_REVIEWERS + 4).map(|_| user()).collect();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        for (i, who) in walk_ins.iter().enumerate() {
            f.authz.grant_write(who, &repository);
            f.directory.insert(who, &format!("Wes#{:04}", i + 2));
        }
        f.lore.repositories.lock().unwrap().push(repository.clone());
        f.lore.public.lock().unwrap().push(repository.clone());
        let mr = create_with(&f, &author, &repository, &target, 0, &[]).await;
        for who in &walk_ins {
            f.svc
                .review(
                    Identity::user(who),
                    mr.id.clone(),
                    reviewapi::VERDICT_APPROVE.to_string(),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    Vec::new(),
                )
                .await
                .unwrap();
        }
        let all = (walk_ins.len() as i64, true, Vec::new());
        f.authz.take_peak_in_flight();
        assert_eq!(
            gates(&f, &author, &mr.id).await,
            [all.clone(), all],
            "every walk-in writer's approval counts"
        );
        let peak = f.authz.take_peak_in_flight();
        assert!(
            peak > 1 && peak <= reviewapi::MAX_REVIEWERS,
            "{peak} write checks in flight at once"
        );

        for who in &walk_ins[..5] {
            f.authz.revoke_write(who, &repository);
        }
        let left = ((walk_ins.len() - 5) as i64, true, Vec::new());
        assert_eq!(
            gates(&f, &author, &mr.id).await,
            [left.clone(), left],
            "walk-ins who lost write no longer count"
        );
    })
    .await;
}

#[tokio::test]
async fn an_author_without_write_is_forbidden_to_override_or_set_reviewers() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, rex) = (user(), user());
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.authz.grant_write(&rex, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&rex, "Rex#0002");
        let mr = create_with(&f, &author, &repository, &target, 0, &["Rex#0002"]).await;
        f.svc
            .review(
                Identity::user(&rex),
                mr.id.clone(),
                reviewapi::VERDICT_REQUEST_CHANGES.to_string(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                Vec::new(),
            )
            .await
            .unwrap();
        let override_review = || {
            f.svc.override_review(
                Identity::user(&author),
                mr.id.clone(),
                mr.source_head.clone(),
                "hotfix".to_string(),
            )
        };

        f.authz.revoke_write(&author, &repository);
        assert_err(
            override_review().await,
            Status::Forbidden,
            NOT_WRITER,
            "override by an author without write",
        );
        let set = set_list(&f, &author, &mr.id, &[]).await;
        assert_err(
            set,
            Status::Forbidden,
            NOT_WRITER,
            "set_reviewers by an author without write",
        );
        let view = f
            .svc
            .get(Identity::user(&rex), mr.id.clone(), String::new(), 0)
            .await
            .unwrap();
        assert_eq!(
            (view.override_head.as_str(), ids(&view.reviewers)),
            ("", vec![rex.clone()]),
            "the refusals change nothing"
        );

        f.authz.grant_write(&author, &repository);
        override_review().await.expect("override by the author holding write");
        set_list(&f, &author, &mr.id, &[])
            .await
            .expect("set_reviewers by the author holding write");
    })
    .await;
}
