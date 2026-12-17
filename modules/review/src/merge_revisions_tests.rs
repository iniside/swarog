//! `merge_revision` persistence from `MergedHeads.matches` (and fallback) and `by_merge_revisions`.

use reviewapi::{MergeRevisionRef, MAX_MERGE_REVISIONS};

use super::merge_checks::{open_request, pass, push_by, PASSES};
use super::*;
use crate::merge_checks::Outcome;

#[tokio::test]
async fn merge_revision_prefers_matches_and_falls_back_to_target_head() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, first, second, target) = (lore_id(), lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let matched = open_request(&f, &repository, &first, &target).await;
        let fallback = open_request(&f, &repository, &second, &target).await;
        f.authz.grant_read(&matched.author_id, &repository);

        let exact_merge_rev = rev('e');
        let target_head = rev('b');
        f.lore
            .merged
            .lock()
            .unwrap()
            .extend([head_of(&first), head_of(&second)]);
        f.lore
            .matches
            .lock()
            .unwrap()
            .insert(head_of(&first), exact_merge_rev.clone());

        push_by(&f, &p, &repository, &target, &rev('a'), &target_head, None).await;
        assert_eq!(
            pass(&f, &repository).await,
            vec![Outcome::Done {
                merged: 2,
                truncated: false
            }]
        );

        let matched_view = f
            .svc
            .get(Identity::user(&matched.author_id), matched.id.clone(), String::new(), 0)
            .await
            .unwrap();
        assert_eq!(matched_view.merge_request.merge_revision, exact_merge_rev);
        let fallback_view = f
            .svc
            .get(
                Identity::user(&matched.author_id),
                fallback.id.clone(),
                String::new(),
                0,
            )
            .await
            .unwrap();
        assert_eq!(fallback_view.merge_request.merge_revision, target_head);

        let matched_events = events_of(&p, "review.merged", &matched.id).await;
        assert_eq!(matched_events.len(), 1);
        assert_eq!(
            matched_events[0]["merge_revision"].as_str(),
            Some(exact_merge_rev.as_str())
        );
        let fallback_events = events_of(&p, "review.merged", &fallback.id).await;
        assert_eq!(fallback_events.len(), 1);
        assert_eq!(
            fallback_events[0]["merge_revision"].as_str(),
            Some(target_head.as_str())
        );
    })
    .await;
}

#[tokio::test]
async fn by_merge_revisions_returns_matches_and_enforces_validation_and_authz() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, other_repo, first, second, open_src, target) =
        (lore_id(), lore_id(), lore_id(), lore_id(), lore_id(), lore_id());
    let stranger = user();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone(), other_repo.clone()], async move {
        let _serial = PASSES.lock().await;
        let mr1 = open_request(&f, &repository, &first, &target).await;
        let mr2 = open_request(&f, &repository, &second, &target).await;
        let _open = open_request(&f, &repository, &open_src, &target).await;
        let reader = mr1.author_id.clone();

        let rev1 = rev('1');
        let rev2 = rev('2');
        f.lore
            .merged
            .lock()
            .unwrap()
            .extend([head_of(&first), head_of(&second)]);
        f.lore.matches.lock().unwrap().insert(head_of(&first), rev1.clone());
        f.lore.matches.lock().unwrap().insert(head_of(&second), rev2.clone());
        push_by(&f, &p, &repository, &target, &rev('a'), &rev('b'), None).await;
        assert_eq!(
            pass(&f, &repository).await,
            vec![Outcome::Done {
                merged: 2,
                truncated: false
            }]
        );

        let found = f
            .svc
            .by_merge_revisions(
                Identity::user(&reader),
                repository.clone(),
                vec![rev2.clone(), rev('9'), rev1.clone()],
            )
            .await
            .unwrap();
        assert_eq!(
            found,
            vec![
                MergeRevisionRef {
                    revision: rev1.clone(),
                    merge_request_id: mr1.id.clone(),
                    number: mr1.number,
                    target_branch: target.clone(),
                },
                MergeRevisionRef {
                    revision: rev2.clone(),
                    merge_request_id: mr2.id.clone(),
                    number: mr2.number,
                    target_branch: target.clone(),
                },
            ]
        );

        let empty = f
            .svc
            .by_merge_revisions(Identity::user(&reader), repository.clone(), Vec::new())
            .await
            .unwrap();
        assert!(empty.is_empty());

        let at_cap: Vec<String> = (0..MAX_MERGE_REVISIONS).map(|i| format!("{i:064x}")).collect();
        assert!(f
            .svc
            .by_merge_revisions(Identity::user(&reader), repository.clone(), at_cap)
            .await
            .is_ok());

        let over_cap: Vec<String> = (0..=MAX_MERGE_REVISIONS).map(|i| format!("{i:064x}")).collect();
        assert_err(
            f.svc
                .by_merge_revisions(Identity::user(&reader), repository.clone(), over_cap)
                .await,
            Status::Invalid,
            "at most",
            "over MAX_MERGE_REVISIONS",
        );

        for bad_rev in [
            String::new(),
            "a".repeat(REVISION_LEN - 1),
            "A".repeat(REVISION_LEN),
            "g".repeat(REVISION_LEN),
        ] {
            assert_err(
                f.svc
                    .by_merge_revisions(Identity::user(&reader), repository.clone(), vec![bad_rev])
                    .await,
                Status::Invalid,
                "revision must be",
                "malformed revision",
            );
        }

        assert_err(
            f.svc
                .by_merge_revisions(Identity::user(&reader), "bad-repo".into(), Vec::new())
                .await,
            Status::Invalid,
            "repository must be",
            "malformed repository",
        );

        assert_err(
            f.svc
                .by_merge_revisions(Identity::user(&stranger), repository.clone(), vec![rev1.clone()])
                .await,
            Status::NotFound,
            NO_REPOSITORY,
            "unreadable repository",
        );
        assert_err(
            f.svc
                .by_merge_revisions(Identity::user(&stranger), repository.clone(), Vec::new())
                .await,
            Status::NotFound,
            NO_REPOSITORY,
            "unreadable repository with empty revisions",
        );
    })
    .await;
}
