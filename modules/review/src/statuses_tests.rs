//! `report_status`, the required checks and the merge gate over them.

use lorehubapi::{repository_resource_id, ADMIN_ACTION};
use reviewapi::{
    MergeRequestView, RepositoryRules, RequiredChecks, RevisionStatus, STATUS_ERROR, STATUS_FAILURE, STATUS_PENDING,
    STATUS_SUCCESS, VERDICT_APPROVE, VERDICT_REQUEST_CHANGES,
};

use super::merge_checks::push_by;
use super::purge::{fired, reader, repository_changed, sweep, user_deleted, with_purge_cleanup};
use super::*;
use crate::checks::{CHECKS_MOVED, MAY_NOT_SET_CHECKS};
use crate::purge::MRS_PER_FIRE;

pub(super) const TOKEN: &str = "lore_pat_secret-of-the-test";

/// Gives `owner` the report token `token` of `repository`.
pub(super) fn grant_token(f: &Fixture, token: &str, repository: &str, owner: &str) {
    let resource = repository_resource_id(repository).unwrap();
    f.report_tokens
        .owners
        .lock()
        .unwrap()
        .insert((token.to_string(), resource), owner.to_string());
}

/// A writer of `repository` holding [`TOKEN`] for it.
pub(super) fn reporter(f: &Fixture, repository: &str) -> String {
    let ci = reader(f, repository, "Ci#0001");
    grant_token(f, TOKEN, repository, &ci);
    ci
}

pub(super) async fn report_with(
    f: &Fixture,
    token: &str,
    repository: &str,
    revision: &str,
    context: &str,
    state: &str,
) -> Result<(), Error> {
    f.svc
        .report_status(
            token.to_string(),
            repository.to_string(),
            revision.to_string(),
            context.to_string(),
            state.to_string(),
            format!("{context} is {state}"),
            "https://ci.internal/run/1".to_string(),
        )
        .await
}

async fn report(f: &Fixture, repository: &str, revision: &str, context: &str, state: &str) {
    report_with(f, TOKEN, repository, revision, context, state)
        .await
        .unwrap();
}

/// A lorehub admin of `repository`.
fn admin(f: &Fixture, repository: &str) -> String {
    let id = user();
    f.authz.grant_read(&id, repository);
    f.authz.grant_action(&id, Some(repository), ADMIN_ACTION);
    id
}

pub(super) async fn require(
    f: &Fixture,
    caller: &str,
    repository: &str,
    contexts: &[&str],
    revision: i64,
) -> Result<RequiredChecks, Error> {
    f.svc
        .set_required_checks(
            Identity::user(caller),
            repository.to_string(),
            contexts.iter().map(|c| c.to_string()).collect(),
            revision,
        )
        .await
}

async fn view(f: &Fixture, caller: &str, merge_request_id: &str) -> MergeRequestView {
    f.svc
        .get(Identity::user(caller), merge_request_id.to_string(), String::new(), 0)
        .await
        .unwrap()
}

/// Turns review off, so only the checks can block.
async fn no_review(f: &Fixture, admin: &str, repository: &str) {
    let rules = RepositoryRules {
        review_required: false,
        ..RepositoryRules::default()
    };
    f.svc
        .set_rules(Identity::user(admin), repository.to_string(), rules, 0)
        .await
        .unwrap();
}

