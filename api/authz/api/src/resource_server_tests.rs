use crate::{
    check_name, is_web_audience, ResourceGrant, ResourceServer, MAX_ACTIONS, MAX_RESOURCE_ANSWER_JSON_BYTES,
    MAX_RESOURCE_AUDIENCE_BYTES, MAX_RESOURCE_GRANT_BYTES, MAX_RESOURCE_ID_BYTES, MAX_RESOURCE_ID_TEMPLATE_BYTES,
    MAX_RESOURCE_TEMPLATE_BYTES, MAX_RESOURCE_URL_BYTES,
};
use opsapi::Status;

/// Lore's declaration: `ACTIONS` of `modules/lore/src/catalog.rs` without `create-repo`.
fn lore() -> ResourceServer {
    ResourceServer {
        audience: "https://lore.example.com".into(),
        resource_template: "https://lore.example.com/repo/{id}".into(),
        resource_id_template: "urc-{id}".into(),
        resource_wildcard: "urc-*".into(),
        required_action: "read".into(),
        actions: ["read", "write", "owner", "admin", "migrate", "push-protected", "obliterate", "presign"]
            .map(String::from)
            .to_vec(),
    }
}

/// `edit` applied to a valid declaration must be Invalid, naming `field`.
fn refused(field: &str, edit: impl FnOnce(&mut ResourceServer)) {
    let mut server = lore();
    edit(&mut server);
    let err = server.validate().expect_err(field);
    assert_eq!(err.status, Status::Invalid, "{field}: {err}");
    assert!(err.msg.starts_with(&format!("server.{field}:")), "{field}: {err}");
}

fn accepted(edit: impl FnOnce(&mut ResourceServer)) {
    let mut server = lore();
    edit(&mut server);
    if let Err(err) = server.validate() {
        panic!("{server:?}: {err}");
    }
}

#[test]
fn a_lore_declaration_is_valid() {
    lore().validate().unwrap();
}

#[test]
fn names_follow_the_one_grammar() {
    check_name("kind", &"k".repeat(crate::MAX_NAME_BYTES)).unwrap();
    check_name("kind", "lore.repo_2-x").unwrap();
    for bad in [String::new(), "k".repeat(crate::MAX_NAME_BYTES + 1), "-lore".into(), "Lore".into(), "ré".into()] {
        let err = check_name("kind", &bad).expect_err(&bad);
        assert_eq!(err.status, Status::Invalid);
        assert!(err.msg.starts_with("kind: "), "{err}");
    }
}

#[test]
fn the_audience_is_a_web_url_with_a_host() {
    refused("audience", |s| s.audience = "swarog".into());
    refused("audience", |s| s.audience = "ftp://lore.example.com".into());
    refused("audience", |s| s.audience = "https://".into());
    refused("audience", |s| s.audience = "lore.example.com".into());
    refused("audience", |s| s.audience = "https://lore.example.com/a b".into());
    refused("audience", |s| s.audience = "https://lore.example.com/\"".into());
    refused("audience", |s| s.audience = "https://lore.example.com/\\".into());
    refused("audience", |s| s.audience = "https://lore.example.com/\u{7f}".into());
    refused("audience", |s| s.audience.clear());
    let long = |len: usize| format!("https://h/{}", "a".repeat(len - "https://h/".len()));
    accepted(|s| s.audience = long(MAX_RESOURCE_AUDIENCE_BYTES));
    refused("audience", |s| s.audience = long(MAX_RESOURCE_AUDIENCE_BYTES + 1));
}

/// The URL parser reads `https:/h` and `https:h` as `https://h/`; neither is a web audience, so a
/// token issuer that keeps its clients' audiences outside the web ones would refuse every answer.
#[test]
fn the_audience_is_a_web_audience() {
    refused("audience", |s| s.audience = "https:/lore.example".into());
    refused("audience", |s| s.audience = "https:lore.example".into());
    refused("audience", |s| s.audience = "HTTP:lore.example".into());
    accepted(|s| s.audience = "HTTPS://lore.example".into());
    accepted(|s| s.audience = "Http://lore.example".into());
}

#[test]
fn a_web_audience_starts_with_http_or_https_in_any_case() {
    for web in ["http://x", "https://x", "HTTP://x", "HtTpS://lore.example", "https://"] {
        assert!(is_web_audience(web), "{web:?}");
    }
    let not_web = ["", "lore", "https:/x", "https:x", "http:", "ftp://x", " https://x", "httpx://x", "é://x"];
    for audience in not_web {
        assert!(!is_web_audience(audience), "{audience:?}");
    }
}

