//! `rules`, `set_rules` and the merge gate `get` computes from them.

use reviewapi::{
    RepositoryRules, DEFAULT_APPROVALS_REQUIRED, DEFAULT_ROUND_LIMIT, MAX_APPROVALS_REQUIRED, MAX_ROUND_LIMIT,
    VERDICT_APPROVE, VERDICT_REQUEST_CHANGES,
};

use super::purge::{fired, reader, repository_changed, user_deleted, with_purge_cleanup};
use super::*;
use crate::checks::{MAY_NOT_SET_RULES, RULES_MOVED};
use crate::owner_gate::OwnersAnswer;
use crate::rules::Lifts;

fn rules_of(review_required: bool, round_limit: i64, approvals_required: i64) -> RepositoryRules {
    RepositoryRules {
        review_required,
        round_limit,
        approvals_required,
        ..RepositoryRules::default()
    }
}

async fn set(
    f: &Fixture,
    caller: &str,
    repository: &str,
    rules: RepositoryRules,
    revision: i64,
) -> Result<RepositoryRules, Error> {
    f.svc
        .set_rules(Identity::user(caller), repository.to_string(), rules, revision)
        .await
}

async fn gate(f: &Fixture, caller: &str, merge_request_id: &str) -> (bool, Vec<String>) {
    let view = f
        .svc
        .get(Identity::user(caller), merge_request_id.to_string(), String::new(), 0)
        .await
        .unwrap();
    (view.merge_allowed, view.merge_blockers)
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

async fn stored_by(pool: &PgPool, repository: &str) -> Option<String> {
    sqlx::query_scalar("SELECT updated_by FROM review.repository_rules WHERE repository = $1")
        .bind(repository)
        .fetch_optional(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn rules_answer_the_defaults_without_a_row_and_need_read() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let (member, stranger) = (user(), user());
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_read(&member, &repository);
        let rules = f.svc.rules(Identity::user(&member), repository.clone()).await.unwrap();
        assert_eq!(rules, RepositoryRules::default());
        assert_eq!(
            (
                rules.review_required,
                rules.round_limit,
                rules.approvals_required,
                rules.override_allowed,
                rules.revision
            ),
            (true, DEFAULT_ROUND_LIMIT, DEFAULT_APPROVALS_REQUIRED, true, 0),
        );
        assert_eq!((DEFAULT_ROUND_LIMIT, DEFAULT_APPROVALS_REQUIRED), (2, 1));
        let hidden = f.svc.rules(Identity::user(&stranger), repository.clone()).await;
        assert_err(hidden, Status::NotFound, NO_REPOSITORY, "a caller without read");
        let malformed = f.svc.rules(Identity::user(&member), "Not-Hex".into()).await;
        assert_err(
            malformed,
            Status::Invalid,
            "repository must be",
            "a malformed repository",
        );
    })
    .await;
}

