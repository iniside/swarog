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
        (CLIENT_PRINCIPALS_NOT_YET, "authz: client principals not yet"),
    ];
    for (constant, want) in pinned {
        assert_eq!(constant, want);
    }
    let distinct: std::collections::BTreeSet<&str> = pinned.iter().map(|(c, _)| *c).collect();
    assert_eq!(distinct.len(), pinned.len(), "two message constants share a value");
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
}

#[test]
fn wire_methods_are_distinct_and_retry_safe() {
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
            "authz.declareKind",
            "authz.declareResourceServer",
            "authz.dropResource",
            "authz.grant",
            "authz.grantCreator",
            "authz.holders",
            "authz.holdersOfKind",
            "authz.resourceAccess",
            "authz.resourcesFor",
            "authz.revoke",
        ]
    );
    for op in &ops {
        assert!(
            matches!(op.retry_mode, RetryMode::OnceAfterReconnect),
            "{} is not #[retry_safe]",
            op.method
        );
    }
}
