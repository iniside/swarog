//! Decision 1 of the security hardening plan: a reader without `write` may comment and mark files
//! viewed, but may not open, review, close, reopen or resolve, nor be named a reviewer.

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
            f.svc.review(Identity::user(who), mr.id.clone(), reviewapi::VERDICT_APPROVE.to_string(), String::new(), String::new())
        };
        assert_err(review(&reader).await, Status::Forbidden, NOT_WRITER, "review by a reader");
        assert!(events_of(&p, "review.reviewed", &mr.id).await.is_empty(), "a refused review emits nothing");
        review(&writer).await.expect("review by a writer");

        let author_root = comment_on(&f, &author, &mr.id, "author's thread", "").await.unwrap();
        let reader_root = comment_on(&f, &reader, &mr.id, "reader's thread", "").await.expect("a reader comments");
        let other_reader_root = comment_on(&f, &reader, &mr.id, "another reader's thread", "").await.unwrap();
        mark(&f, &reader, &mr.id, "src/lib.rs", &rev('a'), 1).await.expect("a reader marks a file viewed");
        let resolve = |who: &str, comment: &str| f.svc.resolve(Identity::user(who), mr.id.clone(), comment.to_string());
        assert_err(resolve(&reader, &author_root.id).await, Status::Forbidden, NOT_WRITER, "a reader resolves another's thread");
        resolve(&reader, &reader_root.id).await.expect("a reader resolves their own thread");
        resolve(&writer, &author_root.id).await.expect("a writer resolves another's thread");
        resolve(&author, &other_reader_root.id).await.expect("the author resolves a reader's thread");

        let close = |who: &str| f.svc.close(Identity::user(who), mr.id.clone());
        let reopen = |who: &str| f.svc.reopen(Identity::user(who), mr.id.clone());
        assert_err(close(&reader).await, Status::Forbidden, NOT_WRITER, "close by a reader");
        assert!(events_of(&p, "review.closed", &mr.id).await.is_empty(), "a refused close emits nothing");
        close(&writer).await.expect("close by a writer who is not the author");
        assert_err(reopen(&reader).await, Status::Forbidden, NOT_WRITER, "reopen by a reader");
        assert!(events_of(&p, "review.reopened", &mr.id).await.is_empty(), "a refused reopen emits nothing");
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
        assert_err(refused, Status::Forbidden, NOT_WRITER, "the author no longer holds write");

        let reader_root = comment_on(&f, &reader, &mr.id, "reader's thread", "").await.unwrap();
        f.svc.resolve(Identity::user(&author), mr.id.clone(), reader_root.id.clone()).await.expect("the author resolves a reader's thread");
        f.svc.close(Identity::user(&author), mr.id.clone()).await.expect("close by the author");
        f.svc.reopen(Identity::user(&author), mr.id.clone()).await.expect("reopen by the author");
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
        let view = f.svc.get(Identity::user(&author), mr.id.clone(), String::new(), 0).await.unwrap();
        assert_eq!(ids(&view.reviewers), vec![writer.clone()], "a refused set_reviewers keeps the list");
    })
    .await;
}