pub(super) async fn stored(pool: &PgPool, repository: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM review.revision_statuses WHERE repository = $1")
        .bind(repository)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn statuses(f: &Fixture, caller: &str, repository: &str, revision: &str) -> Vec<RevisionStatus> {
    f.svc
        .revision_statuses(Identity::user(caller), repository.to_string(), revision.to_string())
        .await
        .unwrap()
}

#[tokio::test]
async fn each_state_of_a_required_check_blocks_until_its_last_report_is_success() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let (boss, author) = (admin(&f, &repository), reader(&f, &repository, "Ann#0001"));
        reporter(&f, &repository);
        no_review(&f, &boss, &repository).await;
        let mr = create_with(&f, &author, &repository, &lore_id(), 0, &[]).await;
        let head = mr.source_head.as_str();

        let free = view(&f, &author, &mr.id).await;
        assert!(free.merge_allowed, "no required check: {:?}", free.merge_blockers);
        report(&f, &repository, head, "docs", STATUS_FAILURE).await;
        assert!(view(&f, &author, &mr.id).await.merge_allowed, "a check nobody requires");

        require(&f, &boss, &repository, &["build/win64", "tests"], 0)
            .await
            .unwrap();
        report(&f, &repository, head, "tests", STATUS_SUCCESS).await;
        let missing = view(&f, &author, &mr.id).await;
        assert_eq!(
            missing.merge_blockers,
            ["required check build/win64 is missing at the current head"]
        );
        assert_eq!(missing.required_checks, ["build/win64", "tests"]);
        assert!(!missing.merge_allowed && !missing.review_blocked);

        for (state, line) in [
            (
                STATUS_PENDING,
                "required check build/win64 is pending at the current head",
            ),
            (STATUS_FAILURE, "required check build/win64 failed at the current head"),
            (
                STATUS_ERROR,
                "required check build/win64 reported an error at the current head",
            ),
        ] {
            report(&f, &repository, head, "build/win64", state).await;
            let blocked = view(&f, &author, &mr.id).await;
            assert_eq!(blocked.merge_blockers, [line]);
            assert!(!blocked.merge_allowed && !blocked.review_blocked, "{state}");
        }

        report(&f, &repository, head, "build/win64", STATUS_SUCCESS).await;
        let passed = view(&f, &author, &mr.id).await;
        assert!(passed.merge_allowed, "{:?}", passed.merge_blockers);
        let shown: Vec<(&str, &str)> = passed
            .statuses
            .iter()
            .map(|s| (s.context.as_str(), s.state.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                ("build/win64", STATUS_SUCCESS),
                ("docs", STATUS_FAILURE),
                ("tests", STATUS_SUCCESS)
            ],
            "one row per context, the last report"
        );
        assert_eq!(passed.statuses[0].reporter_handle, "Ci#0001");
        assert_eq!(passed.statuses[0].description, "build/win64 is success");
        assert_eq!(passed.statuses, statuses(&f, &author, &repository, head).await);
    })
    .await;
}

#[tokio::test]
async fn a_push_after_a_success_blocks_again() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let (boss, author) = (admin(&f, &repository), reader(&f, &repository, "Ann#0001"));
        reporter(&f, &repository);
        no_review(&f, &boss, &repository).await;
        require(&f, &boss, &repository, &["build"], 0).await.unwrap();
        let mr = create_with(&f, &author, &repository, &lore_id(), 0, &[]).await;
        report(&f, &repository, &mr.source_head, "build", STATUS_SUCCESS).await;
        assert!(view(&f, &author, &mr.id).await.merge_allowed);

        push_by(&f, &p, &repository, &mr.source_branch, &mr.source_head, &rev('d'), None).await;
        let pushed = view(&f, &author, &mr.id).await;
        assert_eq!(pushed.merge_request.source_head, rev('d'));
        assert_eq!(
            pushed.merge_blockers,
            ["required check build is missing at the current head"]
        );
        assert!(
            pushed.statuses.is_empty(),
            "the old head's statuses are not the new head's"
        );
    })
    .await;
}

