use super::*;
use opsapi::RetryMode;

#[test]
fn message_constants_are_pinned() {
    let pinned = [
        (UNKNOWN_KIND, "authz: unknown kind"),
        (KIND_OWNED_ELSEWHERE, "authz: kind owned elsewhere"),
        (UNKNOWN_ROLE, "authz: unknown role"),
        (MALFORMED_USER_ID, "authz: malformed user id"),
        (RESOURCE_DROPPED, "authz: resource dropped"),
        (FULL_CATALOG_ROLE, "authz: full catalog role"),
        (UNKNOWN_ACTION, "authz: unknown action"),
        (UNKNOWN_USER, "authz: unknown user"),
        (USER_DELETED, "authz: user deleted"),
        (CLIENT_DELETED, "authz: client deleted"),
        (UNKNOWN_CLIENT, "authz: unknown client"),
        (AUDIENCE_TAKEN, "authz: audience taken"),
        (RESOURCE_TEMPLATE_OVERLAPS, "authz: resource template overlaps"),
        (ALREADY_GRANTED, "authz: already granted"),
        (GRANT_CHANGED, "authz: grant changed"),
        (LAST_HOLDER, "authz: last holder"),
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
    // Every op with its mode: the checked writes refuse a replay of a landed call, so they are
    // never replayed; every other op is #[retry_safe]. An op without a row, or a row without
    // an op, fails.
    use RetryMode::{Never, OnceAfterReconnect as Once};
    let table = [
        ("authz.actions", Once),
        ("authz.audienceAccess", Once),
        ("authz.declareKind", Once),
        ("authz.declareResourceServer", Once),
        ("authz.declareRoles", Once),
        ("authz.dropResource", Once),
        ("authz.globalRole", Once),
        ("authz.grant", Once),
        ("authz.grantChecked", Never),
        ("authz.grantCreator", Once),
        ("authz.grantGlobalChecked", Never),
        ("authz.grantsOf", Once),
        ("authz.holders", Once),
        ("authz.holdersOfKind", Once),
        ("authz.resourceAccess", Once),
        ("authz.resourcesFor", Once),
        ("authz.revoke", Once),
        ("authz.revokeChecked", Never),
        ("authz.revokeGlobalChecked", Never),
        ("authz.roles", Once),
    ];
    let ops: Vec<opsapi::WireOp> = [
        authz_catalog_rpc::wire_ops(),
        authz_write_rpc::wire_ops(),
        authz_query_rpc::wire_ops(),
    ]
    .concat();
    let mut served: Vec<(&str, RetryMode)> = ops.iter().map(|op| (op.method, op.retry_mode)).collect();
    served.sort_unstable_by_key(|(method, _)| *method);
    // Sorted and strictly increasing on both sides: the methods are distinct and the two lists
    // are equal row for row, a missing row, an extra op and a wrong mode alike.
    assert!(
        table.windows(2).all(|w| w[0].0 < w[1].0),
        "the table is sorted and distinct"
    );
    assert!(
        served.windows(2).all(|w| w[0].0 < w[1].0),
        "a wire method is served twice"
    );
    assert_eq!(served, table);
}
