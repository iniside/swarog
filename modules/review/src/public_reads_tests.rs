use reviewapi::{MergeRequestView, TimelinePage, MAX_TIMELINE_LIMIT, TIMELINE_REVIEWERS};

use super::*;

/// A public repository with a merge request by Ann and reviewer Rex's changes requested at its head.
async fn changes_requested(f: &Fixture, repository: &str, author: &str, rex: &str) -> MergeRequest {
    for who in [author, rex] {
        f.authz.grant_write(who, repository);
    }
    f.directory.insert(author, "Ann#0001");
    f.directory.insert(rex, "Rex#0002");
    f.lore.repositories.lock().unwrap().push(repository.to_string());
    f.lore.public.lock().unwrap().push(repository.to_string());
    let mr = create_with(f, author, repository, &lore_id(), 0, &["Rex#0002"]).await;
    f.svc
        .review(
            Identity::user(rex),
            mr.id.clone(),
            "request_changes".into(),
            "needs fix".into(),
            mr.source_head.clone(),
            String::new(),
            String::new(),
            Vec::new(),
        )
        .await
        .unwrap();
    mr
}

/// [`changes_requested`] plus Ann's override and a comment by Rex: every user id field of the
/// answers is set.
async fn public_merge_request(f: &Fixture, repository: &str, author: &str, rex: &str) -> MergeRequest {
    let mr = changes_requested(f, repository, author, rex).await;
    f.svc
        .override_review(
            Identity::user(author),
            mr.id.clone(),
            mr.source_head.clone(),
            "hotfix".into(),
        )
        .await
        .unwrap();
    comment_on(f, rex, &mr.id, "looks odd", "").await.unwrap();
    mr
}

fn view_without_ids(mut view: MergeRequestView) -> MergeRequestView {
    view.merge_request.author_id.clear();
    view.reviewers.iter_mut().for_each(|r| r.user_id.clear());
    view.comments.iter_mut().for_each(|c| c.author_id.clear());
    view.override_by.clear();
    view.running_merge = None;
    view.last_refusal = None;
    view
}

#[tokio::test]
async fn public_twins_answer_without_user_ids() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let (author, rex) = (user(), user());
    with_cleanup(&pool, vec![repository.clone()], async move {
        let mr = public_merge_request(&f, &repository, &author, &rex).await;

        let signed_in = f
            .svc
            .list(
                Identity::user(&author),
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
        assert_eq!(signed_in.items[0].author_id, author);
        let public = f
            .svc
            .public_list(repository.clone(), String::new(), String::new(), 0)
            .await
            .unwrap();
        let mut expected = signed_in.clone();
        expected.items.iter_mut().for_each(|m| m.author_id.clear());
        assert_eq!(public, expected);
        assert_eq!(public.items[0].author_handle, "Ann#0001");
        assert_eq!(public.counts.open, 1);

        let signed_in = f
            .svc
            .get(Identity::user(&author), mr.id.clone(), String::new(), 0)
            .await
            .unwrap();
        assert_eq!(signed_in.override_by, author);
        assert_eq!(signed_in.reviewers[0].user_id, rex);
        assert!(signed_in.comments.iter().any(|c| c.author_id == rex));
        let public = f.svc.public_get(mr.id.clone(), String::new(), 0).await.unwrap();
        assert_eq!(public, view_without_ids(signed_in));
        assert_eq!(public.reviewers[0].handle, "Rex#0002");
        assert!(public.comments.iter().all(|c| !c.author_handle.is_empty()));
        assert!(public.merge_allowed);

        let signed_in = f
            .svc
            .timeline(
                Identity::user(&author),
                mr.id.clone(),
                String::new(),
                MAX_TIMELINE_LIMIT,
            )
            .await
            .unwrap();
        assert!(signed_in.items.iter().all(|e| !e.actor_id.is_empty()));
        let public = f
            .svc
            .public_timeline(mr.id.clone(), String::new(), MAX_TIMELINE_LIMIT)
            .await
            .unwrap();
        let mut expected = signed_in.clone();
        expected.items.iter_mut().for_each(|e| e.actor_id.clear());
        assert_eq!(public, expected);
        assert!(public.items.iter().any(|e| e.actor_handle == "Ann#0001"));
    })
    .await;
}

/// The public filter drops the review state, whose reviewers carry user ids, even from a page that holds it.
#[tokio::test]
async fn public_list_answers_no_review_state() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let (author, rex) = (user(), user());
    with_cleanup(&pool, vec![repository.clone()], async move {
        changes_requested(&f, &repository, &author, &rex).await;

        let signed_in = f
            .svc
            .list(
                Identity::user(&author),
                repository.clone(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                0,
                true,
            )
            .await
            .unwrap();
        assert_eq!(signed_in.review_states[0].reviewers[0].user_id, rex);
        assert!(crate::public_reads::WithoutUserIds::without_user_ids(signed_in)
            .review_states
            .is_empty());
        // public_list never asks for the review state, so this holds without the clear above; it guards the
        // public answer, not the filter.
        let public = f
            .svc
            .public_list(repository.clone(), String::new(), String::new(), 0)
            .await
            .unwrap();
        assert!(public.review_states.is_empty());
    })
    .await;
}

