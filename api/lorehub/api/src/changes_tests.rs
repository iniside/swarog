use serde_json::json;

use super::*;

fn file(content: Option<&str>) -> FileChange {
    FileChange {
        path: "a.txt".into(),
        action: FileAction::Add,
        content: content.map(str::to_owned),
        stored: None,
    }
}

#[test]
fn neither_the_token_nor_the_content_is_in_the_debug_text() {
    let text = || "x".to_owned();
    let token = || "secret-token".to_owned();
    let create = CreateBranch {
        repository: text(),
        person: text(),
        token: token(),
        branch: text(),
        name: text(),
        parent: text(),
        start: text(),
    };
    let build = BuildChange {
        repository: text(),
        person: text(),
        token: token(),
        branch: text(),
        head: text(),
        parent: None,
        message: text(),
        files: vec![file(Some("c2VjcmV0"))],
    };
    let push = PushChange {
        repository: text(),
        person: text(),
        token: token(),
        branch: text(),
        head: text(),
        revision: text(),
        start_by: 1,
    };
    let shown = format!("{create:?} {build:?} {push:?}");
    assert!(!shown.contains("secret-token"), "{shown}");
    assert!(!shown.contains("c2VjcmV0"), "{shown}");
}

// Review and the portal match on these; a change is a contract break.
#[test]
fn the_answers_are_pinned_on_the_wire() {
    assert_eq!(
        serde_json::to_value(file(None)).unwrap(),
        json!({"path": "a.txt", "action": "add"})
    );
    let refused = |refusal| serde_json::to_value(CreateOutcome::Refused(refusal)).unwrap()["refused"].clone();
    for (refusal, wire, lasting) in [
        (CreateRefusal::Name, "name", true),
        (CreateRefusal::NameTaken, "name_taken", true),
        (CreateRefusal::IdTaken, "id_taken", true),
        (CreateRefusal::StartNotOnParent, "start_not_on_parent", true),
        (CreateRefusal::Start, "start", true),
        (CreateRefusal::Agent, "agent", true),
        (CreateRefusal::NotFound, "not_found", true),
        (CreateRefusal::NotAllowed, "not_allowed", true),
        (CreateRefusal::StartUnread, "start_unread", false),
        (CreateRefusal::TooSlow, "too_slow", false),
        (CreateRefusal::TokenRefused, "token_refused", false),
        (CreateRefusal::Unreachable, "unreachable", false),
    ] {
        assert_eq!(refusal.is_lasting(), lasting, "{wire}");
        assert_eq!(refused(refusal), json!(wire));
    }
    let created = CreateOutcome::Created { head: "ab".into() };
    assert_eq!(
        serde_json::to_value(created).unwrap(),
        json!({"created": {"head": "ab"}})
    );
    let refused = ChangeOutcome::Refused(ChangeRefusal::Files {
        files: vec![RefusedFile {
            path: "a".into(),
            reason: FileRefusal::OtherCase,
            at: Some("A".into()),
        }],
    });
    assert_eq!(
        serde_json::to_value(refused).unwrap(),
        json!({"refused": {"files": {"files": [{"path": "a", "reason": "other_case", "at": "A"}]}}})
    );
    for (reason, wire) in [
        (FileRefusal::Content, "content"),
        (FileRefusal::FileId, "file_id"),
        (FileRefusal::NotStored, "not_stored"),
        (FileRefusal::Incomplete, "incomplete"),
        (FileRefusal::OtherSize, "other_size"),
        (FileRefusal::Cut, "cut"),
        (FileRefusal::TooLarge, "too_large"),
        (FileRefusal::TooMuch, "too_much"),
    ] {
        assert_eq!(serde_json::to_value(reason).unwrap(), json!(wire));
    }
    let answer = CommitAnswer {
        state: CommitState::Refused,
        revision: String::new(),
        head: "ab".into(),
        refusal: Some(CommitRefusal {
            reason: CommitReason::Locked,
            files: vec![],
            locks: vec![LockInWay {
                path: "a".into(),
                owner_id: "u".into(),
                owner_handle: "h".into(),
            }],
            locks_total: 1,
        }),
    };
    assert_eq!(
        serde_json::to_value(answer).unwrap(),
        json!({"state": "refused", "revision": "", "head": "ab", "refusal": {
            "reason": "locked", "files": [], "locks": [{"path": "a", "owner_id": "u", "owner_handle": "h"}],
            "locks_total": 1
        }})
    );
}
