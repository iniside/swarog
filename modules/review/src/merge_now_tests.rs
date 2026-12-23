//! `merge_now` over the fake lorehub: what it refuses, what it pushes and what is left when somebody or something stops
//! half way. The tests that open merge requests run one at a time (`PASSES`).

use std::time::Duration;

use lorehubapi::{BuildRefusal, ClashKind, MergeClash, MergeLock, PushOutcome, PushRefusal};
use reviewapi::{
    MergeAnswer, MergeRequestView, RefusedPath, MERGE_MERGED, MERGE_PENDING, MERGE_REFUSED, PATH_BINARY, PATH_LOCKED,
    REFUSED_CONFLICTS, REFUSED_LOCKED, VERDICT_APPROVE, VERDICT_REQUEST_CHANGES,
};
use tokio::sync::Notify;

use super::merge_checks::{merged_by, open_request, PASSES};
use super::merges_fake::Gate;
use super::owner_gate::{Scene, LOBBY, MAPS};
use super::owner_reads::{owner_pass, OWNER_PASSES};
use super::path_owners::admin;
use super::purge::{fired, reader, user_deleted, with_purge_cleanup};
use super::statuses::require;
use super::*;
use crate::checks::{
    AGENT_MAY_NOT_MERGE, EARLIER_MERGE_UNKNOWN, MERGE_HEAD_MOVED, MERGE_RUNNING, NOT_OPEN, NOT_WRITER,
};

pub(super) const TOKEN: &str = "the-repository-token";

pub(super) async fn merge_with(
    f: &Fixture,
    who: &str,
    mr: &MergeRequest,
    kind: &str,
    token: &str,
) -> Result<MergeAnswer, Error> {
    let (head, kind, token) = (mr.source_head.clone(), kind.to_string(), token.to_string());
    f.svc
        .merge_now(Identity::user(who), mr.id.clone(), head, kind, token)
        .await
}

async fn merge(f: &Fixture, who: &str, mr: &MergeRequest) -> Result<MergeAnswer, Error> {
    merge_with(f, who, mr, "merge", TOKEN).await
}

/// A merge request whose gate is open by its author's override, and a person who may merge it.
pub(super) async fn ready(f: &Fixture, repository: &str) -> (MergeRequest, String) {
    let mr = open_request(f, repository, &lore_id(), &lore_id()).await;
    override_gate(f, &mr).await;
    (mr, reader(f, repository, "Mia#0003"))
}

pub(super) async fn override_gate(f: &Fixture, mr: &MergeRequest) {
    let (author, head) = (Identity::user(&mr.author_id), mr.source_head.clone());
    f.svc
        .override_review(author, mr.id.clone(), head, "hotfix".into())
        .await
        .unwrap();
}

async fn verdict(f: &Fixture, who: &str, mr: &MergeRequest, verdict: &str) {
    let none = String::new;
    let (who, id) = (Identity::user(who), mr.id.clone());
    f.svc
        .review(who, id, verdict.into(), none(), none(), none(), none(), Vec::new())
        .await
        .unwrap();
}

pub(super) async fn view(f: &Fixture, who: &str, mr: &MergeRequest) -> MergeRequestView {
    f.svc
        .get(Identity::user(who), mr.id.clone(), String::new(), 0)
        .await
        .unwrap()
}

pub(super) async fn stored(f: &Fixture, mr: &MergeRequest) -> MergeRequest {
    f.svc.store.merge_request(&mr.id).await.unwrap().unwrap()
}

/// The states of the attempts of `mr`, oldest first.
pub(super) async fn attempts(pool: &PgPool, mr: &MergeRequest) -> Vec<String> {
    sqlx::query_scalar("SELECT state FROM review.merge_attempts WHERE merge_request_id = $1::uuid ORDER BY created_at")
        .bind(&mr.id)
        .fetch_all(pool)
        .await
        .unwrap()
}

pub(super) fn gate() -> Gate {
    (Arc::new(Notify::new()), Arc::new(Notify::new()))
}

pub(super) async fn entered(gate: &Gate) {
    tokio::time::timeout(Duration::from_secs(60), gate.0.notified())
        .await
        .expect("lorehub is asked");
}