#[tokio::test]
async fn public_get_names_a_purged_reviewer_in_the_blockers_unknown_user() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let (author, rex) = (user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let mr = changes_requested(&f, &repository, &author, &rex).await;
        sqlx::query("UPDATE review.reviewers SET handle = '' WHERE merge_request_id = $1::uuid AND user_id = $2")
            .bind(&mr.id)
            .bind(&rex)
            .execute(&p)
            .await
            .unwrap();

        let public = f.svc.public_get(mr.id.clone(), String::new(), 0).await.unwrap();
        assert!(!public.merge_allowed);
        assert!(public
            .merge_blockers
            .contains(&"unknown user requested changes at the current head".to_string()));
        let text = serde_json::to_string(&public).unwrap();
        assert!(!text.contains(&rex) && !text.contains(&author), "{text}");
    })
    .await;
}

#[tokio::test]
async fn public_timeline_names_a_removed_reviewer_without_a_handle_unknown_user() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let (author, rex) = (user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let mr = public_merge_request(&f, &repository, &author, &rex).await;
        sqlx::query("UPDATE review.reviewers SET handle = '' WHERE merge_request_id = $1::uuid AND user_id = $2")
            .bind(&mr.id)
            .bind(&rex)
            .execute(&p)
            .await
            .unwrap();
        set_list(&f, &author, &mr.id, &[]).await.unwrap();

        let reviewers_rows = |page: &TimelinePage| -> Vec<String> {
            page.items
                .iter()
                .filter(|e| e.kind == TIMELINE_REVIEWERS)
                .map(|e| e.detail.clone())
                .collect()
        };
        let signed_in = f
            .svc
            .timeline(
                Identity::user(&author),
                mr.id.clone(),
                String::new(),
                MAX_TIMELINE_LIMIT,
            )
            .await
            .unwrap();
        assert_eq!(reviewers_rows(&signed_in).last().unwrap(), &format!("-{rex}"));
        let public = f
            .svc
            .public_timeline(mr.id.clone(), String::new(), MAX_TIMELINE_LIMIT)
            .await
            .unwrap();
        assert_eq!(reviewers_rows(&public).last().unwrap(), "-unknown user");
        let text = serde_json::to_string(&public).unwrap();
        assert!(!text.contains(&rex) && !text.contains(&author), "{text}");
    })
    .await;
}

#[tokio::test]
async fn private_and_unknown_answer_alike() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let author = user();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        let mr = create_with(&f, &author, &repository, &lore_id(), 0, &[]).await;
        let unknown_mr = "0b7a1c6e-3f1d-4b8e-9a2c-000000000001".to_string();

        for repo in [repository.clone(), lore_id()] {
            let e = f
                .svc
                .public_list(repo, String::new(), String::new(), 0)
                .await
                .unwrap_err();
            assert_eq!((e.status, e.msg.as_str()), (Status::NotFound, NO_REPOSITORY));
        }
        for id in [mr.id.clone(), unknown_mr] {
            let e = f.svc.public_get(id.clone(), String::new(), 0).await.unwrap_err();
            assert_eq!(
                (e.status, e.msg.as_str()),
                (Status::NotFound, NO_MERGE_REQUEST),
                "get {id}"
            );
            let e = f.svc.public_timeline(id.clone(), String::new(), 0).await.unwrap_err();
            assert_eq!(
                (e.status, e.msg.as_str()),
                (Status::NotFound, NO_MERGE_REQUEST),
                "timeline {id}"
            );
        }
    })
    .await;
}

#[tokio::test]
async fn public_list_needs_a_repository() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let e = f
        .svc
        .public_list(String::new(), String::new(), String::new(), 0)
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::Invalid, "{}", e.msg);
}

#[tokio::test]
async fn unavailable_lorehub_makes_each_twin_unavailable() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let (author, rex) = (user(), user());
    with_cleanup(&pool, vec![repository.clone()], async move {
        let mr = public_merge_request(&f, &repository, &author, &rex).await;
        *f.lore.unavailable.lock().unwrap() = true;
        let list = f
            .svc
            .public_list(repository.clone(), String::new(), String::new(), 0)
            .await;
        assert_eq!(list.unwrap_err().status, Status::Unavailable);
        let get = f.svc.public_get(mr.id.clone(), String::new(), 0).await;
        assert_eq!(get.unwrap_err().status, Status::Unavailable);
        let timeline = f.svc.public_timeline(mr.id.clone(), String::new(), 0).await;
        assert_eq!(timeline.unwrap_err().status, Status::Unavailable);
    })
    .await;
}
