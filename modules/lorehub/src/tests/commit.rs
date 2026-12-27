//! `lorehub.commitChange` up to the push and what it makes of the push's answer: who may commit, what is refused before
//! loreserver is asked, and how the branch's head and history settle an answer that did not come. A commit on a real
//! loreserver: `live_changes.rs`.

use super::activity::{parents, NoAgents};
use super::changes::{file, stored};
use super::fake_lore::{revision_item, wire_branch};
use super::members;
use super::merges::{merges, merges_with, silent, verifier, EXPIRED, P1, P2};
use super::revisions::{chain, sig, ZERO};
use super::user::{as_user, assert_refused, insert_named, ops, Handles, Loreserver, NoAccounts};
use super::*;
use crate::user::MISSING_USER;
use lorehubapi::reasons::{
    AGENT_MAY_NOT_COMMIT, MALFORMED_CHANGE, MALFORMED_MESSAGE, MAY_NOT_COMMIT, UNKNOWN_REPOSITORY,
};
use lorehubapi::{
    ChangeRefusal, CommitAnswer, CommitReason, CommitState, FileAction, FileChange, FileRefusal, LockInWay, MergeLock,
    PushChange, PushOutcome, PushRefusal, User, MAX_CHANGE_BYTES, MAX_COMMIT_MESSAGE_BYTES, MAX_STORED_FILE_BYTES,
};
use opsapi::Identity;

const BRANCH: [u8; 16] = [3; 16];

async fn commit(
    user: &crate::user::LorehubUser,
    identity: Identity,
    repository: &str,
    message: &str,
    files: Vec<FileChange>,
    token: &str,
) -> Result<CommitAnswer, Error> {
    let (branch, head) = (to_hex(&BRANCH), "a".repeat(64));
    user.commit_change(
        identity,
        repository.into(),
        branch,
        head,
        message.into(),
        files,
        token.into(),
    )
    .await
}

fn edit() -> Vec<FileChange> {
    vec![file(FileAction::Replace, "a.txt", Some(b"b\n"))]
}

fn reason(answer: &CommitAnswer) -> Option<CommitReason> {
    assert_eq!(answer.state == CommitState::Refused, answer.refusal.is_some());
    answer.refusal.as_ref().map(|refusal| refusal.reason)
}

#[tokio::test]
async fn a_person_with_write_and_their_own_token_commits_and_nobody_else() {
    let Some(mut t) = members::ops(&[]).await else {
        return;
    };
    let id = fresh_id(&t.pool).await;
    insert_named(&t.rows, &id, "games/commit").await;
    t.authz.grant_on("p1", &id, "developer");
    t.authz.grant_on("p2", &id, "viewer");
    let (url, taken) = silent().await;
    let second = Duration::from_secs(1);
    t.user.merges = Arc::new(merges(&url, verifier(), second));
    let repo = to_hex(&id);

    let viewer = commit(&t.user, as_user("p2"), &repo, "m", edit(), P2).await;
    assert_refused(viewer, Status::Forbidden, MAY_NOT_COMMIT);
    let stranger = commit(&t.user, as_user("p3"), &repo, "m", edit(), P1).await;
    assert_refused(stranger, Status::NotFound, UNKNOWN_REPOSITORY);
    let key_alone = commit(&t.user, Identity::default(), &repo, "m", edit(), P1).await;
    assert_eq!(key_alone.unwrap_err().msg, MISSING_USER);
    for token in [P2, EXPIRED] {
        let answer = commit(&t.user, as_user("p1"), &repo, "m", edit(), token).await.unwrap();
        assert_eq!(reason(&answer), Some(CommitReason::TokenRefused));
    }

    let over = vec![stored("a.bin", MAX_STORED_FILE_BYTES + 1)];
    let viewer = commit(&t.user, as_user("p2"), &repo, "m", over.clone(), P2).await;
    assert_refused(viewer, Status::Forbidden, MAY_NOT_COMMIT);
    let answer = commit(&t.user, as_user("p1"), &repo, "m", over, P1).await.unwrap();
    assert_eq!(reason(&answer), Some(CommitReason::Files));
    let files = answer.refusal.unwrap().files;
    assert_eq!(
        (files[0].path.as_str(), files[0].reason),
        ("a.bin", FileRefusal::TooLarge)
    );

    let agent = merges_with(&url, verifier(), parents(&[("p1", "p2")]), "service", second);
    t.user.merges = Arc::new(agent);
    let answer = commit(&t.user, as_user("p1"), &repo, "m", edit(), P1).await;
    assert_refused(answer, Status::Forbidden, AGENT_MAY_NOT_COMMIT);
    let unread = merges_with(&url, verifier(), Arc::new(NoAgents), "service", second);
    t.user.merges = Arc::new(unread);
    let answer = commit(&t.user, as_user("p1"), &repo, "m", edit(), P1).await.unwrap();
    assert_eq!(reason(&answer), Some(CommitReason::Unreachable));
    assert_eq!(taken.load(Ordering::SeqCst), 0, "loreserver was dialled");

    t.user.merges = Arc::new(merges(&url, verifier(), second));
    let answer = commit(&t.user, as_user("p1"), &repo, "m", edit(), P1).await.unwrap();
    assert_eq!(reason(&answer), Some(CommitReason::TooSlow));
    assert!(taken.load(Ordering::SeqCst) > 0, "the person's own token was not used");
}

