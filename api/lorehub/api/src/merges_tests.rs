use serde_json::json;

use super::*;

#[test]
fn the_token_is_not_in_the_debug_text() {
    let text = || "x".to_owned();
    let build = BuildMerge {
        repository: text(),
        person: text(),
        token: "secret-token".into(),
        source_branch: text(),
        source_head: text(),
        target_branch: text(),
        message: text(),
        squash: true,
    };
    let push = PushMerge {
        repository: text(),
        person: text(),
        token: "secret-token".into(),
        source_branch: text(),
        target_branch: text(),
        revision: text(),
        target_head: text(),
        squash_of: Some(text()),
        start_by: 1,
    };
    let build_update = BuildUpdate {
        repository: text(),
        person: text(),
        token: "secret-token".into(),
        branch: text(),
        head: text(),
        from_branch: text(),
        message: text(),
    };
    let push_update = PushUpdate {
        repository: text(),
        person: text(),
        token: "secret-token".into(),
        branch: text(),
        head: text(),
        revision: text(),
        start_by: 1,
    };
    let shown = format!("{build:?} {push:?} {build_update:?} {push_update:?}");
    assert!(!shown.contains("secret-token"), "{shown}");
}

/// A peer without squash sends neither field and answers what it built without `squash`.
#[test]
fn a_merge_without_the_squash_fields_is_a_merge() {
    let build = json!({
        "repository": "r", "person": "p", "token": "t", "source_branch": "s", "source_head": "h", "target_branch": "b",
        "message": "m"
    });
    assert!(!serde_json::from_value::<BuildMerge>(build).unwrap().squash);
    let push = json!({
        "repository": "r", "person": "p", "token": "t", "source_branch": "s", "target_branch": "b", "revision": "v",
        "target_head": "h", "start_by": 1
    });
    let merge: PushMerge = serde_json::from_value(push.clone()).unwrap();
    assert_eq!(merge.squash_of, None);
    assert_eq!(serde_json::to_value(merge).unwrap(), push);
    let built = json!({"revision": "v", "number": 1, "target_head": "h", "paths": [], "paths_total": 0});
    assert!(!serde_json::from_value::<BuiltMerge>(built).unwrap().squash);
}

// Review matches on these; a change is a contract break.
#[test]
fn the_answers_are_pinned_on_the_wire() {
    assert_eq!((MERGE_BUILD_SECS, MERGE_PUSH_SETTLED_SECS), (6, 110));
    for (refusal, wire) in [
        (BuildRefusal::NothingToMerge, json!("nothing_to_merge")),
        (
            BuildRefusal::SourceMoved { head: "ab".into() },
            json!({"source_moved": {"head": "ab"}}),
        ),
        (BuildRefusal::NoCommonHistory, json!("no_common_history")),
        (BuildRefusal::Busy, json!("busy")),
        (BuildRefusal::TooSlow, json!("too_slow")),
        (BuildRefusal::NotFound, json!("not_found")),
        (BuildRefusal::TokenRefused, json!("token_refused")),
        (BuildRefusal::NotAllowed, json!("not_allowed")),
        (
            BuildRefusal::NotSetUp { reason: "r".into() },
            json!({"not_set_up": {"reason": "r"}}),
        ),
        (BuildRefusal::Unreachable, json!("unreachable")),
        (
            BuildRefusal::Clashes {
                clashes: [ClashKind::Conflict, ClashKind::Binary, ClashKind::Link]
                    .map(|kind| MergeClash { path: "a".into(), kind })
                    .into(),
                total: 3,
            },
            json!({"clashes": {"clashes": [
                {"path": "a", "kind": "conflict"}, {"path": "a", "kind": "binary"}, {"path": "a", "kind": "link"}
            ], "total": 3}}),
        ),
    ] {
        let outcome = serde_json::to_value(BuildOutcome::Refused(refusal)).unwrap();
        assert_eq!(outcome, json!({ "refused": wire }));
    }
    let lock = MergeLock {
        path: "a".into(),
        owner_id: "u".into(),
        branch: "b".into(),
    };
    let locked = PushRefusal::Locked {
        locks: vec![lock],
        total: 1,
    };
    for (outcome, wire) in [
        (PushOutcome::Landed { number: 7 }, json!({"landed": {"number": 7}})),
        (
            PushOutcome::LandedAs {
                revision: "cd".into(),
                number: 7,
            },
            json!({"landed_as": {"revision": "cd", "number": 7}}),
        ),
        (PushOutcome::Unanswered, json!("unanswered")),
        (
            PushOutcome::NotSent(locked),
            json!({"not_sent": {"locked": {"locks": [{"path": "a", "owner_id": "u", "branch": "b"}], "total": 1}}}),
        ),
        (
            PushOutcome::NotSent(PushRefusal::TooLate),
            json!({"not_sent": "too_late"}),
        ),
        (
            PushOutcome::Refused(PushRefusal::TargetMoved),
            json!({"refused": "target_moved"}),
        ),
        (
            PushOutcome::Refused(PushRefusal::NotTheMerge),
            json!({"refused": "not_the_merge"}),
        ),
    ] {
        assert_eq!(serde_json::to_value(outcome).unwrap(), wire);
    }
}