#[tokio::test]
async fn neither_an_override_nor_review_not_required_lifts_a_check() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let (boss, author) = (admin(&f, &repository), reader(&f, &repository, "Ann#0001"));
        let rex = reader(&f, &repository, "Rex#0001");
        reporter(&f, &repository);
        require(&f, &boss, &repository, &["build"], 0).await.unwrap();
        let mr = create_with(&f, &author, &repository, &lore_id(), 0, &["Rex#0001"]).await;
        let missing = "required check build is missing at the current head";

        f.svc
            .review(
                Identity::user(&rex),
                mr.id.clone(),
                VERDICT_REQUEST_CHANGES.into(),
                "no".into(),
                mr.source_head.clone(),
                String::new(),
                String::new(),
                Vec::new(),
            )
            .await
            .unwrap();
        let both = view(&f, &author, &mr.id).await;
        assert!(both.review_blocked);
        assert_eq!(both.merge_blockers.last().unwrap(), missing);
        assert!(both.merge_blockers.len() > 1, "{:?}", both.merge_blockers);

        f.svc
            .override_review(
                Identity::user(&author),
                mr.id.clone(),
                mr.source_head.clone(),
                "ship".into(),
            )
            .await
            .unwrap();
        let overridden = view(&f, &author, &mr.id).await;
        assert_eq!(overridden.merge_blockers, [missing]);
        assert!(!overridden.merge_allowed && !overridden.review_blocked);

        no_review(&f, &boss, &repository).await;
        let off = view(&f, &author, &mr.id).await;
        assert_eq!(off.merge_blockers, [missing]);
        require(&f, &boss, &repository, &[], 1).await.unwrap();
        assert!(
            view(&f, &author, &mr.id).await.merge_allowed,
            "an admin takes the check off"
        );
    })
    .await;
}

#[tokio::test]
async fn a_list_and_the_view_agree_on_every_merge_request() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, plain) = (lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone(), plain.clone()], async move {
        let (boss, author) = (admin(&f, &repository), reader(&f, &repository, "Ann#0001"));
        f.authz.grant_write(&author, &plain);
        let rex = reader(&f, &repository, "Rex#0001");
        reporter(&f, &repository);
        require(&f, &boss, &repository, &["build", "tests"], 0).await.unwrap();

        let mut expected: HashMap<String, bool> = HashMap::new();
        for (what, approved, states, allowed) in [
            ("missing", true, vec![], false),
            ("half", true, vec![("build", STATUS_SUCCESS)], false),
            (
                "failed",
                true,
                vec![("build", STATUS_SUCCESS), ("tests", STATUS_FAILURE)],
                false,
            ),
            (
                "passed",
                true,
                vec![("build", STATUS_SUCCESS), ("tests", STATUS_SUCCESS)],
                true,
            ),
            (
                "unreviewed",
                false,
                vec![("build", STATUS_SUCCESS), ("tests", STATUS_SUCCESS)],
                false,
            ),
        ] {
            let mr = create_with(&f, &author, &repository, &lore_id(), 0, &["Rex#0001"]).await;
            for (context, state) in states {
                report(&f, &repository, &mr.source_head, context, state).await;
            }
            if approved {
                f.svc
                    .review(
                        Identity::user(&rex),
                        mr.id.clone(),
                        VERDICT_APPROVE.into(),
                        String::new(),
                        mr.source_head.clone(),
                        String::new(),
                        String::new(),
                        Vec::new(),
                    )
                    .await
                    .unwrap_or_else(|e| panic!("{what}: {}", e.msg));
            }
            expected.insert(mr.id, allowed);
        }
        let closed = create_with(&f, &author, &repository, &lore_id(), 0, &[]).await;
        report(&f, &repository, &closed.source_head, "build", STATUS_SUCCESS).await;
        set_state(&p, &closed.id, "closed").await;
        expected.insert(closed.id, false);
        let draft = create_with(&f, &author, &plain, &lore_id(), 1, &[]).await;
        expected.insert(draft.id, false);

        let page = f
            .svc
            .list(
                Identity::user(&author),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                0,
                true,
            )
            .await
            .unwrap();
        let listed: HashMap<String, bool> = page
            .review_states
            .iter()
            .map(|s| (s.merge_request_id.clone(), s.merge_allowed))
            .collect();
        assert_eq!(listed, expected);
        for (id, allowed) in &listed {
            let one = view(&f, &author, id).await;
            assert_eq!(one.merge_allowed, *allowed, "{:?}", one.merge_blockers);
        }
    })
    .await;
}