#[tokio::test]
async fn set_rules_needs_admin_or_owner_and_compares_the_revision() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, other) = (lore_id(), lore_id());
    let (admin, owner, member, stranger) = (user(), user(), user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone(), other.clone()], async move {
        for who in [&admin, &owner, &member] {
            f.authz.grant_read(who, &repository);
        }
        f.authz.grant_read(&admin, &other);
        f.authz
            .grant_action(&admin, Some(&repository), lorehubapi::ADMIN_ACTION);
        f.authz.grant_action(&admin, Some(&other), lorehubapi::ADMIN_ACTION);
        f.authz.grant_action(&owner, None, lorehubapi::OWNER_ACTION);
        f.authz.grant_action(&member, None, "write");
        f.authz
            .grant_action(&stranger, Some(&repository), lorehubapi::ADMIN_ACTION);

        let refused = set(&f, &member, &repository, rules_of(false, 3, 0), 0).await;
        assert_err(
            refused,
            Status::Forbidden,
            MAY_NOT_SET_RULES,
            "a reader who is no admin or owner",
        );
        let hidden = set(&f, &stranger, &repository, rules_of(false, 3, 0), 0).await;
        assert_err(hidden, Status::NotFound, NO_REPOSITORY, "an admin grant without read");
        assert_eq!(stored_by(&p, &repository).await, None, "a refused write stores nothing");

        let first = set(
            &f,
            &admin,
            &repository,
            RepositoryRules {
                override_allowed: false,
                revision: 7,
                ..rules_of(false, 3, 0)
            },
            0,
        )
        .await
        .unwrap();
        assert_eq!(
            first,
            RepositoryRules {
                review_required: false,
                round_limit: 3,
                approvals_required: 0,
                override_allowed: false,
                revision: 1,
                required_checks: Default::default(),
                branch_cleanup: Default::default(),
                branch_approvals: Default::default(),
                path_owners: Default::default(),
            }
        );
        assert_eq!(
            f.svc.rules(Identity::user(&member), repository.clone()).await.unwrap(),
            first
        );
        assert_eq!(stored_by(&p, &repository).await.as_deref(), Some(admin.as_str()));

        let (global_admin, repo_owner) = (user(), user());
        for who in [&global_admin, &repo_owner] {
            f.authz.grant_read(who, &repository);
        }
        f.authz.grant_action(&global_admin, None, lorehubapi::ADMIN_ACTION);
        f.authz
            .grant_action(&repo_owner, Some(&repository), lorehubapi::OWNER_ACTION);
        let by_global_admin = set(&f, &global_admin, &repository, rules_of(false, 3, 0), 1).await;
        assert_eq!(
            by_global_admin.unwrap().revision,
            2,
            "an admin held globally may set them"
        );
        let by_repo_owner = set(&f, &repo_owner, &repository, rules_of(false, 3, 0), 2).await;
        assert_eq!(
            by_repo_owner.unwrap().revision,
            3,
            "an owner held on the repository may set them"
        );

        let second = set(&f, &owner, &repository, rules_of(true, 5, 2), 3).await.unwrap();
        assert_eq!(
            second,
            RepositoryRules {
                revision: 4,
                ..rules_of(true, 5, 2)
            },
            "a global owner may set them"
        );
        assert_eq!(stored_by(&p, &repository).await.as_deref(), Some(owner.as_str()));
        for (revision, what) in [
            (1, "a stale revision"),
            (0, "a first write over a stored row"),
            (second.revision + 1, "a revision never stored"),
        ] {
            assert_err(
                set(&f, &admin, &repository, rules_of(false, 1, 0), revision).await,
                Status::Conflict,
                RULES_MOVED,
                what,
            );
        }
        assert_err(
            set(&f, &admin, &other, rules_of(false, 1, 0), 1).await,
            Status::Conflict,
            RULES_MOVED,
            "a revision where none is stored",
        );
        assert_eq!(
            f.svc.rules(Identity::user(&member), repository.clone()).await.unwrap(),
            second,
            "a refused write changes nothing"
        );

        let bounds = [
            (rules_of(true, 0, 1), 2, "round_limit", "a round limit of 0"),
            (
                rules_of(true, MAX_ROUND_LIMIT + 1, 1),
                2,
                "round_limit",
                "a round limit over the cap",
            ),
            (rules_of(true, 2, -1), 2, "approvals_required", "negative approvals"),
            (
                rules_of(true, 2, MAX_APPROVALS_REQUIRED + 1),
                2,
                "approvals_required",
                "approvals over the cap",
            ),
            (rules_of(true, 2, 1), -1, "revision", "a negative revision"),
        ];
        for (rules, revision, msg, what) in bounds {
            assert_err(
                set(&f, &admin, &repository, rules, revision).await,
                Status::Invalid,
                msg,
                what,
            );
        }
        assert_err(
            set(&f, &admin, "Not-Hex", rules_of(true, 2, 1), 0).await,
            Status::Invalid,
            "repository must be",
            "a malformed repository",
        );
        let edges = set(
            &f,
            &admin,
            &repository,
            rules_of(true, MAX_ROUND_LIMIT, MAX_APPROVALS_REQUIRED),
            4,
        )
        .await
        .unwrap();
        assert_eq!(
            (edges.round_limit, edges.approvals_required, edges.revision),
            (MAX_ROUND_LIMIT, MAX_APPROVALS_REQUIRED, 5)
        );
        let low = set(&f, &admin, &repository, rules_of(true, 1, 0), 5).await.unwrap();
        assert_eq!((low.round_limit, low.approvals_required, low.revision), (1, 0, 6));
    })
    .await;
}

