//! `update_branch` over the fake lorehub: what it refuses, what it pushes, and how it and a merge of the same request
//! end when they meet. The tests that open merge requests run one at a time (`PASSES`).

use std::time::Duration;

use lorehubapi::{BuildRefusal, ClashKind, MergeClash, MergeLock, PushOutcome, PushRefusal};
use reviewapi::{
    MergeAnswer, UpdateAnswer, MERGE_MERGED, PATH_CONFLICT, PATH_LINK, PATH_LOCKED, REFUSED_CONFLICTS, REFUSED_LOCKED,
    REFUSED_SOURCE_MOVED, UPDATE_DONE, UPDATE_NOTHING_NEW, UPDATE_REFUSED, UPDATE_UNKNOWN, VERDICT_APPROVE,
};

use super::merge_checks::{open_request, pass, push_by, PASSES};
use super::merge_now::{attempts, entered, gate, merge_with, override_gate, stored, view, TOKEN};
use super::purge::reader;
use super::*;
use crate::checks::{AGENT_MAY_NOT_UPDATE, MERGE_RUNNING, NO_SOURCE_TO_UPDATE};

async fn update(f: &Fixture, who: &str, mr: &MergeRequest) -> Result<UpdateAnswer, Error> {
    let (head, token) = (mr.source_head.clone(), TOKEN.to_string());
    f.svc
        .update_branch(Identity::user(who), mr.id.clone(), head, token)
        .await
}

fn spawn(f: &Fixture, who: &str, mr: &MergeRequest) -> tokio::task::JoinHandle<Result<UpdateAnswer, Error>> {
    let (f, who, mr) = (f.clone(), who.to_string(), mr.clone());
    tokio::spawn(async move { update(&f, &who, &mr).await })
}

fn spawn_merge(f: &Fixture, who: &str, mr: &MergeRequest) -> tokio::task::JoinHandle<Result<MergeAnswer, Error>> {
    let (f, who, mr) = (f.clone(), who.to_string(), mr.clone());
    tokio::spawn(async move { merge_with(&f, &who, &mr, "merge", TOKEN).await })
}

/// An open merge request and somebody who may write.
async fn ready(f: &Fixture, repository: &str) -> (MergeRequest, String) {
    let mr = open_request(f, repository, &lore_id(), &lore_id()).await;
    (mr, reader(f, repository, "Mia#0003"))
}

fn reason(answer: &UpdateAnswer) -> &str {
    answer.refusal.as_ref().map_or("", |refusal| refusal.reason.as_str())
}