#[tokio::test]
async fn a_refused_report_stores_nothing_and_does_not_tell_why() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, other) = (lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone(), other.clone()], async move {
        let ci = reporter(&f, &repository);
        grant_token(&f, "lore_pat_of-the-other", &other, &ci);
        let over_cap = "t".repeat(accountsapi::MAX_OPAQUE_TOKEN_BYTES + 1);
        for (token, what) in [
            ("lore_pat_of-the-other", "a token of another repository"),
            ("lore_pat_unknown", "an unknown token"),
            ("", "no token"),
            (over_cap.as_str(), "a token over the cap"),
        ] {
            let e = report_with(&f, token, &repository, &rev('a'), "build", STATUS_SUCCESS)
                .await
                .expect_err(what);
            assert_eq!(
                (e.status, e.msg.as_str()),
                (Status::Unauthorized, REPORT_TOKEN_REFUSED),
                "{what}"
            );
        }
        let e = report_with(&f, TOKEN, &other, &rev('a'), "build", STATUS_SUCCESS)
            .await
            .expect_err("the token of this repository on the other");
        assert_eq!((e.status, e.msg.as_str()), (Status::Unauthorized, REPORT_TOKEN_REFUSED));

        f.authz.revoke_write(&ci, &repository);
        let e = report_with(&f, TOKEN, &repository, &rev('a'), "build", STATUS_SUCCESS)
            .await
            .expect_err("an owner without write");
        assert_eq!((e.status, e.msg.as_str()), (Status::Unauthorized, REPORT_TOKEN_REFUSED));
        f.authz.grant_write(&ci, &repository);

        // An accounts-svc without the op answers NotFound; neither it nor an outage may read as a refusal.
        let failures: [fn() -> Error; 2] = [|| Error::unavailable("down"), || Error::not_found("unknown method")];
        for failure in failures {
            *f.report_tokens.failure.lock().unwrap() = Some(failure);
            let e = report_with(&f, TOKEN, &repository, &rev('a'), "build", STATUS_SUCCESS)
                .await
                .expect_err("accounts did not answer");
            assert_eq!(e.status, Status::Unavailable);
            assert!(!e.msg.contains(TOKEN));
        }
        *f.report_tokens.failure.lock().unwrap() = None;
        f.authz.unreachable_for(&ci);
        let e = report_with(&f, TOKEN, &repository, &rev('a'), "build", STATUS_SUCCESS)
            .await
            .expect_err("authz down");
        assert_eq!(e.status, Status::Unavailable);
        f.authz.unreachable_for.lock().unwrap().clear();
        assert_eq!(stored(&p, &repository).await + stored(&p, &other).await, 0);

        report(&f, &repository, &rev('a'), "build", STATUS_SUCCESS).await;
        let row: String = sqlx::query_scalar("SELECT s::text FROM review.revision_statuses s WHERE repository = $1")
            .bind(&repository)
            .fetch_one(&p)
            .await
            .unwrap();
        assert!(row.contains(&ci) && !row.contains(TOKEN), "{row}");
    })
    .await;
}

#[tokio::test]
async fn the_required_list_has_its_own_revision_and_set_rules_leaves_it() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let (boss, second) = (admin(&f, &repository), admin(&f, &repository));
        let writer = reader(&f, &repository, "Ann#0001");
        assert_err(
            require(&f, &writer, &repository, &["build"], 0).await,
            Status::Forbidden,
            MAY_NOT_SET_CHECKS,
            "a writer",
        );
        assert_err(
            require(&f, &user(), &repository, &["build"], 0).await,
            Status::NotFound,
            NO_REPOSITORY,
            "a caller without read",
        );

        let first = require(&f, &boss, &repository, &["tests", "build"], 0).await.unwrap();
        assert_eq!(first.contexts, ["tests", "build"], "the order it was set in");
        assert_eq!(first.revision, 1);
        assert_err(
            require(&f, &second, &repository, &["lint"], 0).await,
            Status::Conflict,
            CHECKS_MOVED,
            "the second admin saw no list",
        );
        let next = require(&f, &second, &repository, &["build"], 1).await.unwrap();
        assert_eq!(next.revision, 2);
        assert_err(
            require(&f, &boss, &repository, &[], 1).await,
            Status::Conflict,
            CHECKS_MOVED,
            "the first admin's list is old",
        );

        // An older client's request names no required checks at all.
        let old: RepositoryRules = serde_json::from_value(serde_json::json!({
            "review_required": false, "round_limit": 3, "approvals_required": 0, "override_allowed": false, "revision": 0,
        }))
        .unwrap();
        let answer = f
            .svc
            .set_rules(Identity::user(&boss), repository.clone(), old, 0)
            .await
            .unwrap();
        assert_eq!((answer.round_limit, answer.revision), (3, 1));
        assert_eq!(answer.required_checks, next, "set_rules answers the stored list");
        let read = f
            .svc
            .rules(Identity::user(&writer), repository.clone())
            .await
            .unwrap();
        assert_eq!(read, answer);
    })
    .await;
}