async fn until_merged(f: &Fixture, mr: &MergeRequest) {
    for _ in 0..1500 {
        if stored(f, mr).await.state == "merged" {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the merge was never recorded");
}

fn spawn(f: &Fixture, who: &str, mr: &MergeRequest) -> tokio::task::JoinHandle<Result<MergeAnswer, Error>> {
    let (f, who, mr) = (f.clone(), who.to_string(), mr.clone());
    tokio::spawn(async move { merge(&f, &who, &mr).await })
}

#[tokio::test]
async fn a_merge_lands_as_the_person_and_keeps_no_token() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let (mr, person) = ready(&f, &repository).await;
        // A target far ahead of the source: no history is asked for.
        *f.lore.truncated.lock().unwrap() = true;
        let answer = merge(&f, &person, &mr).await.unwrap();
        let (build, push) = (
            f.merges.builds.lock().unwrap().remove(0),
            f.merges.pushes.lock().unwrap().remove(0),
        );
        assert_eq!(
            (answer.state.as_str(), &answer.merge_revision),
            (MERGE_MERGED, &push.revision)
        );
        assert!(f.lore.calls.lock().unwrap().is_empty(), "no history was walked");

        let (n, title, source) = (mr.number, &mr.title, &mr.source_branch);
        assert_eq!(
            build.message,
            format!("Merge branch-{source}: {title} (!{n})\n\nMerge request !{n}, merged in the portal.")
        );
        assert_eq!((&build.person, &build.source_head), (&person, &mr.source_head));
        assert_eq!((&build.token, &push.token), (&TOKEN.to_string(), &TOKEN.to_string()));
        assert_eq!(
            (&push.person, &push.target_head),
            (&person, &head_of(&mr.target_branch))
        );

        assert_eq!(stored(&f, &mr).await.state, "merged");
        assert_eq!(
            merged_by(&p, &mr.id).await,
            (Some(person.clone()), "Mia#0003".to_string())
        );
        assert_eq!(attempts(&p, &mr).await, ["merged"]);
        assert_eq!(events_of(&p, "review.merged", &mr.id).await.len(), 1);
        let holding: i64 = sqlx::query_scalar(
            "SELECT (SELECT count(*) FROM review.merge_attempts a WHERE a::text LIKE '%' || $1 || '%') \
                  + (SELECT count(*) FROM review.timeline_events t WHERE t::text LIKE '%' || $1 || '%') \
                  + (SELECT count(*) FROM asyncevents.events e WHERE e.payload->>'merge_request_id' = $2 \
                       AND e.payload::text LIKE '%' || $1 || '%')",
        )
        .bind(TOKEN)
        .bind(&mr.id)
        .fetch_one(&p)
        .await
        .unwrap();
        assert_eq!(holding, 0, "the token is stored");
        assert_err(
            merge(&f, &person, &mr).await,
            Status::Conflict,
            NOT_OPEN,
            "merged already",
        );
        assert!(f.merges.builds.lock().unwrap().is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_closed_gate_builds_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let person = reader(&f, &repository, "Mia#0003");
        let rex = reader(&f, &repository, "Rex#0004");
        let mr = open_request(&f, &repository, &lore_id(), &lore_id()).await;
        let refused = |answer, status, text: &'static str, what| {
            assert_err(answer, status, text, what);
            assert!(f.merges.builds.lock().unwrap().is_empty(), "{what}");
        };
        let conflict = Status::Conflict;

        refused(
            merge(&f, &person, &mr).await,
            conflict,
            "may not be merged",
            "no approval",
        );
        verdict(&f, &rex, &mr, VERDICT_REQUEST_CHANGES).await;
        refused(
            merge(&f, &person, &mr).await,
            conflict,
            "requested changes",
            "changes requested",
        );
        verdict(&f, &rex, &mr, VERDICT_APPROVE).await;
        f.authz.unreachable_for(&rex);
        refused(
            merge(&f, &person, &mr).await,
            Status::Unavailable,
            "try again",
            "an unread reviewer",
        );
        f.authz.unreachable_for.lock().unwrap().clear();
        f.authz.revoke_write(&rex, &repository);
        refused(
            merge(&f, &person, &mr).await,
            conflict,
            "may not be merged",
            "a reviewer without the right",
        );
        f.authz.grant_write(&rex, &repository);

        let boss = admin(&f, &repository);
        require(&f, &boss, &repository, &["ci/build"], 0).await.unwrap();
        refused(merge(&f, &person, &mr).await, conflict, "ci/build", "a required check");
        require(&f, &boss, &repository, &[], 1).await.unwrap();

        let set = |sql: &'static str| sqlx::query(sql).bind(&mr.id).execute(&p);
        set("UPDATE review.merge_requests SET draft = true WHERE id = $1::uuid")
            .await
            .unwrap();
        refused(merge(&f, &person, &mr).await, conflict, "draft", "a draft");
        set("UPDATE review.merge_requests SET draft = false WHERE id = $1::uuid")
            .await
            .unwrap();
        set("INSERT INTO review.deleted_branches (repository, branch, name) \
             SELECT repository, source_branch, 'gone' FROM review.merge_requests WHERE id = $1::uuid")
        .await
        .unwrap();
        refused(
            merge(&f, &person, &mr).await,
            conflict,
            "source branch was deleted",
            "a deleted source",
        );
        set("DELETE FROM review.deleted_branches d USING review.merge_requests m \
             WHERE m.id = $1::uuid AND d.repository = m.repository")
        .await
        .unwrap();

        let seen_before = MergeRequest {
            source_head: rev('e'),
            ..mr.clone()
        };
        refused(
            merge(&f, &person, &seen_before).await,
            conflict,
            MERGE_HEAD_MOVED,
            "another head",
        );
        let stranger = user();
        f.authz.grant_read(&stranger, &repository);
        refused(
            merge(&f, &stranger, &mr).await,
            Status::Forbidden,
            NOT_WRITER,
            "a reader",
        );
        refused(merge(&f, &user(), &mr).await, Status::NotFound, "", "nobody here");
        f.agents.insert(&person, &rex);
        refused(
            merge(&f, &person, &mr).await,
            Status::Forbidden,
            AGENT_MAY_NOT_MERGE,
            "an agent",
        );
        f.agents.parents.lock().unwrap().clear();
        *f.agents.down.lock().unwrap() = true;
        refused(
            merge(&f, &person, &mr).await,
            Status::Unavailable,
            "try again",
            "an unread agent",
        );
        *f.agents.down.lock().unwrap() = false;
        for (kind, token) in [("rebase", TOKEN), ("", TOKEN), ("merge", "")] {
            refused(
                merge_with(&f, &person, &mr, kind, token).await,
                Status::Invalid,
                "",
                "malformed",
            );
        }
        let long = "t".repeat(4097);
        let e = merge_with(&f, &person, &mr, "merge", &long).await.unwrap_err();
        assert!(e.status == Status::Invalid && !e.msg.contains("ttt"), "{}", e.msg);
        set_state(&p, &mr.id, "closed").await;
        refused(merge(&f, &person, &mr).await, conflict, NOT_OPEN, "a closed one");
        set_state(&p, &mr.id, "open").await;

        assert!(attempts(&p, &mr).await.is_empty());
        let answer = merge(&f, &person, &mr).await.unwrap();
        assert_eq!(answer.state, MERGE_MERGED, "the approval alone opens the gate");
    })
    .await;
}

