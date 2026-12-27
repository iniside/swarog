//! `apply_suggestion` over the fake lorehub: what it refuses, what it pushes, and that a repeated press resolves the
//! thread without another push. The tests that open merge requests run one at a time (`PASSES`).

use lorehubapi::{FileRefusal, MergeLock, PushOutcome, PushRefusal, RefusedFile, SuggestionRefusal};
use reviewapi::{
    SuggestionAnswer, PATH_LOCKED, REFUSED_HISTORY_UNREAD, REFUSED_LINE_CHANGED, REFUSED_LOCKED,
    REFUSED_NOTHING_CHANGED, REFUSED_NOT_A_LINE_COMMENT, REFUSED_NOT_TEXT, REFUSED_NO_FILE, REFUSED_NO_LINE,
    REFUSED_NO_SUGGESTION, REFUSED_SEVERAL_SUGGESTIONS, REFUSED_SOURCE_MOVED, REFUSED_THREAD_RESOLVED,
    REFUSED_TOO_LARGE, SUGGESTION_ALREADY_APPLIED, SUGGESTION_APPLIED, SUGGESTION_REFUSED, SUGGESTION_UNKNOWN,
};

use super::merge_checks::{open_request, PASSES};
use super::merge_now::{entered, gate, merge_with, override_gate, view, TOKEN};
use super::purge::reader;
use super::*;
use crate::checks::{AGENT_MAY_NOT_UPDATE, MERGE_RUNNING, NO_SOURCE_TO_UPDATE};

const BODY: &str = "Better:\n\n```suggestion\r\nlet a = 1;\r\n\r\nlet b = 2;\r\n```\n";

async fn apply(f: &Fixture, who: &str, mr: &MergeRequest, comment: &str) -> Result<SuggestionAnswer, Error> {
    let (id, comment) = (mr.id.clone(), comment.to_string());
    let (head, token) = (mr.source_head.clone(), TOKEN.to_string());
    f.svc
        .apply_suggestion(Identity::user(who), id, comment, head, token)
        .await
}

fn spawn(
    f: &Fixture,
    who: &str,
    mr: &MergeRequest,
    comment: &str,
) -> tokio::task::JoinHandle<Result<SuggestionAnswer, Error>> {
    let (f, who, mr, comment) = (f.clone(), who.to_string(), mr.clone(), comment.to_string());
    tokio::spawn(async move { apply(&f, &who, &mr, &comment).await })
}

async fn comment_on(
    f: &Fixture,
    who: &str,
    mr: &MergeRequest,
    body: &str,
    line: i64,
    side: &str,
    root: &str,
) -> String {
    let revision = if line == 0 {
        String::new()
    } else {
        mr.source_head.clone()
    };
    let none = String::new;
    f.svc
        .comment(
            Identity::user(who),
            mr.id.clone(),
            body.into(),
            "src/a.rs".into(),
            line,
            side.into(),
            revision,
            root.into(),
            none(),
            none(),
        )
        .await
        .unwrap()
        .id
}

/// An open merge request, somebody who may write, and the comment of another with a suggestion on line 3.
async fn ready(f: &Fixture, repository: &str) -> (MergeRequest, String, String) {
    let mr = open_request(f, repository, &lore_id(), &lore_id()).await;
    let source = (mr.source_branch.clone(), mr.source_head.clone());
    f.lore.heads.lock().unwrap().extend([source]);
    let reviewer = reader(f, repository, "Ola#0005");
    let comment = comment_on(f, &reviewer, &mr, BODY, 3, "new", "").await;
    (mr, reader(f, repository, "Mia#0003"), comment)
}

fn reason(answer: &SuggestionAnswer) -> &str {
    answer.refusal.as_ref().map_or("", |refusal| refusal.reason.as_str())
}

/// Whether the comment is resolved and by whom, and how many resolves the timeline holds.
async fn resolved(f: &Fixture, pool: &PgPool, who: &str, mr: &MergeRequest, comment: &str) -> (i64, String, i64) {
    let shown = view(f, who, mr).await;
    let comment = shown.comments.into_iter().find(|c| c.id == comment).unwrap();
    let entries: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM review.timeline_events WHERE merge_request_id = $1::uuid AND kind = 'resolved'",
    )
    .bind(&mr.id)
    .fetch_one(pool)
    .await
    .unwrap();
    (comment.resolved, comment.resolved_by_handle, entries)
}

