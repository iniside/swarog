//! The missing approvals of an author who works alone: the gate of `get`, `list`, `publicGet` and `merge_now` over
//! lorehub's `others_may_review`. Who counts as somebody else is pinned in lorehub's tests.

use reviewapi::{ListReviewState, MERGE_MERGED, VERDICT_REQUEST_CHANGES};

use super::merge_checks::{open_request, PASSES};
use super::merge_now::{attempts, entered, gate, merge_with, override_gate, view, TOKEN};
use super::owner_gate::{Scene, MAPS};
use super::owner_reads::{owner_pass, OWNER_PASSES};
use super::path_owners::admin;
use super::purge::reader;
use super::statuses::require;
use super::*;

const MISSING: &str = "0 of 1 required approvals at the current head";

/// An open merge request whose author may merge it; nobody else is known on `repository`.
async fn alone(f: &Fixture, repository: &str) -> MergeRequest {
    let mr = open_request(f, repository, &lore_id(), &lore_id()).await;
    let pair = (repository.to_string(), mr.author_id.clone());
    f.lore.alone.lock().unwrap().push(pair);
    mr
}

fn join(f: &Fixture) {
    f.lore.alone.lock().unwrap().clear();
}

async fn merge(f: &Fixture, mr: &MergeRequest) -> Result<reviewapi::MergeAnswer, Error> {
    merge_with(f, &mr.author_id, mr, "merge", TOKEN).await
}

async fn listed(f: &Fixture, mr: &MergeRequest) -> ListReviewState {
    let none = String::new;
    let (caller, repository) = (Identity::user(&mr.author_id), mr.repository.clone());
    let page = f
        .svc
        .list(caller, repository, none(), none(), none(), none(), 0, true)
        .await;
    page.unwrap().review_states.remove(0)
}

#[tokio::test]
async fn missing_approvals_do_not_hold_an_author_nobody_else_can_approve() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let mr = alone(&f, &repository).await;
        let seen = view(&f, &mr.author_id, &mr).await;
        assert!(
            seen.merge_allowed && seen.approvals_waived && !seen.review_blocked,
            "{:?}",
            seen.merge_blockers
        );
        assert_eq!(
            (seen.approvals, seen.approvals_required),
            (0, Some(1)),
            "the number stays"
        );
        assert!(listed(&f, &mr).await.merge_allowed);
        f.lore.public.lock().unwrap().push(repository.clone());
        let public = f.svc.public_get(mr.id.clone(), String::new(), 0).await.unwrap();
        assert!(public.merge_allowed && public.approvals_waived);

        assert_eq!(merge(&f, &mr).await.unwrap().state, MERGE_MERGED);
        let merged = view(&f, &mr.author_id, &mr).await;
        assert!(!merged.approvals_waived, "nothing is waited for any more");
    })
    .await;
}

