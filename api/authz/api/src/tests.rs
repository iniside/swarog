use super::*;
use opsapi::RetryMode;

#[test]
fn message_constants_are_pinned() {
    let pinned = [
        (UNKNOWN_KIND, "authz: unknown kind"),
        (KIND_OWNED_ELSEWHERE, "authz: kind owned elsewhere"),
        (UNKNOWN_ROLE, "authz: unknown role"),
        (MALFORMED_PLAYER_ID, "authz: malformed player id"),
        (RESOURCE_DROPPED, "authz: resource dropped"),
        (FULL_CATALOG_ROLE, "authz: full catalog role"),
        (UNKNOWN_ACTION, "authz: unknown action"),
        (UNKNOWN_PLAYER, "authz: unknown player"),
        (PLAYER_DELETED, "authz: player deleted"),
        (CLIENT_DELETED, "authz: client deleted"),
        (UNKNOWN_CLIENT, "authz: unknown client"),
        (AUDIENCE_TAKEN, "authz: audience taken"),
        (RESOURCE_TEMPLATE_OVERLAPS, "authz: resource template overlaps"),
    ];
    for (constant, want) in pinned {
        assert_eq!(constant, want);
    }
    let distinct: std::collections::BTreeSet<&str> = pinned.iter().map(|(c, _)| *c).collect();
    assert_eq!(distinct.len(), pinned.len(), "two message constants share a value");
}

#[test]
fn an_action_list_is_bounded_valid_and_unrepeated() {
    let names = |n: usize| (0..n).map(|i| format!("a{i}")).collect::<Vec<_>>();
    check_actions("acts", &[]).unwrap();
    check_actions("acts", &names(MAX_ACTIONS)).unwrap();
    let refused = |actions: Vec<String>| {
        let err = check_actions("acts", &actions).expect_err("refused");
        assert_eq!(err.status, opsapi::Status::Invalid, "{err:?}");
        assert!(err.msg.starts_with("acts: "), "{}", err.msg);
    };
    refused(names(MAX_ACTIONS + 1));
    refused(vec!["read".into(), "read".into()]);
    refused(vec!["Read".into()]);
    refused(vec![String::new()]);
    refused(vec!["a".repeat(MAX_NAME_BYTES + 1)]);
}

#[test]
fn caps_are_pinned() {
    assert_eq!(MAX_NAME_BYTES, 64);
    assert_eq!(MAX_RESOURCE_BYTES, 256);
    assert_eq!(MAX_PRINCIPAL_ID_BYTES, 64);
    assert_eq!(MAX_ACTIONS, 64);
    assert_eq!(DEFAULT_PAGE_LIMIT, 100);
    assert_eq!(MAX_PAGE_LIMIT, 500);
    assert_eq!(MAX_CURSOR_BYTES, 512);
    assert_eq!(CREATOR_ROLE, "creator");
    assert_eq!(RESOURCE_ID_PLACEHOLDER, "{id}");
    assert_eq!(MAX_RESOURCE_ID_BYTES, 64);
    assert_eq!(MAX_RESOURCE_AUDIENCE_BYTES, 256);
    assert_eq!(MAX_RESOURCE_TEMPLATE_BYTES, 256);
    assert_eq!(MAX_RESOURCE_ID_TEMPLATE_BYTES, 128);
    assert_eq!(MAX_RESOURCE_URL_BYTES, 316);
    assert_eq!(MAX_RESOURCE_GRANT_BYTES, 1024);
    assert_eq!(MAX_ROOT_DOMAIN_BYTES, 253);
    assert_eq!(MAX_RESOURCE_ROOT_DOMAINS, 4);
    assert_eq!(MAX_RESOURCE_ROOT_DOMAINS_BYTES, 256);
    assert_eq!(MAX_RESOURCE_ROOT_DOMAINS_JSON_BYTES, 269);
    assert_eq!(MAX_RESOURCE_ANSWER_JSON_BYTES, 1551);
    assert_eq!(MAX_ROLE_DECLS, 64);
}

#[test]
fn wire_methods_are_distinct_with_their_retry_modes() {
    let ops: Vec<opsapi::WireOp> = [
        authz_catalog_rpc::wire_ops(),
        authz_write_rpc::wire_ops(),
        authz_query_rpc::wire_ops(),
    ]
    .concat();
    let mut methods: Vec<&str> = ops.iter().map(|op| op.method).collect();
    methods.sort_unstable();
    assert_eq!(
        methods,
        [
            "authz.actions",
            "authz.audienceAccess",
            "authz.declareKind",
            "authz.declareResourceServer",
            "authz.declareRoles",
            "authz.dropResource",
            "authz.globalRole",
            "authz.grant",
            "authz.grantChecked",
            "authz.grantCreator",
            "authz.grantGlobalChecked",
            "authz.grantsOf",
            "authz.holders",
            "authz.holdersOfKind",
            "authz.resourceAccess",
            "authz.resourcesFor",
            "authz.revoke",
            "authz.revokeChecked",
            "authz.revokeGlobalChecked",
            "authz.roles",
        ]
    );
    // The checked writes refuse a replay of a landed call, so they must not be replayed.
    let never = ["authz.grantChecked", "authz.revokeChecked", "authz.grantGlobalChecked", "authz.revokeGlobalChecked"];
    for op in &ops {
        if never.contains(&op.method) {
            assert!(matches!(op.retry_mode, RetryMode::Never), "{} is #[retry_safe]", op.method);
        } else {
            assert!(
                matches!(op.retry_mode, RetryMode::OnceAfterReconnect),
                "{} is not #[retry_safe]",
                op.method
            );
        }
    }
}