#[tokio::test]
async fn the_stored_text_lands_as_the_person_and_the_thread_is_resolved() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let (mr, mia, comment) = ready(&f, &repository).await;
        let answer = apply(&f, &mia, &mr, &comment).await.unwrap();
        let build = f.changes.suggestions.lock().unwrap().remove(0);
        let push = f.changes.pushes.lock().unwrap().remove(0);
        assert_eq!((answer.state.as_str(), answer.refusal), (SUGGESTION_APPLIED, None));
        assert_eq!((&answer.revision, &answer.head), (&push.revision, &push.revision));
        assert!(answer.thread_resolved);

        assert_eq!(build.lines, ["let a = 1;", "", "let b = 2;"]);
        assert_eq!((build.path.as_str(), build.line), ("src/a.rs", 3));
        assert_eq!((&build.seen, &build.head), (&mr.source_head, &mr.source_head));
        assert_eq!((&build.branch, &push.branch), (&mr.source_branch, &mr.source_branch));
        assert_eq!((&build.person, &push.person), (&mia, &mia));
        assert_eq!((build.token.as_str(), push.token.as_str()), (TOKEN, TOKEN));
        let n = mr.number;
        assert_eq!(
            build.message,
            format!(
                "Apply a suggestion to src/a.rs\n\nSuggested by Ola#0005 in merge request !{n}.\n\
                 Applied in the portal from review comment {comment}."
            )
        );
        assert_eq!(resolved(&f, &p, &mia, &mr, &comment).await, (1, "Mia#0003".into(), 1));

        let again = apply(&f, &mia, &mr, &comment).await.unwrap();
        assert_eq!(
            (again.state.as_str(), &again.revision, again.thread_resolved),
            (SUGGESTION_ALREADY_APPLIED, &push.revision, true)
        );
        assert!(f.changes.pushes.lock().unwrap().is_empty());
    })
    .await;
}

/// The push lands and resolves the thread after its caller was told that the outcome is unknown.
#[tokio::test]
async fn the_same_press_after_unknown_says_that_it_was_applied() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let (mr, mia, comment) = ready(&f, &repository).await;
        let landed = gate();
        *f.changes.landed_gate.lock().unwrap() = Some(landed.clone());
        let pressing = spawn(&f, &mia, &mr, &comment);
        entered(&landed).await;
        assert_eq!(pressing.await.unwrap().unwrap().state, SUGGESTION_UNKNOWN);
        landed.1.notify_one();
        let done = async {
            while resolved(&f, &p, &mia, &mr, &comment).await.0 == 0 {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(20), done)
            .await
            .unwrap();

        let again = apply(&f, &mia, &mr, &comment).await.unwrap();
        let revision = f.changes.head(&mr.source_branch);
        assert_eq!(
            (again.state.as_str(), &again.revision, again.thread_resolved),
            (SUGGESTION_ALREADY_APPLIED, &revision, true)
        );
        assert_eq!(f.changes.pushes.lock().unwrap().len(), 1, "nothing is pushed again");
        assert_eq!(resolved(&f, &p, &mia, &mr, &comment).await.2, 1);
    })
    .await;
}

#[tokio::test]
async fn a_press_built_while_another_applied_it_says_so() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let (mr, mia, comment) = ready(&f, &repository).await;
        let built = gate();
        *f.changes.built_gate.lock().unwrap() = Some(built.clone());
        let pressing = spawn(&f, &mia, &mr, &comment);
        entered(&built).await;
        let first = apply(&f, &mia, &mr, &comment).await.unwrap();
        assert_eq!(first.state, SUGGESTION_APPLIED);
        built.1.notify_one();
        let second = pressing.await.unwrap().unwrap();
        assert_eq!(
            (second.state.as_str(), second.revision, second.thread_resolved),
            (SUGGESTION_ALREADY_APPLIED, first.revision, true)
        );
        assert_eq!(f.changes.pushes.lock().unwrap().len(), 1);
    })
    .await;
}