#[tokio::test]
async fn an_update_moves_the_request_by_its_push_alone_and_approvals_lapse() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let (mr, mia) = ready(&f, &repository).await;
        let none = String::new;
        let (who, id, approve) = (Identity::user(&mia), mr.id.clone(), VERDICT_APPROVE.to_string());
        f.svc
            .review(who, id, approve, none(), none(), none(), none(), Vec::new())
            .await
            .unwrap();
        assert!(view(&f, &mia, &mr).await.merge_allowed);

        let answer = update(&f, &mia, &mr).await.unwrap();
        let (build, push) = (
            f.merges.update_builds.lock().unwrap().remove(0),
            f.merges.update_pushes.lock().unwrap().remove(0),
        );
        assert_eq!((answer.state.as_str(), &answer.head), (UPDATE_DONE, &push.revision));
        assert_eq!(answer.refusal, None);
        let (n, source, target) = (mr.number, &mr.source_branch, &mr.target_branch);
        assert_eq!(
            build.message,
            format!("Merge branch-{target} into branch-{source}\n\nMerge request !{n}, updated in the portal.")
        );
        assert_eq!((&build.branch, &build.from_branch), (source, target));
        assert_eq!((&push.branch, &push.head), (source, &mr.source_head));
        assert_eq!(
            (&build.head, &build.person, &push.person),
            (&mr.source_head, &mia, &mia)
        );
        assert_eq!((build.token.as_str(), push.token.as_str()), (TOKEN, TOKEN));

        assert_eq!(
            stored(&f, &mr).await.source_head,
            mr.source_head,
            "left to the push event"
        );
        push_by(&f, &p, &repository, source, &mr.source_head, &answer.head, Some(&mia)).await;
        assert!(!pass(&f, &repository).await.is_empty(), "the push queues a merge check");
        let shown = view(&f, &mia, &mr).await;
        assert_eq!(
            (
                shown.merge_request.source_head.as_str(),
                shown.merge_request.state.as_str()
            ),
            (answer.head.as_str(), "open")
        );
        assert!(!shown.merge_allowed, "the approval was of the old head");
        assert!(events_of(&p, "review.merged", &mr.id).await.is_empty());
        assert!(attempts(&p, &mr).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn who_may_not_update_and_what_cannot_be_updated() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let (mr, mia) = ready(&f, &repository).await;
        let refused = |answer: Result<UpdateAnswer, Error>, status, text: &'static str, what| {
            assert_err(answer, status, text, what);
            assert!(f.merges.update_builds.lock().unwrap().is_empty(), "{what}");
        };
        let set = |sql: &'static str| sqlx::query(sql).bind(&mr.id).execute(&p);

        let stranger = user();
        f.authz.grant_read(&stranger, &repository);
        refused(
            update(&f, &stranger, &mr).await,
            Status::Forbidden,
            NOT_WRITER,
            "a reader",
        );
        refused(update(&f, &user(), &mr).await, Status::NotFound, "", "nobody here");
        f.agents.insert(&mia, &stranger);
        refused(
            update(&f, &mia, &mr).await,
            Status::Forbidden,
            AGENT_MAY_NOT_UPDATE,
            "an agent",
        );
        f.agents.parents.lock().unwrap().clear();
        *f.agents.down.lock().unwrap() = true;
        refused(
            update(&f, &mia, &mr).await,
            Status::Unavailable,
            "try again",
            "an unread agent",
        );
        *f.agents.down.lock().unwrap() = false;
        for state in ["closed", "merged"] {
            set_state(&p, &mr.id, state).await;
            refused(update(&f, &mia, &mr).await, Status::Conflict, NOT_OPEN, state);
        }
        set_state(&p, &mr.id, "open").await;
        set("INSERT INTO review.deleted_branches (repository, branch, name) \
             SELECT repository, source_branch, 'gone' FROM review.merge_requests WHERE id = $1::uuid")
        .await
        .unwrap();
        let gone = update(&f, &mia, &mr).await;
        refused(gone, Status::Conflict, NO_SOURCE_TO_UPDATE, "a deleted source");
        set("DELETE FROM review.deleted_branches d USING review.merge_requests m \
             WHERE m.id = $1::uuid AND d.repository = m.repository")
        .await
        .unwrap();

        // Not noted here yet.
        f.lore.unknown.lock().unwrap().push(mr.source_branch.clone());
        assert_eq!(reason(&update(&f, &mia, &mr).await.unwrap()), "not_found");
        f.lore.unknown.lock().unwrap().clear();
        let seen_before = MergeRequest {
            source_head: rev('e'),
            ..mr.clone()
        };
        let moved = update(&f, &mia, &seen_before).await.unwrap();
        assert_eq!(
            (moved.state.as_str(), reason(&moved)),
            (UPDATE_REFUSED, REFUSED_SOURCE_MOVED)
        );
        assert!(f.merges.update_builds.lock().unwrap().is_empty());

        set("UPDATE review.merge_requests SET draft = true WHERE id = $1::uuid")
            .await
            .unwrap();
        assert!(!view(&f, &mia, &mr).await.merge_allowed);
        assert_eq!(
            update(&f, &mia, &mr).await.unwrap().state,
            UPDATE_DONE,
            "a blocked draft"
        );
    })
    .await;
}