#[tokio::test]
async fn a_missing_code_owner_closes_the_gate() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = OWNER_PASSES.lock().await;
        let owner = reader(&f, &repository, "Ola#0005");
        let scene = Scene::new(&f, &repository, &[(MAPS, &["Ola#0005"])]).await;
        let mr = scene.request_by(&f, &scene.author, &[LOBBY]).await;
        let person = reader(&f, &repository, "Mia#0003");
        assert_err(
            merge(&f, &person, &mr).await,
            Status::Conflict,
            "may not be merged",
            "files not read yet",
        );
        owner_pass(&f, &repository).await;
        assert_err(
            merge(&f, &person, &mr).await,
            Status::Conflict,
            "code owner",
            "no owner approved",
        );
        verdict(&f, &owner, &mr, VERDICT_APPROVE).await;
        assert_eq!(merge(&f, &person, &mr).await.unwrap().state, MERGE_MERGED);
    })
    .await;
}

#[tokio::test]
async fn a_gate_that_closes_after_the_build_pushes_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        for (what, text) in [
            ("a check", "ci/build"),
            ("a push", MERGE_HEAD_MOVED),
            ("a close", NOT_OPEN),
            ("a draft", "draft"),
            ("a right", NOT_WRITER),
            ("an agent", AGENT_MAY_NOT_MERGE),
        ] {
            let (mr, person) = ready(&f, &repository).await;
            let built = gate();
            *f.merges.build_gate.lock().unwrap() = Some(built.clone());
            let merging = spawn(&f, &person, &mr);
            entered(&built).await;
            let boss = admin(&f, &repository);
            let set = |sql: &'static str| sqlx::query(sql).bind(&mr.id).execute(&p);
            match what {
                "a check" => {
                    require(&f, &boss, &repository, &["ci/build"], 0).await.unwrap();
                }
                "a push" => {
                    set("UPDATE review.merge_requests SET source_head = repeat('e', 64), override_head = repeat('e', 64) \
                         WHERE id = $1::uuid")
                    .await
                    .unwrap();
                }
                "a close" => {
                    let closed = f.svc.close(Identity::user(&mr.author_id), mr.id.clone()).await;
                    assert_eq!(closed.unwrap().state, "closed");
                }
                "a draft" => {
                    set("UPDATE review.merge_requests SET draft = true WHERE id = $1::uuid").await.unwrap();
                }
                "a right" => f.authz.revoke_write(&person, &repository),
                _ => f.agents.insert(&person, &boss),
            }
            built.1.notify_one();
            let answer = merging.await.unwrap();
            let e = answer.expect_err(what);
            assert!(e.msg.contains(text), "{what}: {}", e.msg);
            assert!(f.merges.pushes.lock().unwrap().is_empty(), "{what}");
            assert!(attempts(&p, &mr).await.is_empty(), "{what}");
            if what == "a check" {
                require(&f, &boss, &repository, &[], 1).await.unwrap();
            }
        }
    })
    .await;
}