#[tokio::test]
async fn a_resolved_thread_is_named_only_once_the_history_was_read() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let (mr, mia, comment) = ready(&f, &repository).await;
        f.svc
            .resolve(Identity::user(&mia), mr.id.clone(), comment.clone())
            .await
            .unwrap();
        for (refusal, expected) in [
            (None, REFUSED_THREAD_RESOLVED),
            (Some(SuggestionRefusal::LineChanged), REFUSED_THREAD_RESOLVED),
            (Some(SuggestionRefusal::HistoryUnread), REFUSED_HISTORY_UNREAD),
            (Some(SuggestionRefusal::Unreachable), "unreachable"),
        ] {
            *f.changes.refuse_suggestion.lock().unwrap() = refusal;
            let answer = apply(&f, &mia, &mr, &comment).await.unwrap();
            assert_eq!((answer.state.as_str(), reason(&answer)), (SUGGESTION_REFUSED, expected));
        }
        assert!(f.changes.pushes.lock().unwrap().is_empty());
    })
    .await;
}

/// The process stops after the push landed: nothing is resolved, and the same press again only resolves.
#[tokio::test]
async fn a_stop_between_push_and_resolve_is_finished_by_the_same_press() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let (mr, mia, comment) = ready(&f, &repository).await;
        let landed = gate();
        *f.changes.landed_gate.lock().unwrap() = Some(landed.clone());
        let pressing = spawn(&f, &mia, &mr, &comment);
        entered(&landed).await;
        // The gate is never released, so nothing after the push runs.
        pressing.abort();
        let revision = f.changes.head(&mr.source_branch);
        assert_ne!(revision, mr.source_head, "it landed");
        assert_eq!(resolved(&f, &p, &mia, &mr, &comment).await, (0, String::new(), 0));

        let again = apply(&f, &mia, &mr, &comment).await.unwrap();
        assert_eq!(
            (again.state.as_str(), &again.revision, again.thread_resolved),
            (SUGGESTION_ALREADY_APPLIED, &revision, true)
        );
        assert_eq!(f.changes.pushes.lock().unwrap().len(), 1, "nothing is pushed again");
        assert_eq!(f.changes.head(&mr.source_branch), revision);
        assert_eq!(resolved(&f, &p, &mia, &mr, &comment).await, (1, "Mia#0003".into(), 1));
    })
    .await;
}

#[tokio::test]
async fn a_lost_answer_is_unknown_unless_the_branch_tells() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let (mr, mia, comment) = ready(&f, &repository).await;
        *f.changes.refuse_push.lock().unwrap() = Some(|| Ok(PushOutcome::Unanswered));
        let answer = apply(&f, &mia, &mr, &comment).await.unwrap();
        assert_eq!(
            (answer.state.as_str(), answer.thread_resolved),
            (SUGGESTION_UNKNOWN, false)
        );
        assert_eq!(resolved(&f, &p, &mia, &mr, &comment).await.0, 0, "it may still land");
        *f.changes.refuse_push.lock().unwrap() = None;
        *f.changes.lose_answer.lock().unwrap() = true;
        let answer = apply(&f, &mia, &mr, &comment).await.unwrap();
        assert_eq!(
            (answer.state.as_str(), answer.thread_resolved),
            (SUGGESTION_APPLIED, true)
        );
    })
    .await;
}

