//! `list` with `with_review_state`: the same reviewers and merge gate as `get`, and no cost without it.

use reviewapi::{ListReviewState, RepositoryRules, VERDICT_APPROVE, VERDICT_REQUEST_CHANGES};

use super::*;

async fn listed(f: &Fixture, caller: &str, repository: &str, with_review_state: bool) -> MergeRequestPage {
    f.svc
        .list(
            Identity::user(caller),
            repository.to_string(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            0,
            with_review_state,
        )
        .await
        .unwrap()
}

async fn verdict(f: &Fixture, reviewer: &str, merge_request_id: &str, verdict: &str) {
    f.svc
        .review(
            Identity::user(reviewer),
            merge_request_id.to_string(),
            verdict.to_string(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            Vec::new(),
        )
        .await
        .unwrap();
}

/// What `get` answers for `merge_request_id`, in the shape of a list row's review state.
async fn state_by_get(f: &Fixture, caller: &str, merge_request_id: &str) -> ListReviewState {
    let view = f
        .svc
        .get(Identity::user(caller), merge_request_id.to_string(), String::new(), 0)
        .await
        .unwrap();
    ListReviewState {
        merge_request_id: view.merge_request.id,
        reviewers: view.reviewers,
        approvals: view.approvals,
        merge_allowed: view.merge_allowed,
    }
}

#[tokio::test]
async fn list_review_states_agree_with_get_for_lost_write_and_an_override() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, rex, max, admin) = (user(), user(), user(), user());
    with_cleanup(&pool, vec![repository.clone()], async move {
        for who in [&author, &rex, &max] {
            f.authz.grant_write(who, &repository);
        }
        f.authz.grant_read(&admin, &repository);
        f.authz
            .grant_action(&admin, Some(&repository), lorehubapi::ADMIN_ACTION);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&rex, "Rex#0002");
        f.directory.insert(&max, "Max#0003");
        let rules = RepositoryRules {
            review_required: true,
            round_limit: 3,
            approvals_required: 2,
            override_allowed: true,
            revision: 0,
            required_checks: Default::default(),
            branch_cleanup: Default::default(),
            branch_approvals: Default::default(),
            path_owners: Default::default(),
        };
        f.svc
            .set_rules(Identity::user(&admin), repository.clone(), rules, 0)
            .await
            .unwrap();

        let approved = create_with(&f, &author, &repository, &target, 0, &["Rex#0002", "Max#0003"]).await;
        verdict(&f, &rex, &approved.id, VERDICT_APPROVE).await;
        verdict(&f, &max, &approved.id, VERDICT_APPROVE).await;
        assert!(
            state_by_get(&f, &author, &approved.id).await.merge_allowed,
            "two approvals at the head pass"
        );
        f.authz.revoke_write(&max, &repository);

        let overridden = create_with(&f, &author, &repository, &target, 0, &["Rex#0002"]).await;
        verdict(&f, &rex, &overridden.id, VERDICT_REQUEST_CHANGES).await;
        f.svc
            .override_review(
                Identity::user(&author),
                overridden.id.clone(),
                overridden.source_head.clone(),
                "the reviewer is away".into(),
            )
            .await
            .unwrap();

        f.authz.take_asked();
        let page = listed(&f, &author, &repository, true).await;
        let asked = f.authz.take_asked();
        assert_eq!(
            page.items.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
            vec![overridden.id.clone(), approved.id.clone()]
        );
        let by_get = vec![
            state_by_get(&f, &author, &overridden.id).await,
            state_by_get(&f, &author, &approved.id).await,
        ];
        assert_eq!(
            page.review_states, by_get,
            "one state per row, in row order, as get answers it"
        );

        let lost_write = &page.review_states[1];
        assert_eq!(
            lost_write.reviewers.len(),
            2,
            "a reviewer who lost write is still listed"
        );
        assert_eq!(
            (lost_write.approvals, lost_write.merge_allowed),
            (1, false),
            "but their approval no longer counts"
        );
        let at_override = &page.review_states[0];
        assert_eq!(
            (at_override.approvals, at_override.merge_allowed),
            (0, true),
            "the override at the head passes the gate"
        );

        for reviewer in [&rex, &max] {
            assert_eq!(
                asked.iter().filter(|who| *who == reviewer).count(),
                1,
                "one authz check per reviewer and repository"
            );
        }
    })
    .await;
}

#[tokio::test]
async fn list_without_the_flag_reads_no_review_state_and_asks_authz_only_for_the_caller() {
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
        verdict(&f, &rex, &mr.id, VERDICT_APPROVE).await;

        f.authz.take_asked();
        let page = listed(&f, &author, &repository, false).await;
        assert_eq!(page.items.len(), 1);
        assert!(page.review_states.is_empty());
        assert_eq!(
            f.authz.take_asked(),
            vec![author.clone()],
            "only the caller's read is checked"
        );

        let across = listed(&f, &author, "", false).await;
        assert!(across.review_states.is_empty());
        assert!(
            f.authz.take_asked().is_empty(),
            "the cross-repository list asks resources_for, never actions"
        );
    })
    .await;
}