#[tokio::test]
async fn somebody_else_a_failed_a_late_and_an_overtaken_answer_leave_the_approvals_required() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let mr = alone(&f, &repository).await;
        for what in [
            "somebody else",
            "a failed read",
            "a lorehub without the method",
            "a hanging read",
        ] {
            match what {
                "somebody else" => join(&f),
                "a failed read" => {
                    let pair = (repository.clone(), mr.author_id.clone());
                    f.lore.alone.lock().unwrap().push(pair);
                    *f.lore.others_failure.lock().unwrap() = Some(|| Error::unavailable("lorehub down"));
                }
                "a lorehub without the method" => {
                    *f.lore.others_failure.lock().unwrap() = Some(|| Error::not_found("unknown method"));
                }
                _ => *f.lore.others_hang.lock().unwrap() = true,
            }
            let seen = view(&f, &mr.author_id, &mr).await;
            assert_eq!(seen.merge_blockers, [MISSING], "{what}");
            assert!(!seen.approvals_waived && seen.review_blocked, "{what}");
            assert!(!listed(&f, &mr).await.merge_allowed, "{what}");
            assert_err(merge(&f, &mr).await, Status::Conflict, MISSING, what);
        }
        assert!(f.merges.builds.lock().unwrap().is_empty());

        *f.lore.others_hang.lock().unwrap() = false;
        *f.lore.others_failure.lock().unwrap() = None;
        assert!(view(&f, &mr.author_id, &mr).await.merge_allowed, "read again");
        // lorehub still says nobody, and a reviewer who may review is there.
        let rex = reader(&f, &repository, "Rex#0004");
        sqlx::query(
            "INSERT INTO review.reviewers (merge_request_id, user_id, handle, state, ord) VALUES ($1::uuid, $2, 'Rex#0004', 'requested', 0)",
        )
        .bind(&mr.id)
        .bind(&rex)
        .execute(&p)
        .await
        .unwrap();
        assert_eq!(view(&f, &mr.author_id, &mr).await.merge_blockers, [MISSING]);
        assert_err(merge(&f, &mr).await, Status::Conflict, MISSING, "a reviewer");
        assert!(attempts(&p, &mr).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_member_who_joins_while_the_merge_is_built_stops_it() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let mr = alone(&f, &repository).await;
        assert!(view(&f, &mr.author_id, &mr).await.merge_allowed);
        let built = gate();
        *f.merges.build_gate.lock().unwrap() = Some(built.clone());
        let merging = {
            let (f, mr) = (f.clone(), mr.clone());
            tokio::spawn(async move { merge(&f, &mr).await })
        };
        entered(&built).await;
        join(&f);
        built.1.notify_one();
        assert_err(
            merging.await.unwrap(),
            Status::Conflict,
            MISSING,
            "joined during the build",
        );
        assert!(f.merges.pushes.lock().unwrap().is_empty());
        assert!(attempts(&p, &mr).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn only_the_approvals_are_waived() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let mr = alone(&f, &repository).await;
        let boss = admin(&f, &repository);
        require(&f, &boss, &repository, &["ci/build"], 0).await.unwrap();
        let seen = view(&f, &mr.author_id, &mr).await;
        assert_eq!(
            seen.merge_blockers,
            ["required check ci/build is missing at the current head"]
        );
        assert!(seen.approvals_waived && !seen.review_blocked);
        assert_err(merge(&f, &mr).await, Status::Conflict, "ci/build", "a required check");
        require(&f, &boss, &repository, &[], 1).await.unwrap();

        let rex = reader(&f, &repository, "Rex#0004");
        let none = String::new;
        let (who, id, verdict) = (Identity::user(&rex), mr.id.clone(), VERDICT_REQUEST_CHANGES.to_string());
        let sent = f
            .svc
            .review(who, id, verdict, none(), none(), none(), none(), Vec::new())
            .await;
        sent.unwrap();
        let seen = view(&f, &mr.author_id, &mr).await;
        assert_eq!(
            seen.merge_blockers,
            ["Rex#0004 requested changes at the current head", MISSING]
        );
        assert_err(
            merge(&f, &mr).await,
            Status::Conflict,
            "requested changes",
            "changes requested",
        );

        f.lore.others_calls.lock().unwrap().clear();
        override_gate(&f, &mr).await;
        let seen = view(&f, &mr.author_id, &mr).await;
        assert!(seen.merge_allowed && !seen.approvals_waived, "the override lifted them");
        assert!(
            f.lore.others_calls.lock().unwrap().is_empty(),
            "asked only where it decides"
        );
    })
    .await;
}

#[tokio::test]
async fn an_author_alone_still_waits_for_the_code_owners() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = OWNER_PASSES.lock().await;
        reader(&f, &repository, "Ola#0005");
        let scene = Scene::new(&f, &repository, &[(MAPS, &["Ola#0005"])]).await;
        let one_approval = reviewapi::RepositoryRules {
            round_limit: 9,
            ..Default::default()
        };
        let boss = Identity::user(&scene.boss);
        f.svc
            .set_rules(boss, repository.clone(), one_approval, 1)
            .await
            .unwrap();
        let mr = scene.request_by(&f, &scene.author, &["Content/Maps/Lobby.umap"]).await;
        owner_pass(&f, &repository).await;
        let pair = (repository.clone(), mr.author_id.clone());
        f.lore.alone.lock().unwrap().push(pair);
        let seen = view(&f, &mr.author_id, &mr).await;
        assert!(seen.approvals_waived && seen.review_blocked && !seen.merge_allowed);
        assert!(seen.code_owners.awaited);
        assert!(
            matches!(&seen.merge_blockers[..], [line] if line.contains(MAPS)),
            "{:?}",
            seen.merge_blockers
        );
        assert_err(merge(&f, &mr).await, Status::Conflict, "code owner", "code owners");
    })
    .await;
}
