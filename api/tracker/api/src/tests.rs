use super::*;

#[test]
fn the_key_rule_takes_two_to_ten_ascii_uppercase_letters() {
    for key in ["AB", "SWG", "ABCDEFGHIJ"] {
        assert!(check_key(key).is_ok(), "{key:?} refused");
    }
    for key in [
        "",
        "A",
        "ABCDEFGHIJK",
        "Ab",
        "ab",
        "A1",
        "A-B",
        " AB",
        "AB ",
        "AÄ",
        "ÄÖ",
    ] {
        let err = check_key(key).expect_err(key);
        assert_eq!(err.status, opsapi::Status::Invalid, "{key:?}");
    }
}

#[test]
fn the_kind_and_its_actions_are_authz_names() {
    authzapi::check_name("kind", AUTHZ_KIND).unwrap();
    let actions: Vec<String> = ACTIONS.iter().map(|a| a.to_string()).collect();
    authzapi::check_actions("actions", &actions).unwrap();
}

#[test]
fn the_default_roles_name_only_declared_actions() {
    let mut names = std::collections::BTreeSet::new();
    for (name, actions) in DEFAULT_ROLES {
        authzapi::check_name("role", name).unwrap();
        assert_ne!(name, authzapi::CREATOR_ROLE, "authz declares the creator role itself");
        assert!(names.insert(name), "role {name} repeated");
        for action in actions {
            assert!(ACTIONS.contains(action), "role {name} names undeclared action {action}");
            assert_ne!(*action, CREATE_PROJECT, "role {name} is a project role");
        }
    }
}

#[test]
fn the_project_creator_role_is_a_global_role_of_its_own() {
    authzapi::check_name("role", PROJECT_CREATOR_ROLE).unwrap();
    assert_ne!(PROJECT_CREATOR_ROLE, authzapi::CREATOR_ROLE);
    assert!(DEFAULT_ROLES.iter().all(|(name, _)| *name != PROJECT_CREATOR_ROLE));
    assert!(ACTIONS.contains(&CREATE_PROJECT));
}

// Callers match on these exact values; a change is a contract break.
#[test]
fn contract_constants_are_pinned() {
    assert_eq!(AUTHZ_KIND, "tracker");
    assert_eq!(ACTIONS, ["read", "write", "decide", "admin", "create-project"]);
    assert_eq!(
        DEFAULT_ROLES.map(|(name, _)| name),
        ["viewer", "contributor", "maintainer", "admin"]
    );
    assert_eq!(PROJECT_CREATOR_ROLE, "project-creator");
    assert_eq!((MIN_KEY_LEN, MAX_KEY_LEN), (2, 10));
    assert_eq!(
        (MAX_HANDLE_BYTES, MAX_ROLE_BYTES, MAX_USER_ID_BYTES, MAX_AREA_NAME_BYTES),
        (133, 64, 64, 255)
    );
    assert_eq!(CLEARABLE, ["delegate", "area", "flags", "body", "priority"]);
    assert_eq!(MAX_SUBJECT_BYTES, 1024);
    assert_eq!(
        (MAX_DOC_BODY_BYTES, DOC_TYPES, MAX_DOC_MENTIONS),
        (512 * 1024, ["plan", "research", "reference"], 200)
    );
    assert_eq!(MAX_DOC_STEPS, 200);
    assert_eq!((MAX_REASON_BYTES, MAX_CANDIDATES), (1024, 5));
    assert_eq!(
        (MAX_COMMENT_BYTES, MAX_REF_BYTES, MAX_MENTIONS, MAX_SHOWN),
        (16384, 128, 20, 200)
    );
    assert_eq!(
        LINK_KINDS,
        [
            "duplicates",
            "blocks",
            "mentions",
            "discovered-from",
            "originates-from",
            "implemented-by",
            "part-of",
            "addresses",
            "milestone"
        ]
    );
    assert_eq!(
        OBJECT_KINDS,
        [
            "item",
            "lore-revision",
            "lore-review",
            "git-commit",
            "document",
            "milestone"
        ]
    );
    assert_eq!(
        DOC_LINK_PAIRS,
        [("item", "part-of", "document"), ("document", "addresses", "item")]
    );
    assert_eq!(
        (
            SOURCE_MANUAL,
            SOURCE_MENTION,
            SOURCE_DISCOVERED,
            SOURCE_COMMIT,
            SOURCE_REVIEW,
            SOURCE_SYNC
        ),
        ("manual", "mention", "discovered", "commit", "review", "sync")
    );
    assert_eq!((MAX_QUERY_BYTES, MAX_QUERY_TOKENS, MAX_CURSOR_BYTES), (512, 16, 256));
    assert_eq!(
        QUERY_FIELDS,
        [
            "state",
            "type",
            "priority",
            "flag",
            "area",
            "owner",
            "delegate",
            "claimed_for",
            "on_behalf_of",
            "model",
            "milestone",
            "plan"
        ]
    );
    assert_eq!(NEGATABLE_FIELDS, QUERY_FIELDS);
    assert_eq!(SORTS, ["new", "updated", "priority"]);
    assert_eq!(
        PRESENCE_FIELDS,
        [
            "priority",
            "flag",
            "area",
            "owner",
            "delegate",
            "claimed_for",
            "on_behalf_of",
            "model",
            "milestone",
            "plan"
        ]
    );
    assert_eq!(
        (
            MIN_CLAIM_TTL_SECS,
            MAX_CLAIM_TTL_SECS,
            DEFAULT_CLAIM_TTL_SECS,
            MAX_CLAIM_TOKEN_BYTES
        ),
        (60, 3600, 900, 36)
    );
}