#[tokio::test]
async fn two_people_at_once_push_one_merge() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let (mr, mia) = ready(&f, &repository).await;
        let ola = reader(&f, &repository, "Ola#0005");
        // Ola's merge is built before Mia's is pushed, and comes to its push while Mia's is under way.
        let (built, pushed) = (gate(), gate());
        *f.merges.build_gate.lock().unwrap() = Some(built.clone());
        let second = spawn(&f, &ola, &mr);
        entered(&built).await;
        *f.merges.push_gate.lock().unwrap() = Some(pushed.clone());
        let first = spawn(&f, &mia, &mr);
        entered(&pushed).await;
        built.1.notify_one();
        assert_err(second.await.unwrap(), Status::Conflict, MERGE_RUNNING, "the second");

        f.lore.head_calls.lock().unwrap().clear();
        assert_err(merge(&f, &ola, &mr).await, Status::Conflict, MERGE_RUNNING, "a third");
        assert!(
            f.lore.head_calls.lock().unwrap().is_empty(),
            "nothing is read while one runs"
        );
        let shown = view(&f, &ola, &mr).await;
        let running = shown.running_merge.expect("the view shows it");
        assert_eq!(
            (running.kind.as_str(), running.by_handle.as_str()),
            ("merge", "Mia#0003")
        );
        assert!(shown.last_refusal.is_none());
        let close = f.svc.close(Identity::user(&mr.author_id), mr.id.clone()).await;
        assert_err(close, Status::Conflict, MERGE_RUNNING, "a close");

        pushed.1.notify_one();
        assert_eq!(first.await.unwrap().unwrap().state, MERGE_MERGED);
        assert_eq!(f.merges.pushes.lock().unwrap().len(), 1);
        assert_eq!(events_of(&p, "review.merged", &mr.id).await.len(), 1);
        assert_eq!(attempts(&p, &mr).await, ["merged"]);
        assert!(view(&f, &ola, &mr).await.running_merge.is_none());
    })
    .await;
}

#[tokio::test]
async fn a_source_already_in_the_target_is_recorded() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        *f.merges.refuse_build.lock().unwrap() = Some(BuildRefusal::NothingToMerge);
        for cut_short in [false, true] {
            let (mr, person) = ready(&f, &repository).await;
            let at = f.merges.head(&mr.target_branch);
            // The history the build saw is gone again: nothing is recorded.
            assert_err(
                merge(&f, &person, &mr).await,
                Status::Conflict,
                "try again",
                "a target that moved back",
            );
            assert_eq!(stored(&f, &mr).await.state, "open");

            let below = if cut_short {
                Vec::new()
            } else {
                vec![mr.source_head.clone()]
            };
            f.lore.histories.lock().unwrap().insert(at.clone(), below);
            f.lore.matches.lock().unwrap().insert(mr.source_head.clone(), rev('b'));
            *f.lore.truncated.lock().unwrap() = cut_short;
            let answer = merge(&f, &person, &mr).await.unwrap();
            let brought = if cut_short { at } else { rev('b') };
            assert_eq!((answer.state.as_str(), answer.merge_revision), (MERGE_MERGED, brought));
            assert_eq!(
                merged_by(&p, &mr.id).await,
                (None, String::new()),
                "nobody knows who merged"
            );
            assert_eq!(events_of(&p, "review.merged", &mr.id).await.len(), 1);
            assert!(attempts(&p, &mr).await.is_empty());
            *f.lore.truncated.lock().unwrap() = false;
        }
        assert!(f.merges.pushes.lock().unwrap().is_empty());
    })
    .await;
}