#[tokio::test]
async fn a_change_that_cannot_be_is_refused_before_anything_is_read() {
    let Some(t) = members::ops(&[]).await else {
        return;
    };
    let repo = "7".repeat(32);
    let as_p1 = |message: String, files: Vec<FileChange>| {
        let (user, repo) = (&t.user, &repo);
        async move { commit(user, as_user("p1"), repo, &message, files, P1).await }
    };
    let long = "m".repeat(MAX_COMMIT_MESSAGE_BYTES + 1);
    for message in ["", " \r\n\t", "a\0b", &long] {
        let answer = as_p1(message.into(), edit()).await;
        assert_refused(answer, Status::Invalid, MALFORMED_MESSAGE);
    }
    assert_refused(as_p1("m".into(), vec![]).await, Status::Invalid, MALFORMED_CHANGE);
    let mut both = edit();
    both[0].stored = stored("a.txt", 1).stored;
    assert_refused(as_p1("m".into(), both).await, Status::Invalid, MALFORMED_CHANGE);

    let sized = |size: usize| vec![file(FileAction::Add, "a.txt", Some(&vec![b'"'; size]))];
    let answer = as_p1("m".into(), sized(MAX_CHANGE_BYTES + 1)).await.unwrap();
    assert_eq!(reason(&answer), Some(CommitReason::TooLarge));
    let at = as_p1("m".repeat(MAX_COMMIT_MESSAGE_BYTES), sized(MAX_CHANGE_BYTES)).await;
    assert_refused(at, Status::NotFound, UNKNOWN_REPOSITORY);
}

/// The largest change the op takes has room in the gateway's 1 MiB body, whatever its characters are.
#[test]
fn the_largest_text_passes_the_gateway() {
    let body = serde_json::json!({
        "branch": "a".repeat(32),
        "head": "a".repeat(64),
        "message": "\n".repeat(MAX_COMMIT_MESSAGE_BYTES),
        "files": [file(FileAction::Replace, &"p".repeat(lorehubapi::MAX_CHANGE_PATH_BYTES), Some(&vec![b'\n'; MAX_CHANGE_BYTES]))],
        "token": "t".repeat(lorehubapi::MAX_REPOSITORY_TOKEN_BYTES),
    });
    let size = body.to_string().len();
    assert!(size < 1024 * 1024, "{size}");
}

