use super::*;

// Callers match on these exact values; a change is a contract break.
#[test]
fn contract_constants_are_pinned() {
    assert_eq!(NO_HEAD, "lorehub: the branch has no revision");
    assert_eq!(UNKNOWN_BRANCH, "lorehub: unknown branch");
    assert_eq!(MAX_CANDIDATES, 100);
    assert_eq!((MAX_PATH_PATTERNS, MAX_PATH_PATTERN_BYTES), (50, 256));
    assert_eq!(AUTHZ_KIND, "lorehub");
    assert_eq!(READ_ACTION, "read");
    assert_eq!(OWNER_ACTION, "owner");
    assert_eq!(ADMIN_ACTION, "admin");
    assert_eq!(MAX_NAME_BYTES, 255);
    assert_eq!(MAX_DESCRIPTION_BYTES, 4096);
    assert_eq!(MAX_CURSOR_BYTES, 514);
    assert_eq!(MAX_HANDLE_BYTES, 133);
    assert_eq!(MAX_ROLE_BYTES, 64);
    assert_eq!(MAX_USER_ID_BYTES, 64);
    assert_eq!(MAX_BRANCH_NAME_BYTES, 1000);
    assert_eq!(STALE_LOCK_DAYS, 14);
    assert_eq!(MAX_USER_IDS, 256);
    assert_eq!(MAX_REVIEWER_CANDIDATES, 100);
    assert_eq!(MAX_PINS, 20);
    assert_eq!((MAX_TOPICS, MAX_TOPIC_BYTES, MAX_QUERY_BYTES), (10, 32, 256));
    assert!(reasons::TOO_MANY_TOPICS.contains(&MAX_TOPICS.to_string()));
    assert_eq!(MAX_ACTIVITY_LIMIT, 50);
    assert_eq!(
        [ACTIVITY_PUSHED, ACTIVITY_BRANCH_CREATED, ACTIVITY_BRANCH_DELETED],
        ["pushed", "branch_created", "branch_deleted"]
    );
    assert_eq!(
        [ACTOR_AGENT, ACTOR_PERSON, ACTOR_UNKNOWN],
        ["agent", "person", "unknown"]
    );
    assert!(reasons::PIN_LIMIT.contains(&MAX_PINS.to_string()));
}

/// A peer older than `topics`, `registered_at`, `stars` and `watchers` sends a row without them.
#[test]
fn a_repository_row_parses_without_the_added_fields() {
    let old = serde_json::json!({
        "id": "a", "name": "games/old", "actions": ["read"], "description": "d", "default_branch": "main",
        "last_push_at": null, "last_push_by": null, "last_push_handle": null, "locks": 1
    });
    let row: Repository = serde_json::from_value(old).unwrap();
    assert_eq!((row.topics, row.registered_at), (Vec::<String>::new(), None));
    assert_eq!((row.stars, row.watchers), (0, 0));
    assert_eq!((row.name.as_str(), row.locks), ("games/old", Some(1)));
}

#[test]
fn a_resource_id_names_exactly_one_repository() {
    let id = "0123456789abcdef0123456789abcdef";
    let resource = repository_resource_id(id).unwrap();
    assert_eq!(resource, format!("urc-{id}"));
    assert_eq!(resource.len(), RESOURCE_ID_BYTES);
    assert!(is_repository_resource_id(&resource));
    for bad in [
        "",
        "*",
        &id[1..],
        &id.to_uppercase(),
        &format!("{id}0"),
        &format!("é{}", &id[2..]),
    ] {
        assert_eq!(repository_resource_id(bad), None, "{bad}");
        assert!(!is_repository_resource_id(&format!("urc-{bad}")), "{bad}");
    }
    for bad in [id, &format!(" {resource}"), &format!("URC-{id}")] {
        assert!(!is_repository_resource_id(bad), "{bad}");
    }
}

#[test]
fn an_archive_outcome_is_pinned_on_the_wire() {
    let refused = |refusal| serde_json::to_value(ArchiveOutcome::Refused(refusal)).unwrap();
    assert_eq!(
        serde_json::to_value(ArchiveOutcome::Archived {
            name: "topic".into(),
            head: Some("ab".into())
        })
        .unwrap(),
        serde_json::json!({"archived": {"name": "topic", "head": "ab"}})
    );
    assert_eq!(
        serde_json::to_value(ArchiveOutcome::AlreadyArchived {
            name: "topic".into(),
            head: None
        })
        .unwrap(),
        serde_json::json!({"already_archived": {"name": "topic", "head": null}})
    );
    assert_eq!(
        refused(ArchiveRefusal::HeadMoved { head: "cd".into() }),
        serde_json::json!({"refused": {"head_moved": {"head": "cd"}}})
    );
    for (refusal, wire) in [
        (ArchiveRefusal::UnknownBranch, "unknown_branch"),
        (ArchiveRefusal::DefaultBranch, "default_branch"),
        (ArchiveRefusal::NoHead, "no_head"),
        (ArchiveRefusal::Locked, "locked"),
        (ArchiveRefusal::Protected, "protected"),
        (ArchiveRefusal::NotSetUp, "not_set_up"),
        (ArchiveRefusal::ByServer, "by_server"),
    ] {
        assert_eq!(refused(refusal), serde_json::json!({ "refused": wire }));
    }
}

#[test]
fn a_created_visibility_is_snake_case_on_the_wire() {
    let wire = [Visibility::Public, Visibility::Private, Visibility::Unknown].map(|v| serde_json::to_value(v).unwrap());
    assert_eq!(wire, ["public", "private", "unknown"]);
}