#[tokio::test]
async fn an_earlier_push_that_landed_is_recorded_and_not_built_again() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let (mr, person) = ready(&f, &repository).await;
        *f.merges.refuse_push.lock().unwrap() = Some(|| Ok(PushOutcome::Refused(PushRefusal::TargetMoved)));
        let answer = merge(&f, &person, &mr).await.unwrap();
        assert_eq!(answer.state, MERGE_REFUSED);
        assert_eq!(answer.refusal.unwrap().reason, "target_moved");
        *f.merges.refuse_push.lock().unwrap() = None;
        let landed = f.merges.pushes.lock().unwrap()[0].revision.clone();
        f.merges.builds.lock().unwrap().clear();

        // Somebody pushed on, and what is below is not read to the end, then it is.
        f.lore.heads.lock().unwrap().insert(mr.target_branch.clone(), rev('d'));
        *f.lore.truncated.lock().unwrap() = true;
        let refused = merge(&f, &person, &mr).await;
        assert_err(refused, Status::Conflict, EARLIER_MERGE_UNKNOWN, "a history cut short");
        *f.lore.truncated.lock().unwrap() = false;
        f.lore.histories.lock().unwrap().insert(rev('d'), vec![landed.clone()]);
        let ola = reader(&f, &repository, "Ola#0005");
        let answer = merge(&f, &ola, &mr).await.unwrap();
        assert_eq!((answer.state.as_str(), answer.merge_revision), (MERGE_MERGED, landed));
        assert!(f.merges.builds.lock().unwrap().is_empty(), "nothing is built on it");
        assert_eq!(merged_by(&p, &mr.id).await, (Some(person), "Mia#0003".to_string()));
    })
    .await;
}

#[tokio::test]
async fn a_merge_outlives_the_caller_who_left() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let (mr, person) = ready(&f, &repository).await;
        let pushed = gate();
        *f.merges.push_gate.lock().unwrap() = Some(pushed.clone());
        let caller = spawn(&f, &person, &mr);
        entered(&pushed).await;
        caller.abort();
        assert!(caller.await.unwrap_err().is_cancelled());
        assert_eq!(attempts(&p, &mr).await, ["open"]);
        pushed.1.notify_one();
        until_merged(&f, &mr).await;
        assert_eq!(attempts(&p, &mr).await, ["merged"]);
        assert_eq!(events_of(&p, "review.merged", &mr.id).await.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn a_slow_push_is_answered_as_running_and_a_stopping_module_waits_for_it() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let (other, _) = ready(&f, &repository).await;
        let (mr, person) = ready(&f, &repository).await;
        let pushed = gate();
        *f.merges.push_gate.lock().unwrap() = Some(pushed.clone());
        let started = std::time::Instant::now();
        let answer = merge(&f, &person, &mr).await.unwrap();
        let took = started.elapsed();
        assert_eq!((answer.state.as_str(), answer.refusal), (MERGE_PENDING, None));
        assert!(
            took >= Duration::from_secs(7) && took < Duration::from_secs(10),
            "{took:?}"
        );
        assert!(view(&f, &person, &mr).await.running_merge.is_some());

        let merging = f.svc.merging.clone();
        let stopping = tokio::spawn(async move { merging.stop(Duration::from_secs(60)).await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        let refused = merge(&f, &person, &other).await;
        assert_err(
            refused,
            Status::Unavailable,
            "restarting",
            "a merge while the module stops",
        );
        assert_eq!(stored(&f, &other).await.state, "open");
        assert!(!stopping.is_finished());
        pushed.1.notify_one();
        stopping.await.unwrap();
        assert_eq!(
            stored(&f, &mr).await.state,
            "merged",
            "recorded before the module stopped"
        );
    })
    .await;
}