#[tokio::test]
async fn what_an_update_answers() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let (mr, mia) = ready(&f, &repository).await;
        let build = |refusal| *f.merges.refuse_build.lock().unwrap() = refusal;
        build(Some(BuildRefusal::NothingToMerge));
        let answer = update(&f, &mia, &mr).await.unwrap();
        assert_eq!((answer.state.as_str(), answer.refusal), (UPDATE_NOTHING_NEW, None));
        let clash = |path: &str, kind| MergeClash {
            path: path.into(),
            kind,
        };
        let clashes = vec![clash("a.txt", ClashKind::Conflict), clash("lib", ClashKind::Link)];
        build(Some(BuildRefusal::Clashes { clashes, total: 2 }));
        let refusal = update(&f, &mia, &mr).await.unwrap().refusal.unwrap();
        assert_eq!((refusal.reason.as_str(), refusal.paths_total), (REFUSED_CONFLICTS, 2));
        let paths: Vec<_> = refusal
            .paths
            .iter()
            .map(|p| (p.path.as_str(), p.kind.as_str()))
            .collect();
        assert_eq!(paths, [("a.txt", PATH_CONFLICT), ("lib", PATH_LINK)]);
        assert!(view(&f, &mia, &mr).await.last_refusal.is_none(), "it is no merge's");
        build(Some(BuildRefusal::SourceMoved { head: rev('e') }));
        assert_eq!(reason(&update(&f, &mia, &mr).await.unwrap()), REFUSED_SOURCE_MOVED);
        build(Some(BuildRefusal::Unreachable));
        assert_eq!(reason(&update(&f, &mia, &mr).await.unwrap()), "unreachable");
        build(None);
        assert!(f.merges.update_pushes.lock().unwrap().is_empty());

        f.directory.insert("lock-holder", "Hal#0006");
        *f.merges.refuse_push.lock().unwrap() = Some(|| {
            let locks = vec![MergeLock {
                path: "Maps/Lobby.umap".into(),
                owner_id: "lock-holder".into(),
                branch: lore_id(),
            }];
            Ok(PushOutcome::NotSent(PushRefusal::Locked { locks, total: 1 }))
        });
        let refusal = update(&f, &mia, &mr).await.unwrap().refusal.unwrap();
        assert_eq!(refusal.reason, REFUSED_LOCKED);
        let held = &refusal.paths[0];
        assert_eq!(
            (held.path.as_str(), held.kind.as_str(), held.owner_handle.as_str()),
            ("Maps/Lobby.umap", PATH_LOCKED, "Hal#0006")
        );
        *f.merges.refuse_push.lock().unwrap() = Some(|| Ok(PushOutcome::Refused(PushRefusal::NotAllowed)));
        let refusal = update(&f, &mia, &mr).await.unwrap().refusal.unwrap();
        assert_eq!(refusal.reason, "not_allowed");
        assert!(refusal.text.contains("source branch"), "{}", refusal.text);
    })
    .await;
}

#[tokio::test]
async fn a_lost_answer_is_unknown_unless_the_branch_tells() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let (mr, mia) = ready(&f, &repository).await;
        for lost in [
            (|| Ok(PushOutcome::Unanswered)) as fn() -> Result<PushOutcome, Error>,
            || Err(Error::unavailable("the edge broke")),
        ] {
            *f.merges.refuse_push.lock().unwrap() = Some(lost);
            let answer = update(&f, &mia, &mr).await.unwrap();
            assert_eq!(
                (answer.state.as_str(), answer.refusal),
                (UPDATE_UNKNOWN, None),
                "it may still land"
            );
        }
        *f.merges.refuse_push.lock().unwrap() = None;

        *f.merges.lose_answer.lock().unwrap() = true;
        let answer = update(&f, &mia, &mr).await.unwrap();
        assert_eq!(
            (answer.state.as_str(), answer.head),
            (UPDATE_DONE, f.merges.head(&mr.source_branch))
        );
        // The push event is not delivered yet: the request still shows the old head.
        let again = update(&f, &mia, &mr).await.unwrap();
        assert_eq!(reason(&again), REFUSED_SOURCE_MOVED, "the same update lands once");
    })
    .await;
}

#[tokio::test]
async fn a_slow_push_is_unknown_and_ends_without_the_caller() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let (mr, mia) = ready(&f, &repository).await;
        let pushed = gate();
        *f.merges.push_gate.lock().unwrap() = Some(pushed.clone());
        let started = std::time::Instant::now();
        assert_eq!(update(&f, &mia, &mr).await.unwrap().state, UPDATE_UNKNOWN);
        assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
        pushed.1.notify_one();
        f.svc.merging.stop(Duration::from_secs(60)).await;
        let landed = f.merges.update_pushes.lock().unwrap()[0].revision.clone();
        assert_eq!(f.merges.head(&mr.source_branch), landed);
    })
    .await;
}

