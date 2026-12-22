//! `override_review`: the author's "merge despite changes requested" at the current head.

use reviewapi::{MergeRequestView, RepositoryRules, VERDICT_REQUEST_CHANGES};

use super::*;
use crate::checks::{OVERRIDE_HEAD_MOVED, OVERRIDE_NOT_ALLOWED, OVERRIDE_OF_DRAFT};

async fn override_at(
    f: &Fixture,
    caller: &str,
    merge_request_id: &str,
    head: &str,
    reason: &str,
) -> Result<ReviewComment, Error> {
    f.svc
        .override_review(
            Identity::user(caller),
            merge_request_id.to_string(),
            head.to_string(),
            reason.to_string(),
        )
        .await
}

async fn view(f: &Fixture, caller: &str, merge_request_id: &str) -> MergeRequestView {
    f.svc
        .get(Identity::user(caller), merge_request_id.to_string(), String::new(), 0)
        .await
        .unwrap()
}

async fn request_changes(f: &Fixture, reviewer: &str, merge_request_id: &str) {
    f.svc
        .review(
            Identity::user(reviewer),
            merge_request_id.to_string(),
            VERDICT_REQUEST_CHANGES.to_string(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            Vec::new(),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn an_override_at_the_head_passes_the_gate_until_the_next_push() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, rex, admin) = (user(), user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.authz.grant_write(&rex, &repository);
        for who in [&author, &rex, &admin] {
            f.authz.grant_read(who, &repository);
        }
        f.authz
            .grant_action(&admin, Some(&repository), lorehubapi::ADMIN_ACTION);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&rex, "Rex#0002");
        // Round limit 3, so the second request for changes after the push does not pass the gate by the limit.
        let wide = RepositoryRules {
            review_required: true,
            round_limit: 3,
            approvals_required: 1,
            override_allowed: true,
            revision: 0,
            required_checks: Default::default(),
            branch_cleanup: Default::default(),
            branch_approvals: Default::default(),
            path_owners: Default::default(),
        };
        f.svc
            .set_rules(Identity::user(&admin), repository.clone(), wide, 0)
            .await
            .unwrap();
        let mr = create_with(&f, &author, &repository, &target, 0, &["Rex#0002"]).await;
        request_changes(&f, &rex, &mr.id).await;
        let before = view(&f, &author, &mr.id).await;
        assert!(!before.merge_allowed, "changes requested block before the override");
        assert_eq!(
            (
                before.override_head.as_str(),
                before.override_reason.as_str(),
                before.override_by.as_str()
            ),
            ("", "", "")
        );

        let comment = override_at(&f, &author, &mr.id, &mr.source_head, "the reviewer is away")
            .await
            .unwrap();
        assert_eq!(comment.body, "merged despite changes requested: the reviewer is away");
        assert_eq!(
            (
                comment.author_id.as_str(),
                comment.author_handle.as_str(),
                comment.thread_root.as_str()
            ),
            (author.as_str(), "Ann#0001", "")
        );
        let after = view(&f, &rex, &mr.id).await;
        assert_eq!(
            (after.merge_allowed, after.merge_blockers.clone()),
            (true, Vec::new()),
            "the override passes the gate at the head"
        );
        assert_eq!(after.override_head, mr.source_head);
        assert_eq!(
            (after.override_reason.as_str(), after.override_by.as_str()),
            ("the reviewer is away", author.as_str())
        );
        assert_eq!(after.comments, vec![comment.clone()], "the reason is a comment");

        let events = events_of(&p, "review.commented", &mr.id).await;
        assert_eq!(events.len(), 1, "one review.commented per override");
        assert_eq!(events[0]["comment_id"], comment.id.as_str());
        assert_eq!(events[0]["body"], comment.body.as_str());
        assert_eq!(events[0]["actor_id"], author.as_str());
        assert_eq!(events[0]["actor_handle"], "Ann#0001");
        assert_eq!(strings(&events[0]["reviewer_ids"]), vec![rex.clone()]);

        override_at(&f, &author, &mr.id, &mr.source_head, "shipping the fix now")
            .await
            .unwrap();
        let again = view(&f, &author, &mr.id).await;
        assert_eq!(
            again.override_reason, "shipping the fix now",
            "a repeat at the head replaces the reason"
        );
        assert!(again.merge_allowed);
        assert_eq!(
            events_of(&p, "review.commented", &mr.id).await.len(),
            2,
            "a repeat posts its own comment"
        );

        super::merge_checks::push_by(&f, &p, &repository, &mr.source_branch, &mr.source_head, &rev('d'), None).await;
        let pushed = view(&f, &author, &mr.id).await;
        assert!(!pushed.merge_allowed, "a later push voids the override");
        assert_eq!(
            pushed.merge_blockers,
            vec!["0 of 1 required approvals at the current head".to_string()]
        );
        assert_eq!(
            pushed.override_head, mr.source_head,
            "the override stays recorded at its own head"
        );
        request_changes(&f, &rex, &mr.id).await;
        let blocked = view(&f, &author, &mr.id).await;
        assert!(
            !blocked.merge_allowed,
            "the new request for changes blocks until the override"
        );
        assert_eq!(
            blocked.merge_blockers,
            vec![
                "Rex#0002 requested changes at the current head".to_string(),
                "0 of 1 required approvals at the current head".to_string()
            ]
        );
        override_at(&f, &author, &mr.id, &rev('d'), "again at the new head")
            .await
            .unwrap();
        assert!(
            view(&f, &author, &mr.id).await.merge_allowed,
            "an override at the new head passes again"
        );
    })
    .await;
}

