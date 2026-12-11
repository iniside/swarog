use super::*;

#[test]
fn the_key_rule_takes_two_to_ten_ascii_uppercase_letters() {
    for key in ["AB", "SWG", "ABCDEFGHIJ"] {
        assert!(check_key(key).is_ok(), "{key:?} refused");
    }
    for key in ["", "A", "ABCDEFGHIJK", "Ab", "ab", "A1", "A-B", " AB", "AB ", "AÄ", "ÄÖ"] {
        let err = check_key(key).expect_err(key);
        assert_eq!(err.status, opsapi::Status::Invalid, "{key:?}");
    }
}

#[test]
fn a_visibility_is_public_or_private() {
    assert!(check_visibility("visibility", VISIBILITY_PUBLIC).is_ok());
    assert!(check_visibility("visibility", VISIBILITY_PRIVATE).is_ok());
    for v in ["", "Public", "internal"] {
        let err = check_visibility("visibility", v).expect_err(v);
        assert_eq!(err.status, opsapi::Status::Invalid, "{v:?}");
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

// Callers match on these exact values; a change is a contract break.
#[test]
fn contract_constants_are_pinned() {
    assert_eq!(AUTHZ_KIND, "tracker");
    assert_eq!(ACTIONS, ["read", "write", "decide", "admin", "create-project"]);
    assert_eq!(
        DEFAULT_ROLES.map(|(name, _)| name),
        ["viewer", "contributor", "maintainer", "admin"]
    );
    assert_eq!((MIN_KEY_LEN, MAX_KEY_LEN), (2, 10));
    assert_eq!((VISIBILITY_PUBLIC, VISIBILITY_PRIVATE), ("public", "private"));
}