#[test]
fn the_resource_template_is_a_web_url_holding_the_placeholder_once() {
    refused("resource_template", |s| s.resource_template = "https://lore.example.com/repo".into());
    refused("resource_template", |s| s.resource_template = "https://h/{id}/{id}".into());
    refused("resource_template", |s| s.resource_template = "lore/{id}".into());
    refused("resource_template", |s| s.resource_template = "ftp://h/{id}".into());
    refused("resource_template", |s| s.resource_template = "https://h/{id} x".into());
    let long = |len: usize| format!("https://h/{}{{id}}", "a".repeat(len - "https://h/{id}".len()));
    accepted(|s| s.resource_template = long(MAX_RESOURCE_TEMPLATE_BYTES));
    refused("resource_template", |s| s.resource_template = long(MAX_RESOURCE_TEMPLATE_BYTES + 1));
    assert_eq!(MAX_RESOURCE_URL_BYTES, long(MAX_RESOURCE_TEMPLATE_BYTES).len() - 4 + MAX_RESOURCE_ID_BYTES);
}

/// Every id must make the template a URL that reads back as written: the id may not be part of
/// the authority, a percent escape or a fragment, and the template must already be in the
/// parser's form.
#[test]
fn the_resource_template_is_a_url_for_every_id() {
    for template in [
        "https://{id}.example/repo",
        "https://h{id}/repo",
        "https://h:{id}/repo",
        "https://u{id}@h/repo",
        "https://{id}",
        "https://h/repo/%{id}",
        "https://h/repo/%2{id}",
        "https://h/repo/{id}#top",
        "https://h/repo#{id}",
        "https://H/repo/{id}",
        "https://h:443/repo/{id}",
        "https://h/a/../{id}",
        "https://h/repo/{id}/.",
    ] {
        refused("resource_template", |s| s.resource_template = template.into());
    }
    for template in [
        "https://h/{id}",
        "http://h/{id}",
        "https://h:8443/repo/{id}",
        "https://h/repo/{id}/blob",
        "https://h/repo/x{id}.git",
        "https://h/repo/..{id}",
        "https://h/repo/%41/{id}",
        "https://h/repo?id={id}",
    ] {
        accepted(|s| s.resource_template = template.into());
    }
}

#[test]
fn the_resource_id_template_holds_the_placeholder_once() {
    refused("resource_id_template", |s| s.resource_id_template = "urc-".into());
    refused("resource_id_template", |s| s.resource_id_template = "{id}{id}".into());
    refused("resource_id_template", |s| s.resource_id_template = "urc {id}".into());
    refused("resource_id_template", |s| s.resource_id_template = "urc\"{id}".into());
    refused("resource_id_template", |s| s.resource_id_template.clear());
    accepted(|s| s.resource_id_template = "{id}".into());
    let long = |len: usize| format!("{}{{id}}", "u".repeat(len - "{id}".len()));
    accepted(|s| {
        s.resource_id_template = long(MAX_RESOURCE_ID_TEMPLATE_BYTES);
        s.actions = vec!["read".into()];
    });
    refused("resource_id_template", |s| s.resource_id_template = long(MAX_RESOURCE_ID_TEMPLATE_BYTES + 1));
}

#[test]
fn the_resource_wildcard_is_a_bounded_id_without_the_placeholder() {
    refused("resource_wildcard", |s| s.resource_wildcard.clear());
    refused("resource_wildcard", |s| s.resource_wildcard = "urc-{id}".into());
    refused("resource_wildcard", |s| s.resource_wildcard = "{id}".into());
    refused("resource_wildcard", |s| s.resource_wildcard = "urc *".into());
    refused("resource_wildcard", |s| s.resource_wildcard = "urc-\"".into());
    accepted(|s| s.resource_wildcard = "{id".into());
    accepted(|s| s.resource_wildcard = "*".repeat(MAX_RESOURCE_ID_BYTES));
    refused("resource_wildcard", |s| s.resource_wildcard = "*".repeat(MAX_RESOURCE_ID_BYTES + 1));
}

/// A wildcard that `resource_id_template` renders for a real id would be that resource's grant.
#[test]
fn the_resource_wildcard_is_no_rendered_id() {
    refused("resource_wildcard", |s| s.resource_wildcard = "urc-0".into());
    refused("resource_wildcard", |s| s.resource_wildcard = format!("urc-{}", "f".repeat(MAX_RESOURCE_ID_BYTES - 4)));
    refused("resource_wildcard", |s| {
        s.resource_id_template = "{id}".into();
        s.resource_wildcard = "f".repeat(MAX_RESOURCE_ID_BYTES);
    });
    refused("resource_wildcard", |s| {
        s.resource_id_template = "{id}-v".into();
        s.resource_wildcard = "0a-v".into();
    });
    accepted(|s| s.resource_wildcard = "urc-".into());
    accepted(|s| s.resource_wildcard = "urc-G".into());
    accepted(|s| s.resource_wildcard = "urc-F".into());
    accepted(|s| s.resource_wildcard = "urc-0*".into());
    accepted(|s| s.resource_wildcard = "0".into());
    accepted(|s| {
        s.resource_id_template = "{id}-v".into();
        s.resource_wildcard = "*-v".into();
    });
}