#[tokio::test]
async fn the_merge_gate_follows_the_rules_and_the_verdicts_at_the_head() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, rex, max, admin) = (user(), user(), user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.authz.grant_write(&rex, &repository);
        f.authz.grant_write(&max, &repository);
        for who in [&author, &rex, &max, &admin] {
            f.authz.grant_read(who, &repository);
        }
        f.authz
            .grant_action(&admin, Some(&repository), lorehubapi::ADMIN_ACTION);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&rex, "Rex#0002");
        f.directory.insert(&max, "Max#0003");
        let none_yet = vec!["0 of 1 required approvals at the current head".to_string()];

        let mr = create_with(&f, &author, &repository, &target, 0, &["Rex#0002"]).await;
        assert_eq!(
            gate(&f, &author, &mr.id).await,
            (false, none_yet.clone()),
            "the defaults need one approval"
        );
        verdict(&f, &rex, &mr.id, VERDICT_APPROVE).await;
        assert_eq!(
            gate(&f, &rex, &mr.id).await,
            (true, Vec::new()),
            "an approval at the head"
        );
        super::merge_checks::push_by(&f, &p, &repository, &mr.source_branch, &mr.source_head, &rev('d'), None).await;
        assert_eq!(
            gate(&f, &author, &mr.id).await,
            (false, none_yet.clone()),
            "an approval of an older head"
        );

        let changes = create_with(&f, &author, &repository, &target, 0, &["Rex#0002", "Max#0003"]).await;
        verdict(&f, &max, &changes.id, VERDICT_APPROVE).await;
        verdict(&f, &rex, &changes.id, VERDICT_REQUEST_CHANGES).await;
        let asked = vec!["Rex#0002 requested changes at the current head".to_string()];
        assert_eq!(
            gate(&f, &author, &changes.id).await,
            (false, asked.clone()),
            "changes requested under the limit outweigh an approval"
        );
        super::merge_checks::push_by(
            &f,
            &p,
            &repository,
            &changes.source_branch,
            &changes.source_head,
            &rev('e'),
            None,
        )
        .await;
        assert_eq!(
            gate(&f, &author, &changes.id).await,
            (false, none_yet.clone()),
            "a stale request for changes no longer blocks"
        );
        verdict(&f, &rex, &changes.id, VERDICT_REQUEST_CHANGES).await;
        assert_eq!(
            gate(&f, &author, &changes.id).await,
            (false, asked.clone()),
            "changes requested at the round limit still block"
        );

        let draft = create_with(&f, &author, &repository, &target, 1, &["Rex#0002"]).await;
        verdict(&f, &rex, &draft.id, VERDICT_APPROVE).await;
        let is_draft = (false, vec!["the merge request is a draft".to_string()]);
        assert_eq!(gate(&f, &author, &draft.id).await, is_draft);

        let closed = create_with(&f, &author, &repository, &target, 0, &["Rex#0002"]).await;
        verdict(&f, &rex, &closed.id, VERDICT_APPROVE).await;
        f.svc.close(Identity::user(&author), closed.id.clone()).await.unwrap();
        assert_eq!(
            gate(&f, &author, &closed.id).await,
            (false, vec!["the merge request is closed".to_string()])
        );

        let two = create_with(&f, &author, &repository, &target, 0, &["Rex#0002", "Max#0003"]).await;
        verdict(&f, &rex, &two.id, VERDICT_APPROVE).await;
        set(&f, &admin, &repository, rules_of(true, 2, 2), 0).await.unwrap();
        assert_eq!(
            gate(&f, &author, &two.id).await,
            (false, vec!["1 of 2 required approvals at the current head".to_string()])
        );
        verdict(&f, &max, &two.id, VERDICT_APPROVE).await;
        assert_eq!(
            gate(&f, &author, &two.id).await,
            (true, Vec::new()),
            "two approvals at the head"
        );

        set(&f, &admin, &repository, rules_of(false, 2, 2), 1).await.unwrap();
        let off = create_with(&f, &author, &repository, &target, 0, &["Rex#0002"]).await;
        assert_eq!(
            gate(&f, &author, &off.id).await,
            (true, Vec::new()),
            "review not required"
        );
        verdict(&f, &rex, &off.id, VERDICT_REQUEST_CHANGES).await;
        assert_eq!(
            gate(&f, &author, &off.id).await,
            (true, Vec::new()),
            "changes requested do not block with review off"
        );
        let off_draft = create_with(&f, &author, &repository, &target, 1, &["Rex#0002"]).await;
        assert_eq!(
            gate(&f, &author, &off_draft.id).await,
            is_draft,
            "a draft blocks with review off"
        );

        set(&f, &admin, &repository, rules_of(true, 1, 1), 2).await.unwrap();
        let limit_draft = create_with(&f, &author, &repository, &target, 1, &["Rex#0002"]).await;
        verdict(&f, &rex, &limit_draft.id, VERDICT_REQUEST_CHANGES).await;
        assert_eq!(
            gate(&f, &author, &limit_draft.id).await,
            (
                false,
                vec![
                    "the merge request is a draft".to_string(),
                    "Rex#0002 requested changes at the current head".to_string(),
                ]
            ),
            "a draft and changes requested block at the round limit"
        );
    })
    .await;
}