#[tokio::test]
async fn two_presses_at_once_land_one_update() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let (mr, mia) = ready(&f, &repository).await;
        let ola = reader(&f, &repository, "Ola#0005");
        let pushed = gate();
        *f.merges.push_gate.lock().unwrap() = Some(pushed.clone());
        let first = spawn(&f, &mia, &mr);
        entered(&pushed).await;
        let second = update(&f, &ola, &mr).await.unwrap();
        pushed.1.notify_one();
        let first = first.await.unwrap().unwrap();
        assert_eq!(
            (first.state.as_str(), reason(&first)),
            (UPDATE_REFUSED, REFUSED_SOURCE_MOVED)
        );
        assert_eq!(second.state, UPDATE_DONE);
        assert_eq!(f.merges.head(&mr.source_branch), second.head);
    })
    .await;
}

#[tokio::test]
async fn a_running_merge_refuses_an_update_also_one_already_built() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let (mr, mia) = ready(&f, &repository).await;
        override_gate(&f, &mr).await;
        let ola = reader(&f, &repository, "Ola#0005");
        let (built, pushed) = (gate(), gate());
        *f.merges.build_gate.lock().unwrap() = Some(built.clone());
        let updating = spawn(&f, &ola, &mr);
        entered(&built).await;
        *f.merges.push_gate.lock().unwrap() = Some(pushed.clone());
        let merging = spawn_merge(&f, &mia, &mr);
        entered(&pushed).await;
        assert_err(
            update(&f, &ola, &mr).await,
            Status::Conflict,
            MERGE_RUNNING,
            "a new one",
        );
        assert_eq!(f.merges.update_builds.lock().unwrap().len(), 1, "nothing more is built");
        built.1.notify_one();
        assert_err(updating.await.unwrap(), Status::Conflict, MERGE_RUNNING, "a built one");
        assert!(f.merges.update_pushes.lock().unwrap().is_empty());
        pushed.1.notify_one();
        assert_eq!(merging.await.unwrap().unwrap().state, MERGE_MERGED);
        assert_eq!(f.merges.head(&mr.source_branch), mr.source_head);
    })
    .await;
}

/// The merge starts after the update's last look, and the update lands before it or after it.
#[tokio::test]
async fn a_merge_that_meets_an_update_under_way_is_recorded_at_its_own_head() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        for update_first in [true, false] {
            let (mr, mia) = ready(&f, &repository).await;
            override_gate(&f, &mr).await;
            let ola = reader(&f, &repository, "Ola#0005");
            let (update_sent, merge_sent) = (gate(), gate());
            *f.merges.push_gate.lock().unwrap() = Some(update_sent.clone());
            let updating = spawn(&f, &ola, &mr);
            entered(&update_sent).await;
            *f.merges.push_gate.lock().unwrap() = Some(merge_sent.clone());
            let merging = spawn_merge(&f, &mia, &mr);
            entered(&merge_sent).await;

            let (updated, merged);
            if update_first {
                update_sent.1.notify_one();
                updated = updating.await.unwrap().unwrap();
                push_by(
                    &f,
                    &p,
                    &repository,
                    &mr.source_branch,
                    &mr.source_head,
                    &updated.head,
                    None,
                )
                .await;
                assert_eq!(stored(&f, &mr).await.source_head, updated.head);
                merge_sent.1.notify_one();
                merged = merging.await.unwrap().unwrap();
            } else {
                merge_sent.1.notify_one();
                merged = merging.await.unwrap().unwrap();
                update_sent.1.notify_one();
                updated = updating.await.unwrap().unwrap();
                push_by(
                    &f,
                    &p,
                    &repository,
                    &mr.source_branch,
                    &mr.source_head,
                    &updated.head,
                    None,
                )
                .await;
            }
            pass(&f, &repository).await;

            assert_eq!(
                (merged.state.as_str(), updated.state.as_str()),
                (MERGE_MERGED, UPDATE_DONE)
            );
            let after = stored(&f, &mr).await;
            assert_eq!(
                (after.state.as_str(), &after.source_head, &after.merge_revision),
                ("merged", &mr.source_head, &merged.merge_revision),
                "update first: {update_first}"
            );
            assert_eq!(events_of(&p, "review.merged", &mr.id).await.len(), 1);
            assert_eq!(attempts(&p, &mr).await, ["merged"]);
            assert_eq!(
                f.merges.head(&mr.source_branch),
                updated.head,
                "the update stays on its branch"
            );
        }
    })
    .await;
}