#[tokio::test]
async fn a_public_read_has_no_description_url_or_reporter() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let author = reader(&f, &repository, "Ann#0001");
        reporter(&f, &repository);
        let mr = create_with(&f, &author, &repository, &lore_id(), 0, &[]).await;
        report(&f, &repository, &mr.source_head, "build", STATUS_PENDING).await;
        let public = || {
            f.svc
                .public_revision_statuses(repository.clone(), mr.source_head.clone())
        };
        assert_err(public().await, Status::NotFound, NO_REPOSITORY, "a private repository");
        assert_err(
            f.svc
                .revision_statuses(Identity::user(user()), repository.clone(), mr.source_head.clone())
                .await,
            Status::NotFound,
            NO_REPOSITORY,
            "a caller without read",
        );

        f.lore.public.lock().unwrap().push(repository.clone());
        let signed_in = statuses(&f, &author, &repository, &mr.source_head).await;
        assert!(!signed_in[0].description.is_empty() && !signed_in[0].url.is_empty());
        let expected = [RevisionStatus {
            context: "build".into(),
            state: STATUS_PENDING.into(),
            updated_at: signed_in[0].updated_at.clone(),
            ..RevisionStatus::default()
        }];
        assert_eq!(public().await.unwrap(), expected);
        let public_view = f.svc.public_get(mr.id.clone(), String::new(), 0).await.unwrap();
        assert_eq!(public_view.statuses, expected);
    })
    .await;
}

#[tokio::test]
async fn a_purged_user_is_gone_from_the_statuses_and_the_list() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let gone = user();
    let p = pool.clone();
    let users = vec![gone.clone()];
    with_purge_cleanup(&pool, vec![repository.clone()], users, async move {
        let _purges = PURGES.lock().await;
        f.authz.grant_write(&gone, &repository);
        f.authz.grant_action(&gone, Some(&repository), ADMIN_ACTION);
        f.directory.insert(&gone, "Gone#0001");
        grant_token(&f, TOKEN, &repository, &gone);
        let stays = reader(&f, &repository, "Ann#0001");
        grant_token(&f, "lore_pat_ann", &repository, &stays);
        report(&f, &repository, &rev('a'), "build", STATUS_SUCCESS).await;
        report_with(&f, "lore_pat_ann", &repository, &rev('a'), "lint", STATUS_SUCCESS)
            .await
            .unwrap();
        require(&f, &gone, &repository, &["build"], 0).await.unwrap();

        user_deleted(&f, &p, &gone).await;
        let e = report_with(&f, TOKEN, &repository, &rev('b'), "build", STATUS_SUCCESS)
            .await
            .expect_err("a deleted owner's token");
        assert_eq!((e.status, e.msg.as_str()), (Status::Unauthorized, REPORT_TOKEN_REFUSED));
        fired(&f, &p, schedulerevents::schedule_names::USER_PURGE).await;

        let left = statuses(&f, &stays, &repository, &rev('a')).await;
        let reporters: Vec<(&str, &str, &str)> = left
            .iter()
            .map(|s| (s.context.as_str(), s.state.as_str(), s.reporter_handle.as_str()))
            .collect();
        assert_eq!(
            reporters,
            [("build", STATUS_SUCCESS, ""), ("lint", STATUS_SUCCESS, "Ann#0001")]
        );
        let named: i64 = sqlx::query_scalar(
            "SELECT (SELECT count(*) FROM review.revision_statuses WHERE reporter_id = $1) \
                  + (SELECT count(*) FROM review.required_checks WHERE updated_by = $1)",
        )
        .bind(&gone)
        .fetch_one(&p)
        .await
        .unwrap();
        assert_eq!(named, 0);
        let rules = f.svc.rules(Identity::user(&stays), repository.clone()).await.unwrap();
        assert_eq!(rules.required_checks.contexts, ["build"], "the list stays");
    })
    .await;
}