#[tokio::test]
async fn the_round_limit_lifts_only_the_approvals_and_an_override_lifts_changes_requested() {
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
        set(&f, &admin, &repository, rules_of(true, 1, 1), 0).await.unwrap();
        let asked = (
            false,
            vec!["Rex#0002 requested changes at the current head".to_string()],
        );

        let mr = create_with(&f, &author, &repository, &target, 0, &["Rex#0002"]).await;
        verdict(&f, &rex, &mr.id, VERDICT_REQUEST_CHANGES).await;
        assert_eq!(
            gate(&f, &author, &mr.id).await,
            asked.clone(),
            "changes requested at round limit 1 block, the approvals do not"
        );
        let head = rev('f');
        super::merge_checks::push_by(&f, &p, &repository, &mr.source_branch, &mr.source_head, &head, None).await;
        assert_eq!(
            gate(&f, &author, &mr.id).await,
            (true, Vec::new()),
            "no verdict and 0 approvals at the head pass at the round limit"
        );
        verdict(&f, &rex, &mr.id, VERDICT_REQUEST_CHANGES).await;
        assert_eq!(
            gate(&f, &author, &mr.id).await,
            asked,
            "changes requested past the round limit block"
        );
        f.svc
            .override_review(Identity::user(&author), mr.id.clone(), head, "ship it".to_string())
            .await
            .unwrap();
        assert_eq!(
            gate(&f, &author, &mr.id).await,
            (true, Vec::new()),
            "an override at the head lifts changes requested"
        );
    })
    .await;
}