#[tokio::test]
async fn a_refusal_is_shown_after_a_reload_until_the_source_moves() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let holder = user();
    let p = pool.clone();
    with_purge_cleanup(&pool, vec![repository.clone()], vec![holder.clone()], async move {
        let _serial = PASSES.lock().await;
        let _purges = PURGES.lock().await;
        f.lore.public.lock().unwrap().push(repository.clone());
        let (mr, person) = ready(&f, &repository).await;
        for (refusal, reason) in [
            (BuildRefusal::NoCommonHistory, "no_common_history"),
            (BuildRefusal::Busy, "busy"),
        ] {
            *f.merges.refuse_build.lock().unwrap() = Some(refusal);
            let refusal = merge(&f, &person, &mr).await.unwrap().refusal.unwrap();
            assert_eq!(refusal.reason, reason);
            assert!(refusal.text.contains("try again"), "{}", refusal.text);
            assert!(
                view(&f, &person, &mr).await.last_refusal.is_none(),
                "it may pass at any moment"
            );
        }

        let clash = |path: String| MergeClash {
            path,
            kind: ClashKind::Binary,
        };
        let mut clashes = vec![clash("Maps/Lobby.umap".into()), clash("ż".repeat(2000))];
        clashes.extend((0..100).map(|n| clash(format!("f{n}"))));
        *f.merges.refuse_build.lock().unwrap() = Some(BuildRefusal::Clashes { clashes, total: 300 });
        for _ in 0..2 {
            assert_eq!(merge(&f, &person, &mr).await.unwrap().state, MERGE_REFUSED);
        }
        let shown = view(&f, &person, &mr).await.last_refusal.unwrap();
        assert_eq!(
            (shown.reason.as_str(), shown.paths_total, shown.paths.len()),
            (REFUSED_CONFLICTS, 300, 50)
        );
        assert_eq!(
            (shown.paths[0].path.as_str(), shown.paths[0].kind.as_str()),
            ("Maps/Lobby.umap", PATH_BINARY)
        );
        assert_eq!(shown.paths[1].path, "ż".repeat(512), "a long path is cut");
        assert_eq!(shown.by_handle, "Mia#0003");
        assert_eq!(
            attempts(&p, &mr).await,
            ["closed"],
            "one row for a merge that cannot be built"
        );
        *f.merges.refuse_build.lock().unwrap() = None;

        f.directory.insert(&holder, "Hal#0006");
        *HOLDER.lock().unwrap() = holder.clone();
        *f.merges.refuse_push.lock().unwrap() = Some(|| {
            let locks = vec![MergeLock {
                path: "Maps/Lobby.umap".into(),
                owner_id: HOLDER.lock().unwrap().clone(),
                branch: lore_id(),
            }];
            Ok(PushOutcome::NotSent(PushRefusal::Locked { locks, total: 1 }))
        });
        let answered = merge(&f, &person, &mr).await.unwrap().refusal.unwrap();
        let locked = |owner: &str| RefusedPath {
            path: "Maps/Lobby.umap".into(),
            kind: PATH_LOCKED.into(),
            owner_handle: owner.into(),
        };
        assert_eq!(
            (answered.reason.as_str(), &answered.paths),
            (REFUSED_LOCKED, &vec![locked("Hal#0006")])
        );
        assert_eq!(view(&f, &person, &mr).await.last_refusal, Some(answered));
        let public = f.svc.public_get(mr.id.clone(), String::new(), 0).await.unwrap();
        assert!(public.last_refusal.is_none() && public.running_merge.is_none());

        user_deleted(&f, &p, &holder).await;
        fired(&f, &p, "user-purge").await;
        let left: Vec<String> = sqlx::query_scalar(
            "SELECT refused_owner_ids::text || refused_owners::text FROM review.merge_attempts WHERE repository = $1",
        )
        .bind(&repository)
        .fetch_all(&p)
        .await
        .unwrap();
        assert!(
            !left.iter().any(|row| row.contains(&holder) || row.contains("Hal")),
            "{left:?}"
        );
        assert_eq!(view(&f, &person, &mr).await.last_refusal.unwrap().paths, [locked("")]);

        sqlx::query("UPDATE review.merge_requests SET source_head = $2 WHERE id = $1::uuid")
            .bind(&mr.id)
            .bind(rev('e'))
            .execute(&p)
            .await
            .unwrap();
        assert!(
            view(&f, &person, &mr).await.last_refusal.is_none(),
            "it was about another head"
        );
    })
    .await;
}

static HOLDER: Mutex<String> = Mutex::new(String::new());