#[tokio::test]
async fn who_may_not_apply_and_on_which_request() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let (mr, mia, comment) = ready(&f, &repository).await;
        let refused = |answer: Result<SuggestionAnswer, Error>, status, text: &'static str, what| {
            assert_err(answer, status, text, what);
            assert!(f.changes.suggestions.lock().unwrap().is_empty(), "{what}");
        };
        let stranger = user();
        f.authz.grant_read(&stranger, &repository);
        refused(
            apply(&f, &stranger, &mr, &comment).await,
            Status::Forbidden,
            NOT_WRITER,
            "a reader",
        );
        refused(
            apply(&f, &user(), &mr, &comment).await,
            Status::NotFound,
            "",
            "nobody here",
        );
        f.agents.insert(&mia, &stranger);
        refused(
            apply(&f, &mia, &mr, &comment).await,
            Status::Forbidden,
            AGENT_MAY_NOT_UPDATE,
            "an agent",
        );
        f.agents.parents.lock().unwrap().clear();
        for state in ["closed", "merged"] {
            set_state(&p, &mr.id, state).await;
            refused(apply(&f, &mia, &mr, &comment).await, Status::Conflict, NOT_OPEN, state);
        }
        set_state(&p, &mr.id, "open").await;
        let deleted = "INSERT INTO review.deleted_branches (repository, branch, name) \
                       SELECT repository, source_branch, 'gone' FROM review.merge_requests WHERE id = $1::uuid";
        let set = |sql: &'static str| sqlx::query(sql).bind(&mr.id).execute(&p);
        set(deleted).await.unwrap();
        let gone = apply(&f, &mia, &mr, &comment).await;
        refused(gone, Status::Conflict, NO_SOURCE_TO_UPDATE, "a deleted source");
        assert!(view(&f, &mia, &mr).await.applicable_suggestions.is_empty());
        set("DELETE FROM review.deleted_branches d USING review.merge_requests m \
             WHERE m.id = $1::uuid AND d.repository = m.repository")
        .await
        .unwrap();

        let (other, _, elsewhere) = ready(&f, &repository).await;
        assert_ne!(other.id, mr.id);
        refused(
            apply(&f, &mia, &mr, &elsewhere).await,
            Status::Invalid,
            NO_THREAD,
            "another request's",
        );
        refused(apply(&f, &mia, &mr, "x").await, Status::Invalid, NO_THREAD, "no id");

        // Rights that went while the revision was built.
        let built = gate();
        *f.changes.build_gate.lock().unwrap() = Some(built.clone());
        let pressing = spawn(&f, &mia, &mr, &comment);
        entered(&built).await;
        f.agents.insert(&mia, &stranger);
        built.1.notify_one();
        assert_err(
            pressing.await.unwrap(),
            Status::Forbidden,
            AGENT_MAY_NOT_UPDATE,
            "an agent since",
        );
        assert!(f.changes.pushes.lock().unwrap().is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_running_merge_and_a_thread_resolved_meanwhile_refuse_a_built_one() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let (mr, mia, comment) = ready(&f, &repository).await;
        override_gate(&f, &mr).await;
        let (built, merged) = (gate(), gate());
        *f.changes.build_gate.lock().unwrap() = Some(built.clone());
        let pressing = spawn(&f, &mia, &mr, &comment);
        entered(&built).await;
        *f.merges.push_gate.lock().unwrap() = Some(merged.clone());
        *f.merges.refuse_push.lock().unwrap() = Some(|| Ok(PushOutcome::NotSent(PushRefusal::NotAllowed)));
        let merging = tokio::spawn({
            let (f, mia, mr) = (f.clone(), mia.clone(), mr.clone());
            async move { merge_with(&f, &mia, &mr, "merge", TOKEN).await }
        });
        entered(&merged).await;
        assert!(
            view(&f, &mia, &mr).await.applicable_suggestions.is_empty(),
            "a merge runs"
        );
        assert_err(
            apply(&f, &mia, &mr, &comment).await,
            Status::Conflict,
            MERGE_RUNNING,
            "a new one",
        );
        built.1.notify_one();
        assert_err(pressing.await.unwrap(), Status::Conflict, MERGE_RUNNING, "a built one");
        merged.1.notify_one();
        merging.await.unwrap().unwrap();

        let built = gate();
        *f.changes.build_gate.lock().unwrap() = Some(built.clone());
        let pressing = spawn(&f, &mia, &mr, &comment);
        entered(&built).await;
        f.svc
            .resolve(Identity::user(&mia), mr.id.clone(), comment.clone())
            .await
            .unwrap();
        built.1.notify_one();
        assert_eq!(reason(&pressing.await.unwrap().unwrap()), REFUSED_THREAD_RESOLVED);
        assert!(f.changes.pushes.lock().unwrap().is_empty());
    })
    .await;
}