#[tokio::test]
async fn an_override_is_the_authors_at_the_head_where_the_rules_allow_it() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, rex, admin) = (user(), user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.authz.grant_write(&rex, &repository);
        for who in [&author, &rex, &admin] {
            f.authz.grant_read(who, &repository);
        }
        f.authz
            .grant_action(&admin, Some(&repository), lorehubapi::ADMIN_ACTION);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&rex, "Rex#0002");
        let mr = create_with(&f, &author, &repository, &target, 0, &["Rex#0002"]).await;
        request_changes(&f, &rex, &mr.id).await;

        assert_err(
            override_at(&f, &rex, &mr.id, &mr.source_head, "mine now").await,
            Status::Forbidden,
            NOT_AUTHOR,
            "a non-author",
        );
        assert_err(
            override_at(&f, &author, &mr.id, &rev('e'), "stale").await,
            Status::Conflict,
            OVERRIDE_HEAD_MOVED,
            "a head that is not the source head",
        );
        assert_err(
            override_at(&f, &author, &mr.id, &mr.source_head, "").await,
            Status::Invalid,
            "reason must not be empty",
            "an empty reason",
        );
        let long = "r".repeat(reviewapi::MAX_OVERRIDE_REASON_BYTES + 1);
        assert_err(
            override_at(&f, &author, &mr.id, &mr.source_head, &long).await,
            Status::Invalid,
            "reason exceeds",
            "a reason over the cap",
        );
        assert_err(
            override_at(&f, &author, &mr.id, &mr.source_head, "a\0b").await,
            Status::Invalid,
            "NUL",
            "a NUL in the reason",
        );
        assert_err(
            override_at(&f, &author, &mr.id, "Not-Hex", "x").await,
            Status::Invalid,
            "revision must be",
            "a malformed head",
        );

        let off = RepositoryRules {
            review_required: true,
            round_limit: 2,
            approvals_required: 1,
            override_allowed: false,
            revision: 0,
            required_checks: Default::default(),
            branch_cleanup: Default::default(),
            branch_approvals: Default::default(),
            path_owners: Default::default(),
        };
        f.svc
            .set_rules(Identity::user(&admin), repository.clone(), off.clone(), 0)
            .await
            .unwrap();
        assert_err(
            override_at(&f, &author, &mr.id, &mr.source_head, "anyway").await,
            Status::Forbidden,
            OVERRIDE_NOT_ALLOWED,
            "override_allowed off",
        );

        let refused = view(&f, &author, &mr.id).await;
        assert_eq!(
            (refused.override_head.as_str(), refused.merge_allowed),
            ("", false),
            "a refused override records nothing"
        );
        assert!(
            events_of(&p, "review.commented", &mr.id).await.is_empty(),
            "a refused override emits nothing"
        );
        assert_eq!(comment_count(&p, &mr.id).await, 0);

        let on = RepositoryRules {
            override_allowed: true,
            ..off
        };
        f.svc
            .set_rules(Identity::user(&admin), repository.clone(), on, 1)
            .await
            .unwrap();
        let draft = create_with(&f, &author, &repository, &target, 1, &["Rex#0002"]).await;
        assert_err(
            override_at(&f, &author, &draft.id, &draft.source_head, "x").await,
            Status::Invalid,
            OVERRIDE_OF_DRAFT,
            "a draft",
        );
        f.svc.close(Identity::user(&author), mr.id.clone()).await.unwrap();
        assert_err(
            override_at(&f, &author, &mr.id, &mr.source_head, "x").await,
            Status::Conflict,
            NOT_OPEN,
            "a closed merge request",
        );
        set_state(&p, &mr.id, "merged").await;
        assert_err(
            override_at(&f, &author, &mr.id, &mr.source_head, "x").await,
            Status::Conflict,
            NOT_OPEN,
            "a merged merge request",
        );
    })
    .await;
}

#[test]
fn malformed_override_inputs_are_invalid_before_any_read() {
    use crate::conformance::{conformance_override_head_rejected, conformance_override_reason_rejected};
    assert!(conformance_override_head_rejected(reviewapi::REVISION_LEN + 1));
    assert!(conformance_override_head_rejected(0), "a head is required");
    assert!(!conformance_override_head_rejected(reviewapi::REVISION_LEN));
    assert!(conformance_override_reason_rejected(
        reviewapi::MAX_OVERRIDE_REASON_BYTES + 1
    ));
    assert!(conformance_override_reason_rejected(0), "a reason is required");
    assert!(!conformance_override_reason_rejected(
        reviewapi::MAX_OVERRIDE_REASON_BYTES
    ));
}