#[tokio::test]
async fn a_purged_repository_keeps_no_status_and_no_required_check() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_purge_cleanup(&pool, vec![repository.clone()], Vec::new(), async move {
        let _purges = PURGES.lock().await;
        let boss = admin(&f, &repository);
        reporter(&f, &repository);
        report(&f, &repository, &rev('a'), "build", STATUS_SUCCESS).await;
        require(&f, &boss, &repository, &["build"], 0).await.unwrap();

        repository_changed(&f, &p, &repository, lorehubevents::CHANGE_UNREGISTERED).await;
        assert_err(
            require(&f, &boss, &repository, &["lint"], 1).await,
            Status::NotFound,
            NO_REPOSITORY,
            "a list for a repository being removed",
        );
        assert_err(
            report_with(&f, TOKEN, &repository, &rev('a'), "lint", STATUS_SUCCESS).await,
            Status::Unavailable,
            REPOSITORY_PURGING,
            "a report before the sweep",
        );
        fired(&f, &p, schedulerevents::schedule_names::USER_PURGE).await;
        let e = report_with(&f, TOKEN, &repository, &rev('a'), "lint", STATUS_SUCCESS)
            .await
            .expect_err("a report after the sweep");
        assert_eq!((e.status, e.msg.as_str()), (Status::Unauthorized, REPORT_TOKEN_REFUSED));
        assert_eq!(stored(&p, &repository).await, 0);
        let lists: i64 = sqlx::query_scalar("SELECT count(*) FROM review.required_checks WHERE repository = $1")
            .bind(&repository)
            .fetch_one(&p)
            .await
            .unwrap();
        assert_eq!(lists, 0);
    })
    .await;
}

/// The report has passed the token and the write check when the repository goes away under it, also when it is
/// registered again at once.
#[tokio::test]
async fn a_report_caught_by_the_repository_purge_leaves_no_row() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (removed, registered_again) = (lore_id(), lore_id());
    let p = pool.clone();
    let repositories = vec![removed.clone(), registered_again.clone()];
    with_purge_cleanup(&pool, repositories, Vec::new(), async move {
        let _purges = PURGES.lock().await;
        for (repository, again) in [(removed, false), (registered_again, true)] {
            reporter(&f, &repository);
            let mut purging = p.begin().await.unwrap();
            let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
                .fetch_one(&mut *purging)
                .await
                .unwrap();
            let store = &f.svc.store;
            store.lock_repository_tx(&mut purging, &repository).await.unwrap();
            let (racer, r) = (f.clone(), repository.clone());
            let racing =
                tokio::spawn(async move { report_with(&racer, TOKEN, &r, &rev('a'), "build", STATUS_SUCCESS).await });
            wait_blocked_by(&p, blocker, &racing, "report_status").await;
            store
                .plant_purged_repository_tx(&mut purging, &repository)
                .await
                .unwrap();
            if again {
                store.clear_after_sweep_tx(&mut purging, &repository).await.unwrap();
                f.svc.sweep_purged(&mut purging, MRS_PER_FIRE).await.unwrap();
            }
            purging.commit().await.unwrap();
            assert_err(
                racing.await.unwrap(),
                Status::Unavailable,
                REPOSITORY_PURGING,
                "a report across the purge",
            );
            sweep(&f, &p, MRS_PER_FIRE).await;
            assert_eq!(stored(&p, &repository).await, 0, "registered again: {again}");
        }
    })
    .await;
}
