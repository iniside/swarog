use crate::{
    resource_templates_overlap, ResourceServer, MAX_RESOURCE_ID_BYTES, MAX_RESOURCE_ID_TEMPLATE_BYTES,
    MAX_RESOURCE_SERVER_URL_BYTES, SWAROG_AUDIENCE,
};
use opsapi::Status;

fn lore() -> ResourceServer {
    ResourceServer {
        owner: "lore".into(),
        audience: "https://lore.example.com".into(),
        resource_template: "https://lore.example.com/repo/{id}".into(),
        resource_id_template: "urc-{id}".into(),
        kind: "lore".into(),
        required_action: "read".into(),
        actions: vec!["read".into(), "write".into()],
    }
}

/// `edit` applied to a valid declaration must be Invalid, naming `field`.
fn refused(field: &str, edit: impl FnOnce(&mut ResourceServer)) {
    let mut server = lore();
    edit(&mut server);
    let err = server.validate().expect_err(field);
    assert_eq!(err.status, Status::Invalid, "{field}: {err}");
    assert!(err.msg.contains(field), "{field}: {err}");
}

#[test]
fn a_lore_declaration_is_valid() {
    lore().validate().unwrap();
}

#[test]
fn each_name_is_bounded_and_printable() {
    let max = authzapi::MAX_NAME_BYTES;
    let mut at_cap = lore();
    at_cap.owner = "o".repeat(max);
    at_cap.kind = "k".repeat(max);
    at_cap.required_action = "a".repeat(max);
    at_cap.actions = vec!["a".repeat(max)];
    at_cap.validate().unwrap();

    refused("owner", |s| s.owner.clear());
    refused("owner", |s| s.owner = "o".repeat(max + 1));
    refused("owner", |s| s.owner = "lo re".into());
    refused("kind", |s| s.kind.clear());
    refused("kind", |s| s.kind = "k".repeat(max + 1));
    refused("actions", |s| s.actions.push(String::new()));
    refused("actions", |s| s.actions.push("a".repeat(max + 1)));
    refused("actions", |s| s.actions.push("ré".into()));
}

#[test]
fn the_audience_is_a_web_url_with_a_host_never_the_swarog_audience() {
    refused("audience", |s| s.audience = SWAROG_AUDIENCE.into());
    refused("audience", |s| s.audience = "ftp://lore.example.com".into());
    refused("audience", |s| s.audience = "https://".into());
    refused("audience", |s| s.audience = "lore.example.com".into());
    refused("audience", |s| s.audience = "https://lore.example.com/a b".into());
    refused("audience", |s| s.audience.clear());
    let long = |len: usize| format!("https://h/{}", "a".repeat(len - "https://h/".len()));
    let mut at_cap = lore();
    at_cap.audience = long(MAX_RESOURCE_SERVER_URL_BYTES);
    at_cap.validate().unwrap();
    refused("audience", |s| s.audience = long(MAX_RESOURCE_SERVER_URL_BYTES + 1));
}

#[test]
fn the_resource_template_is_a_web_url_holding_the_placeholder_once() {
    refused("resource_template", |s| s.resource_template = "https://lore.example.com/repo".into());
    refused("resource_template", |s| s.resource_template = "https://h/{id}/{id}".into());
    refused("resource_template", |s| s.resource_template = "lore/{id}".into());
    refused("resource_template", |s| s.resource_template = "ftp://h/{id}".into());
    let long = |len: usize| format!("https://h/{}{{id}}", "a".repeat(len - "https://h/{id}".len()));
    let mut at_cap = lore();
    at_cap.resource_template = long(MAX_RESOURCE_SERVER_URL_BYTES);
    at_cap.validate().unwrap();
    refused("resource_template", |s| s.resource_template = long(MAX_RESOURCE_SERVER_URL_BYTES + 1));
}

#[test]
fn the_resource_id_template_holds_the_placeholder_once() {
    refused("resource_id_template", |s| s.resource_id_template = "urc-".into());
    refused("resource_id_template", |s| s.resource_id_template = "{id}{id}".into());
    refused("resource_id_template", |s| s.resource_id_template = "urc {id}".into());
    let long = |len: usize| format!("{}{{id}}", "u".repeat(len - "{id}".len()));
    let mut at_cap = lore();
    at_cap.resource_id_template = long(MAX_RESOURCE_ID_TEMPLATE_BYTES);
    at_cap.validate().unwrap();
    refused("resource_id_template", |s| s.resource_id_template = long(MAX_RESOURCE_ID_TEMPLATE_BYTES + 1));
}

#[test]
fn actions_are_bounded_and_unique_and_hold_the_required_action() {
    let names = |n: usize| (0..n).map(|i| format!("a{i}")).collect::<Vec<_>>();
    let mut at_cap = lore();
    at_cap.actions = names(authzapi::MAX_ACTIONS);
    at_cap.required_action = "a0".into();
    at_cap.validate().unwrap();

    refused("actions", |s| s.actions.clear());
    refused("actions", |s| {
        s.actions = names(authzapi::MAX_ACTIONS + 1);
        s.required_action = "a0".into();
    });
    refused("actions", |s| s.actions.push("read".into()));
    refused("required_action", |s| s.required_action = "owner".into());
    refused("required_action", |s| s.required_action.clear());
}

fn overlap(a: &str, b: &str) -> bool {
    let ab = resource_templates_overlap(a, b).unwrap();
    assert_eq!(ab, resource_templates_overlap(b, a).unwrap(), "{a} vs {b} is symmetric");
    ab
}

#[test]
fn templates_overlap_exactly_when_their_resources_meet() {
    assert!(overlap("https://h/{id}a", "https://h/{id}"), "https://h/0a is both");
    assert!(overlap("https://h/a{id}", "https://h/{id}b"), "https://h/ab is both");
    assert!(!overlap("https://h/{id}", "https://h/x{id}"), "x is no id digit");
    assert!(overlap("https://h/{id}", "https://h/{id}"));
    assert!(!overlap("https://h/{id}", "https://g/{id}"));
    assert!(!overlap("https://h/{id}/x", "https://h/{id}/y"));
    assert!(!overlap("https://h/{id}/", "https://h/{id}"), "/ is no id digit");
}

#[test]
fn template_overlap_respects_the_id_length_bound() {
    let digits = |n: usize| "0".repeat(n);
    let longest = format!("https://h/{}{{id}}", digits(MAX_RESOURCE_ID_BYTES - 1));
    assert!(overlap("https://h/{id}", &longest), "an id of MAX_RESOURCE_ID_BYTES zeros is both");
    let beyond = format!("https://h/{}{{id}}", digits(MAX_RESOURCE_ID_BYTES));
    assert!(!overlap("https://h/{id}", &beyond), "the second needs more digits than an id holds");
}

#[test]
fn a_template_without_one_placeholder_is_invalid_to_compare() {
    for bad in ["https://h/", "https://h/{id}{id}"] {
        let err = resource_templates_overlap(bad, "https://h/{id}").expect_err(bad);
        assert_eq!(err.status, Status::Invalid);
        let err = resource_templates_overlap("https://h/{id}", bad).expect_err(bad);
        assert_eq!(err.status, Status::Invalid);
    }
}