#[tokio::test]
async fn the_view_names_the_comments_a_suggestion_can_be_applied_from() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let (mr, mia, comment) = ready(&f, &repository).await;
        let several = BODY.repeat(2);
        for (body, line, side, root, why) in [
            ("just text", 3, "new", "", REFUSED_NO_SUGGESTION),
            (several.as_str(), 3, "new", "", REFUSED_SEVERAL_SUGGESTIONS),
            (BODY, 3, "old", "", REFUSED_NOT_A_LINE_COMMENT),
            (BODY, 0, "", "", REFUSED_NOT_A_LINE_COMMENT),
            (BODY, 3, "new", comment.as_str(), REFUSED_NOT_A_LINE_COMMENT),
        ] {
            let other = comment_on(&f, &mia, &mr, body, line, side, root).await;
            let answer = apply(&f, &mia, &mr, &other).await.unwrap();
            assert_eq!((answer.state.as_str(), reason(&answer)), (SUGGESTION_REFUSED, why));
        }
        assert!(f.changes.suggestions.lock().unwrap().is_empty());
        assert_eq!(
            view(&f, &mia, &mr).await.applicable_suggestions,
            std::slice::from_ref(&comment)
        );
        f.lore.public.lock().unwrap().push(repository.clone());
        let public = f.svc.public_get(mr.id.clone(), String::new(), 0).await.unwrap();
        assert!(public.applicable_suggestions.is_empty());
        assert_eq!(public.comments.len(), 6);
        f.svc
            .resolve(Identity::user(&mia), mr.id.clone(), comment)
            .await
            .unwrap();
        assert!(view(&f, &mia, &mr).await.applicable_suggestions.is_empty());
    })
    .await;
}

#[tokio::test]
async fn what_lorehub_refuses_is_named_and_leaves_the_thread_open() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let (mr, mia, comment) = ready(&f, &repository).await;
        let missing = RefusedFile {
            path: "src/a.rs".into(),
            reason: FileRefusal::Missing,
            at: None,
        };
        for (refusal, expected) in [
            (SuggestionRefusal::LineChanged, REFUSED_LINE_CHANGED),
            (SuggestionRefusal::NoLine, REFUSED_NO_LINE),
            (SuggestionRefusal::NotText, REFUSED_NOT_TEXT),
            (SuggestionRefusal::TooLarge { limit: 1 }, REFUSED_TOO_LARGE),
            (SuggestionRefusal::File(missing), REFUSED_NO_FILE),
            (SuggestionRefusal::NothingChanged, REFUSED_NOTHING_CHANGED),
            (SuggestionRefusal::HistoryUnread, REFUSED_HISTORY_UNREAD),
            (SuggestionRefusal::TokenRefused, "token_refused"),
            (SuggestionRefusal::NotAllowed, "not_allowed"),
            (SuggestionRefusal::Unreachable, "unreachable"),
        ] {
            *f.changes.refuse_suggestion.lock().unwrap() = Some(refusal);
            let answer = apply(&f, &mia, &mr, &comment).await.unwrap();
            assert_eq!((answer.state.as_str(), reason(&answer)), (SUGGESTION_REFUSED, expected));
        }
        *f.changes.refuse_suggestion.lock().unwrap() = None;
        let seen_before = MergeRequest {
            source_head: rev('e'),
            ..mr.clone()
        };
        let moved = apply(&f, &mia, &seen_before, &comment).await.unwrap();
        assert_eq!(reason(&moved), REFUSED_SOURCE_MOVED);
        assert!(f.changes.pushes.lock().unwrap().is_empty());

        f.directory.insert("lock-holder", "Hal#0006");
        *f.changes.refuse_push.lock().unwrap() = Some(|| {
            let locks = vec![MergeLock {
                path: "src/a.rs".into(),
                owner_id: "lock-holder".into(),
                branch: lore_id(),
            }];
            Ok(PushOutcome::NotSent(PushRefusal::Locked { locks, total: 1 }))
        });
        let refusal = apply(&f, &mia, &mr, &comment).await.unwrap().refusal.unwrap();
        assert_eq!(refusal.reason, REFUSED_LOCKED);
        assert!(refusal.text.contains("this file"), "{}", refusal.text);
        let held = &refusal.paths[0];
        assert_eq!(
            (held.kind.as_str(), held.owner_handle.as_str()),
            (PATH_LOCKED, "Hal#0006")
        );
        assert_eq!(resolved(&f, &p, &mia, &mr, &comment).await.0, 0);
    })
    .await;
}