#[test]
fn actions_are_bounded_unique_names_holding_the_required_action() {
    let names = |n: usize| (0..n).map(|i| format!("a{i}")).collect::<Vec<_>>();
    accepted(|s| {
        s.actions = names(MAX_ACTIONS);
        s.required_action = "a0".into();
    });
    refused("actions", |s| s.actions.clear());
    refused("actions", |s| {
        s.actions = names(MAX_ACTIONS + 1);
        s.required_action = "a0".into();
    });
    refused("actions", |s| s.actions.push("read".into()));
    refused("actions", |s| s.actions.push("Read".into()));
    refused("actions", |s| s.actions.push(String::new()));
    refused("actions", |s| s.actions.push("a".repeat(crate::MAX_NAME_BYTES + 1)));
    refused("required_action", |s| s.required_action = "create-repo".into());
    refused("required_action", |s| s.required_action.clear());
}

/// The bound is the `serde_json` length of the grant with the longest id and every action: 13
/// names of 64 bytes and one of `last` bytes make it 975 + `last` bytes.
#[test]
fn the_longest_grant_is_bounded() {
    let with_last = |last: usize| {
        let mut server = lore();
        server.actions = (0..13).map(|i| format!("a{i:0>63}")).collect();
        server.actions.push("b".repeat(last));
        server.required_action = "b".repeat(last);
        let grant = ResourceGrant {
            resource_id: format!("urc-{}", "f".repeat(MAX_RESOURCE_ID_BYTES)),
            permission: server.actions.clone(),
        };
        (server, serde_json::to_string(&grant).unwrap().len())
    };
    let (at_cap, len) = with_last(49);
    assert_eq!(len, MAX_RESOURCE_GRANT_BYTES);
    at_cap.validate().unwrap();
    let (over, len) = with_last(50);
    assert_eq!(len, MAX_RESOURCE_GRANT_BYTES + 1);
    let err = over.validate().unwrap_err();
    assert_eq!(err.status, Status::Invalid);
    assert!(err.msg.starts_with("server: the longest grant is 1025 bytes"), "{err}");
}

/// The length of `value`'s `serde_json` form.
fn json(value: &impl serde::Serialize) -> usize {
    serde_json::to_vec(value).unwrap().len()
}

/// Every answer of a server `validate()` accepts is within the answer bound: each audience byte
/// the check admits is one JSON byte, an answer's grant is at most the longest grant (an id of at
/// most [`MAX_RESOURCE_ID_BYTES`] hex, a subset of `actions`), and the server at both caps answers
/// exactly the bound.
#[test]
fn every_valid_server_answers_within_the_answer_bound() {
    let mut admitted = 0;
    for c in (0u8..=127).map(char::from).chain(['\u{e9}', '\u{2028}']) {
        let mut server = lore();
        server.audience = format!("https://lore.example.com/a{c}");
        if server.validate().is_ok() {
            assert_eq!(json(&server.audience), server.audience.len() + 2, "{c:?} is escaped");
            admitted += 1;
        }
    }
    assert!(admitted > 0, "no audience byte was admitted");

    let mut server = lore();
    server.audience = format!("https://h/{}", "a".repeat(MAX_RESOURCE_AUDIENCE_BYTES - "https://h/".len()));
    server.actions = (0..13).map(|i| format!("a{i:0>63}")).collect();
    server.actions.push("b".repeat(49));
    server.required_action = "b".repeat(49);
    server.validate().unwrap();
    let grant = ResourceGrant {
        resource_id: format!("urc-{}", "f".repeat(MAX_RESOURCE_ID_BYTES)),
        permission: server.actions.clone(),
    };
    assert_eq!(json(&server.audience) + json(&grant), MAX_RESOURCE_ANSWER_JSON_BYTES);
}

#[test]
fn lores_longest_grant_fits() {
    let server = lore();
    let grant = ResourceGrant {
        resource_id: format!("urc-{}", "f".repeat(MAX_RESOURCE_ID_BYTES)),
        permission: server.actions.clone(),
    };
    assert_eq!(serde_json::to_string(&grant).unwrap().len(), 182);
}