#[tokio::test]
async fn the_branch_tells_what_became_of_a_push_without_a_clear_answer() {
    let Some(mut t) = ops(Loreserver::Silent, None).await else {
        return;
    };
    // The change was built on line[4]; the branch went on over it, or beside it.
    let line = chain(5);
    let change = revision_item(5, [sig(&line[4]), ZERO]);
    let over = revision_item(6, [sig(&change), ZERO]);
    let beside = revision_item(5, [sig(&line[4]), sig(&line[1])]);
    let known = [line.clone(), vec![change.clone(), over.clone(), beside.clone()]].concat();
    let hex = |item| to_hex(&sig(item));
    let push = PushChange {
        repository: "7".repeat(32),
        person: "p1".into(),
        token: P1.into(),
        branch: to_hex(&BRANCH),
        head: hex(&line[4]),
        revision: hex(&change),
        start_by: 0,
    };
    let unanswered = || PushOutcome::Unanswered;
    let refused = |refusal| PushOutcome::Refused(refusal);
    let (committed, refusal, unknown) = (CommitState::Committed, CommitState::Refused, CommitState::Unknown);
    let moved = Some(CommitReason::HeadMoved);
    for (what, outcome, head, state, why) in [
        ("landed", unanswered(), Some(&change), committed, None),
        ("landed and pushed over", unanswered(), Some(&over), committed, None),
        ("another push won", unanswered(), Some(&beside), refusal, moved),
        ("may still land", unanswered(), Some(&line[4]), unknown, None),
        ("the branch is gone", unanswered(), None, unknown, None),
        (
            "refused though it landed before",
            refused(PushRefusal::TargetMoved),
            Some(&over),
            committed,
            None,
        ),
        (
            "refused as moved",
            refused(PushRefusal::TargetMoved),
            Some(&beside),
            refusal,
            moved,
        ),
        (
            "refused in place",
            refused(PushRefusal::NotAllowed),
            Some(&line[4]),
            refusal,
            Some(CommitReason::NotAllowed),
        ),
        (
            "not sent, the head moved",
            PushOutcome::NotSent(PushRefusal::TargetMoved),
            Some(&beside),
            refusal,
            moved,
        ),
    ] {
        {
            let mut state = t.fake.state.lock().unwrap();
            state.revisions = known.clone();
            state.branches = head
                .map(|head| wire_branch(&BRANCH, "topic", &sig(head)))
                .into_iter()
                .collect();
        }
        let answer = t.user.settled(&push, outcome).await;
        assert_eq!((answer.state, reason(&answer)), (state, why), "{what}: {answer:?}");
        let shown = if why == Some(CommitReason::NotAllowed) {
            None
        } else {
            head
        };
        assert_eq!(answer.head, shown.map(hex).unwrap_or_default(), "{what}");
        let revision = if state == committed { push.revision.as_str() } else { "" };
        assert_eq!(answer.revision, revision, "{what}");
    }
    {
        let mut state = t.fake.state.lock().unwrap();
        state.revisions.clear();
        state.branches = vec![wire_branch(&BRANCH, "topic", &sig(&over))];
    }
    let unread = t.user.settled(&push, unanswered()).await;
    assert_eq!((unread.state, unread.head), (unknown, hex(&over)), "no history");

    let locked = || {
        let lock = |owner: &str| MergeLock {
            path: "a.txt".into(),
            owner_id: owner.into(),
            branch: to_hex(&BRANCH),
        };
        PushOutcome::NotSent(PushRefusal::Locked {
            locks: vec![lock("p2"), lock("p9")],
            total: 3,
        })
    };
    let held = |owner: &str, handle: &str| LockInWay {
        path: "a.txt".into(),
        owner_id: owner.into(),
        owner_handle: handle.into(),
    };
    t.user.users = Arc::new(Handles(vec![("p2".into(), "bob#0002".into())]));
    let named = t.user.settled(&push, locked()).await.refusal.unwrap();
    assert_eq!((named.reason, named.locks_total), (CommitReason::Locked, 3));
    assert_eq!(named.locks, [held("p2", "bob#0002"), held("p9", "")]);
    t.user.users = Arc::new(NoAccounts);
    let unnamed = t.user.settled(&push, locked()).await.refusal.unwrap();
    assert_eq!(unnamed.locks, [held("p2", ""), held("p9", "")]);
}

#[test]
fn a_change_that_was_not_built_keeps_its_reason() {
    let head = || "ab".to_owned();
    let answer = crate::commit::not_built(ChangeRefusal::HeadMoved { head: head() }).unwrap();
    assert_eq!((reason(&answer), answer.head), (Some(CommitReason::HeadMoved), head()));
    for (refusal, why) in [
        (ChangeRefusal::NothingChanged, CommitReason::NothingChanged),
        (ChangeRefusal::Busy, CommitReason::Busy),
        (ChangeRefusal::TooSlow, CommitReason::TooSlow),
        (ChangeRefusal::NotFound, CommitReason::NotFound),
        (ChangeRefusal::StartNotOnParent, CommitReason::NotFound),
        (ChangeRefusal::StartUnread, CommitReason::Unreachable),
        (ChangeRefusal::NotAllowed, CommitReason::NotAllowed),
        (ChangeRefusal::NotSetUp { reason: head() }, CommitReason::NotSetUp),
        (ChangeRefusal::Unreachable, CommitReason::Unreachable),
    ] {
        assert_eq!(reason(&crate::commit::not_built(refusal).unwrap()), Some(why));
    }
}