#[test]
fn the_vocabulary_is_a_retry_safe_read_for_signed_in_callers() {
    let op = user_rpc::describe()
        .ops
        .into_iter()
        .find(|o| o.method == "tracker.vocabulary")
        .expect("tracker.vocabulary described");
    assert_eq!((op.verb.as_str(), op.path.as_str()), ("POST", "/tracker/vocabulary"));
    // A user op: the gateway refuses a call without a user token before it reaches the tracker.
    assert_eq!(op.auth, opsapi::AuthReq::User);
    assert_eq!(op.retry_mode, opsapi::RetryMode::OnceAfterReconnect);
    assert!(op.args.is_empty(), "the vocabulary read takes no input: {:?}", op.args);
}

#[test]
fn list_fields_name_summary_fields() {
    for field in PRESENCE_FIELDS {
        assert!(QUERY_FIELDS.contains(&field), "{field}");
    }
    for field in DEFAULT_SUMMARY_FIELDS.into_iter().chain(CLAIM_SUMMARY_FIELDS) {
        assert!(SUMMARY_FIELDS.contains(&field), "{field}");
    }
    let json = serde_json::to_value(ItemSummary {
        key: "AB-1".into(),
        title: Some("t".into()),
        ..ItemSummary::default()
    })
    .unwrap();
    assert_eq!(json, serde_json::json!({"key": "AB-1", "title": "t"}));
}

#[test]
fn a_summary_carries_its_plan_only_when_selected_and_reads_an_answer_without_one() {
    assert!(SUMMARY_FIELDS.contains(&"plan"));
    assert!(!DEFAULT_SUMMARY_FIELDS.contains(&"plan"));
    let summary = ItemSummary {
        key: "AB-1".into(),
        plan: Some(ItemPlan {
            slug: "a-plan".into(),
            title: "A plan".into(),
        }),
        ..ItemSummary::default()
    };
    let json = serde_json::json!({"key": "AB-1", "plan": {"slug": "a-plan", "title": "A plan"}});
    assert_eq!(serde_json::to_value(&summary).unwrap(), json);
    assert_eq!(serde_json::from_value::<ItemSummary>(json).unwrap(), summary);
    let without: ItemSummary = serde_json::from_value(serde_json::json!({"key": "AB-1"})).unwrap();
    assert_eq!(without.plan, None);
}

#[test]
fn link_pairs_name_declared_kinds_once_and_external_ends_take_only_their_kinds() {
    let mut seen = std::collections::BTreeSet::new();
    for (kind, to_kind) in LINK_PAIRS {
        assert!(
            LINK_KINDS.contains(&kind) && OBJECT_KINDS.contains(&to_kind),
            "{kind} -> {to_kind}"
        );
        assert!(seen.insert((kind, to_kind)), "{kind} -> {to_kind} repeated");
        if to_kind == OBJECT_MILESTONE || kind == LINK_MILESTONE {
            assert_eq!(
                (kind, to_kind),
                (LINK_MILESTONE, OBJECT_MILESTONE),
                "a milestone link goes to a milestone, and only it does"
            );
        } else if to_kind != OBJECT_ITEM {
            assert!(
                [LINK_ORIGINATES_FROM, LINK_MENTIONS, LINK_IMPLEMENTED_BY].contains(&kind),
                "{kind} -> {to_kind}"
            );
        } else {
            assert_ne!(
                kind, LINK_IMPLEMENTED_BY,
                "implemented-by links a revision or a merge request, never an item"
            );
        }
    }
    for to_kind in [OBJECT_LORE_REVISION, OBJECT_LORE_REVIEW] {
        assert!(
            seen.contains(&(LINK_IMPLEMENTED_BY, to_kind)),
            "implemented-by -> {to_kind} missing"
        );
    }
    for kind in [LINK_DUPLICATES, LINK_BLOCKS, LINK_MENTIONS, LINK_DISCOVERED_FROM] {
        assert!(seen.contains(&(kind, OBJECT_ITEM)), "{kind} -> item missing");
    }
}

#[test]
fn doc_link_pairs_have_a_document_end_and_kinds_no_link_pair_names() {
    for (from_kind, kind, to_kind) in DOC_LINK_PAIRS {
        assert!(LINK_KINDS.contains(&kind), "{kind}");
        assert!(
            OBJECT_KINDS.contains(&from_kind) && OBJECT_KINDS.contains(&to_kind),
            "{from_kind} {kind} {to_kind}"
        );
        assert!(
            from_kind == OBJECT_DOCUMENT || to_kind == OBJECT_DOCUMENT,
            "{from_kind} {kind} {to_kind}"
        );
        assert!(
            LINK_PAIRS.iter().all(|(k, to)| *k != kind && *to != OBJECT_DOCUMENT),
            "{kind} in LINK_PAIRS"
        );
    }
}