#[tokio::test]
async fn the_purges_delete_the_rules_and_clear_their_writer() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (gone, kept) = (lore_id(), lore_id());
    let admin = user();
    let p = pool.clone();
    with_purge_cleanup(
        &pool,
        vec![gone.clone(), kept.clone()],
        vec![admin.clone()],
        async move {
            let _purges = PURGES.lock().await;
            let member = reader(&f, &gone, "Rex#0002");
            f.authz.grant_read(&member, &kept);
            for repository in [&gone, &kept] {
                f.authz.grant_read(&admin, repository);
                f.authz.grant_action(&admin, Some(repository), lorehubapi::ADMIN_ACTION);
                set(&f, &admin, repository, rules_of(false, 4, 0), 0).await.unwrap();
            }

            repository_changed(&f, &p, &gone, lorehubevents::CHANGE_UNREGISTERED).await;
            let refused = set(&f, &admin, &gone, rules_of(true, 4, 0), 1).await;
            assert_err(
                refused,
                Status::NotFound,
                NO_REPOSITORY,
                "rules of a repository being purged",
            );
            fired(&f, &p, schedulerevents::schedule_names::USER_PURGE).await;
            assert_eq!(
                stored_by(&p, &gone).await,
                None,
                "the repository sweep deletes its rules"
            );
            assert_eq!(
                f.svc.rules(Identity::user(&member), gone.clone()).await.unwrap(),
                RepositoryRules::default()
            );
            assert_eq!(
                stored_by(&p, &kept).await.as_deref(),
                Some(admin.as_str()),
                "another repository keeps its rules"
            );

            user_deleted(&f, &p, &admin).await;
            let refused = set(&f, &admin, &kept, rules_of(true, 4, 0), 1).await;
            assert_err(refused, Status::NotFound, NO_REPOSITORY, "a purged writer");
            fired(&f, &p, schedulerevents::schedule_names::USER_PURGE).await;
            assert_eq!(
                stored_by(&p, &kept).await.as_deref(),
                Some(""),
                "the user sweep clears the writer"
            );
            let rules = f.svc.rules(Identity::user(&member), kept.clone()).await.unwrap();
            assert_eq!(
                (rules.review_required, rules.round_limit, rules.revision),
                (false, 4, 1),
                "the rules stay"
            );
        },
    )
    .await;
}

#[test]
fn a_reviewer_without_a_handle_is_named_unknown_user_in_the_blockers() {
    let mr = reviewapi::MergeRequest {
        state: "open".into(),
        ..Default::default()
    };
    let reviewer = reviewapi::Reviewer {
        user_id: "u-1".into(),
        state: reviewapi::REVIEWER_CHANGES_REQUESTED.into(),
        current: true,
        rounds: 1,
        ..Default::default()
    };
    let blockers = crate::rules::merge_blockers(
        &mr,
        &[reviewer],
        &rules_of(true, 2, 0),
        Lifts::default(),
        &[],
        &OwnersAnswer::Nothing,
        None,
    )
    .lines;
    assert_eq!(
        blockers,
        vec!["unknown user requested changes at the current head".to_string()]
    );
}

#[test]
fn an_override_never_lifts_the_draft_or_state_blockers() {
    let head = "a".repeat(reviewapi::REVISION_LEN);
    let open_draft = reviewapi::MergeRequest {
        state: "open".into(),
        draft: 1,
        source_head: head.clone(),
        ..Default::default()
    };
    let overridden = Lifts {
        override_head: &head,
        nobody_else: false,
    };
    let blockers = crate::rules::merge_blockers(
        &open_draft,
        &[],
        &rules_of(true, 2, 1),
        overridden,
        &[],
        &OwnersAnswer::Nothing,
        None,
    )
    .lines;
    assert_eq!(blockers, vec!["the merge request is a draft".to_string()]);
    let closed = reviewapi::MergeRequest {
        state: "closed".into(),
        source_head: head.clone(),
        ..Default::default()
    };
    let blockers = crate::rules::merge_blockers(
        &closed,
        &[],
        &rules_of(true, 2, 1),
        overridden,
        &[],
        &OwnersAnswer::Nothing,
        None,
    )
    .lines;
    assert_eq!(blockers, vec!["the merge request is closed".to_string()]);
}

#[test]
fn a_malformed_review_head_is_invalid_and_a_revision_or_none_is_not() {
    use crate::conformance::conformance_review_head_rejected as rejected;
    assert!(rejected(reviewapi::REVISION_LEN + 1), "a head over the length");
    assert!(rejected(reviewapi::REVISION_LEN - 1), "a head under the length");
    assert!(!rejected(reviewapi::REVISION_LEN), "a revision passes the check");
    assert!(!rejected(0), "no head skips the check");
}
