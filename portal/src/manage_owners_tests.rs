//! The Code owners panel of the Settings tab: the stored list, saving it, the refusals that keep what was typed, and
//! what the owners' rights mean for a rule.

use axum::http::StatusCode;
use serde_json::{json, Value};

use super::{body, fixture, location, Fixture, REPO};

const ELENA: &str = "Elena Ruiz#3307";
const DIEGO: &str = "Diego Ramos#5590";
const UNAVAILABLE: &str = "Code owners are unavailable right now. Try again later.";

async fn admin() -> Fixture {
    fixture(&["read", "admin"]).await
}

/// The panel of `page`, up to the next one, with `/` as typed.
fn panel(page: &str) -> String {
    let page = page.replace("&#x2f;", "/");
    let start = page
        .find(r#"<div class="panel-title">Code owners</div>"#)
        .unwrap_or_else(|| panic!("no panel: {page}"));
    let rest = &page[start..];
    rest[..rest.find("Required checks").unwrap_or(rest.len())].to_string()
}

/// The served stylesheet colours a refused field wherever it stands: these forms have no `.form` above them.
async fn assert_marked(f: &Fixture, panel: &str, name: &str) {
    let tag = input(panel, name);
    assert!(tag.contains(r#"class="input mono invalid""#), "{tag}");
    let css = body(f.get("/assets/bundle.css").await).await;
    let rule = ".input.invalid { border-color: var(--err); }";
    assert!(css.lines().any(|line| line == rule), "no rule colours {tag}");
}

/// The tag of the input named `name`.
fn input(panel: &str, name: &str) -> String {
    let at = panel
        .find(&format!(r#"name="{name}""#))
        .unwrap_or_else(|| panic!("no {name}: {panel}"));
    let start = panel[..at].rfind('<').unwrap();
    panel[start..at + panel[at..].find('>').unwrap()].to_string()
}

fn value(panel: &str, name: &str, value: &str) {
    let tag = input(panel, name);
    assert!(tag.contains(&format!(r#"value="{value}""#)), "{name}: {tag}");
}

impl Fixture {
    fn owners(&self, rules: &[(&str, &[(&str, bool)])], revision: i64) {
        let rules = rules
            .iter()
            .map(|(pattern, owners)| {
                let owners = owners.iter().map(|&(handle, may)| (handle.to_string(), may)).collect();
                (pattern.to_string(), owners)
            })
            .collect();
        self.gateway.state.lock().unwrap().reviews.owners = (rules, revision);
    }

    async fn save_owners(
        &self,
        rows: &[(&str, &str)],
        removed: &[usize],
        add: (&str, &str),
        revision: i64,
    ) -> axum::response::Response {
        let mut form = url::form_urlencoded::Serializer::new(String::new());
        form.append_pair("shown_revision", &revision.to_string());
        for (n, (pattern, owners)) in (1..).zip(rows) {
            form.append_pair(&format!("pattern-{n}"), pattern);
            form.append_pair(&format!("owners-{n}"), owners);
        }
        for n in removed {
            form.append_pair("remove", &n.to_string());
        }
        form.append_pair("add_pattern", add.0).append_pair("add_owners", add.1);
        let form = self.signed(&form.finish());
        self.post(&format!("/r/{REPO}/code-owners"), &form).await
    }

    fn owner_saves(&self) -> Vec<Value> {
        let path = format!("/review/repositories/{REPO}/path-owners");
        let calls = self.gateway.calls().into_iter().filter(|c| c.path == path);
        calls.map(|c| c.body).collect()
    }
}

#[tokio::test]
async fn an_empty_list_offers_a_first_rule_and_a_save_sends_it() {
    let f = admin().await;
    let empty = panel(&f.settings_page().await);
    assert!(empty.contains("No path has owners."), "{empty}");
    assert!(empty.contains(r#"<div class="panel-meta">0 of 50</div>"#), "{empty}");
    value(&empty, "shown_revision", "0");

    let add = ("Content/Maps/", "Elena Ruiz#3307, Diego Ramos#5590");
    let response = f.save_owners(&[], &[], add, 0).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), format!("/r/{REPO}/settings"));
    let sent = json!({ "rules": [{ "pattern": "Content/Maps/", "owners": [ELENA, DIEGO] }], "revision": 0 });
    assert_eq!(f.owner_saves(), [sent]);
}

#[tokio::test]
async fn a_stored_list_is_drawn_and_a_save_leaves_out_the_removed_rules() {
    let f = admin().await;
    f.owners(
        &[
            ("Content/Maps/", &[(ELENA, true)]),
            ("Source/**/*.cpp", &[(DIEGO, true)]),
        ],
        4,
    );
    let shown = panel(&f.settings_page().await);
    assert!(shown.contains(r#"<div class="panel-meta">2 of 50</div>"#), "{shown}");
    value(&shown, "pattern-1", "Content/Maps/");
    value(&shown, "owners-1", ELENA);
    value(&shown, "pattern-2", "Source/**/*.cpp");
    value(&shown, "shown_revision", "4");
    assert!(!shown.contains("This names one file"), "{shown}");
    assert!(!shown.contains("may no longer review"), "{shown}");

    let rows = [("Content/Maps/", ELENA), ("Source/**/*.cpp", DIEGO)];
    f.save_owners(&rows, &[1], ("", ""), 4).await;
    let sent = json!({ "rules": [{ "pattern": "Source/**/*.cpp", "owners": [DIEGO] }], "revision": 4 });
    assert_eq!(f.owner_saves(), [sent]);
}

#[tokio::test]
async fn a_pattern_without_a_wildcard_or_a_trailing_slash_is_said_to_name_one_file() {
    let f = admin().await;
    f.owners(&[("Content/Maps", &[(ELENA, true)]), ("Docs/*", &[(ELENA, true)])], 1);
    let shown = panel(&f.settings_page().await);
    assert!(
        input(&shown, "pattern-1").contains(r#"aria-describedby="co-f1""#),
        "{shown}"
    );
    assert!(!input(&shown, "pattern-2").contains("aria-describedby"), "{shown}");
    assert_eq!(shown.matches("This names one file.").count(), 1, "{shown}");
}

#[tokio::test]
async fn owners_without_the_right_are_named_and_a_save_keeps_them() {
    let f = admin().await;
    f.owners(
        &[
            ("Content/Maps/", &[(ELENA, true), (DIEGO, false)]),
            ("Config/", &[(DIEGO, false)]),
            ("Tools/", &[]),
        ],
        2,
    );
    let shown = panel(&f.settings_page().await);
    assert!(
        shown.contains(&format!(
            "{DIEGO} may no longer review this repository. Kept on the list;"
        )),
        "{shown}"
    );
    assert!(
        shown.contains("none of its owners may review this repository."),
        "{shown}"
    );
    assert!(shown.contains("no owner is left on it."), "{shown}");

    let rows = [
        ("Content/Maps/", "Elena Ruiz#3307, Diego Ramos#5590"),
        ("Config/", DIEGO),
        ("Tools/", ""),
    ];
    let response = f.save_owners(&rows, &[], ("", ""), 2).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let sent = f.owner_saves().pop().unwrap();
    assert_eq!(sent["rules"][1]["owners"], json!([DIEGO]));
    assert_eq!(sent["rules"][2], json!({ "pattern": "Tools/", "owners": [] }));
}

#[tokio::test]
async fn an_owner_whose_right_was_not_read_is_not_said_to_have_lost_it() {
    let f = admin().await;
    f.owners(
        &[
            ("Content/Maps/", &[(ELENA, false), (DIEGO, false)]),
            ("Config/", &[(DIEGO, false)]),
        ],
        2,
    );
    f.gateway.state.lock().unwrap().reviews.owners_unread = vec![DIEGO.to_string()];
    let shown = panel(&f.settings_page().await);
    let unread = format!("Whether {DIEGO} may review this repository could not be read right now.");
    assert_eq!(shown.matches(&unread).count(), 2, "{shown}");
    assert!(shown.contains(&format!("{ELENA} may no longer review")), "{shown}");
    assert!(!shown.contains(&format!("{DIEGO} may no longer review")), "{shown}");
    assert!(!shown.contains("Nobody can meet this rule"), "{shown}");
}

#[tokio::test]
async fn a_conflict_keeps_what_was_typed_shows_the_stored_list_and_a_second_save_replaces_it() {
    let f = admin().await;
    f.owners(&[("Content/Maps/", &[(ELENA, true)]), ("Source/", &[(DIEGO, true)])], 3);
    let typed = [("Content/Maps/", ELENA), ("Docs/", "Priya Shah#7712")];
    let response = f.save_owners(&typed, &[1], ("Art/", DIEGO), 2).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let shown = panel(&body(response).await);
    assert!(
        shown.contains("Someone changed the code owners since you opened this page."),
        "{shown}"
    );
    assert!(shown.contains("compare them with the stored list"), "{shown}");
    value(&shown, "pattern-2", "Docs/");
    value(&shown, "add_pattern", "Art/");
    value(&shown, "add_owners", DIEGO);
    value(&shown, "shown_revision", "3");
    assert!(
        shown.contains(r#"value="1" aria-label="Remove rule 1" checked"#),
        "{shown}"
    );
    let stored = format!(
        r#"Stored now: <span class="mono">Content/Maps/</span> {ELENA}; <span class="mono">Source/</span> {DIEGO}"#
    );
    assert!(shown.contains(&stored), "{shown}");

    let response = f.save_owners(&typed, &[1], ("Art/", DIEGO), 3).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn a_refused_pattern_is_said_at_its_rule_as_the_form_numbers_it() {
    let f = admin().await;
    let why = "a backslash; paths are /-separated";
    // The second rule sent is the third of the form: the first one is removed.
    f.gateway.state.lock().unwrap().reviews.owners_refusal =
        Some((StatusCode::BAD_REQUEST, "rule 2: a backslash; paths are /-separated"));
    let rows = [("Old/", ELENA), ("Docs/", ELENA), ("Content\\Audio\\", ELENA)];
    let response = f.save_owners(&rows, &[1], ("", ""), 0).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let shown = panel(&body(response).await);
    assert!(shown.contains(&format!("Rule 3: {why}.")), "{shown}");
    assert_marked(&f, &shown, "pattern-3").await;
    assert!(
        input(&shown, "pattern-3").contains(r#"aria-describedby="co-e3""#),
        "{shown}"
    );
    assert!(shown.contains(r#"id="co-e3""#), "{shown}");
    assert!(!input(&shown, "pattern-2").contains("invalid"), "{shown}");
    value(&shown, "pattern-3", "Content\\Audio\\");

    // The add row is the rule after the last one.
    let response = f.save_owners(&rows[1..2], &[], ("Bad\\", ELENA), 0).await;
    let shown = panel(&body(response).await);
    assert_marked(&f, &shown, "add_pattern").await;
    assert!(shown.contains(&format!("Rule 2: {why}.")), "{shown}");
    assert!(!input(&shown, "pattern-1").contains("invalid"), "{shown}");
}

#[tokio::test]
async fn a_refused_owner_is_named_in_the_banner_and_marked() {
    for (reason, banner) in [
        (
            "rule 1: no user with the handle Elena Ruiz#3308",
            r#"No account has the handle <span class="mono">Elena Ruiz#3308</span>. Nothing was saved."#,
        ),
        (
            "rule 1: Tomasz Nowak#2048 may not review this repository",
            r#"<span class="mono">Tomasz Nowak#2048</span> may not review this repository, so cannot be added as an owner."#,
        ),
        ("rule 1: a rule needs an owner", "Rule 1: a rule needs an owner."),
        (
            "at most 50 different owners in one list",
            "The code owners are refused: at most 50 different owners in one list. Nothing was saved.",
        ),
    ] {
        let f = admin().await;
        f.gateway.state.lock().unwrap().reviews.owners_refusal = Some((StatusCode::BAD_REQUEST, reason));
        let response = f.save_owners(&[], &[], ("Docs/", "Elena Ruiz#3308"), 0).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let shown = panel(&body(response).await);
        assert!(shown.contains(banner), "{reason}: {shown}");
        value(&shown, "add_pattern", "Docs/");
        value(&shown, "add_owners", "Elena Ruiz#3308");
        let marked = input(&shown, "add_owners").contains("invalid");
        assert_eq!(marked, reason.starts_with("rule "), "{reason}: {shown}");
        if marked {
            assert_marked(&f, &shown, "add_owners").await;
        }
        assert!(!input(&shown, "add_pattern").contains("invalid"), "{shown}");
    }
}

#[tokio::test]
async fn a_refused_owner_of_a_stored_rule_is_marked_and_tied_to_its_error() {
    let f = admin().await;
    f.gateway.state.lock().unwrap().reviews.owners_refusal =
        Some((StatusCode::BAD_REQUEST, "rule 1: a rule needs an owner"));
    let response = f.save_owners(&[("Docs/", "")], &[], ("", ""), 0).await;
    let shown = panel(&body(response).await);
    assert_marked(&f, &shown, "owners-1").await;
    assert!(input(&shown, "owners-1").contains(r#"co-e1""#), "{shown}");
    assert!(shown.contains(r#"id="co-e1""#), "{shown}");
}

#[tokio::test]
async fn a_forbidden_or_unavailable_save_keeps_the_entries() {
    for (status, banner) in [
        (
            StatusCode::FORBIDDEN,
            "Only a lore admin or owner may change the code owners.",
        ),
        (StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE),
    ] {
        let f = admin().await;
        f.gateway.state.lock().unwrap().reviews.owners_refusal = Some((status, "refused"));
        let response = f.save_owners(&[("Docs/", ELENA)], &[], ("", ""), 0).await;
        assert_eq!(response.status(), status);
        let shown = panel(&body(response).await);
        assert!(shown.contains(banner), "{shown}");
        value(&shown, "pattern-1", "Docs/");
    }
}

#[tokio::test]
async fn rules_that_cannot_be_read_draw_no_form() {
    let f = admin().await;
    f.owners(&[("Docs/", &[(ELENA, true)])], 1);
    f.gateway.state.lock().unwrap().review_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    let shown = panel(&f.settings_page().await);
    assert!(shown.contains(UNAVAILABLE), "{shown}");
    assert!(!shown.contains("<form"), "{shown}");
    assert!(!shown.contains("No path has owners."), "{shown}");
}

#[tokio::test]
async fn a_gateway_without_code_owners_draws_no_panel() {
    let f = admin().await;
    f.gateway.state.lock().unwrap().reviews.without_owners = true;
    let page = f.settings_page().await;
    assert!(!page.contains("Code owners"), "{page}");
    assert!(page.contains("Merge rules"), "{page}");
}

#[tokio::test]
async fn hostile_patterns_and_handles_are_escaped() {
    let f = admin().await;
    let hostile = r#""><script>x()</script>"#;
    f.owners(&[(hostile, &[(hostile, false), (ELENA, true)])], 1);
    let page = f.settings_page().await;
    assert!(!page.contains("<script>x()"), "{page}");
    assert!(panel(&page).contains("&lt;script&gt;x()"), "{page}");

    let response = f.save_owners(&[(hostile, hostile)], &[], (hostile, hostile), 0).await;
    let page = body(response).await;
    assert!(!page.contains("<script>x()"), "{page}");
    assert!(panel(&page).contains("Stored now:"), "{page}");

    f.gateway.state.lock().unwrap().reviews.owners_refusal = Some((
        StatusCode::BAD_REQUEST,
        "rule 1: no user with the handle <script>x()</script>",
    ));
    let page = body(f.save_owners(&[("a/", hostile)], &[], ("", ""), 1).await).await;
    assert!(!page.contains("<script>x()"), "{page}");
}

#[tokio::test]
async fn a_post_without_the_csrf_token_or_the_pages_fields_writes_nothing() {
    let f = admin().await;
    let path = format!("/r/{REPO}/code-owners");
    let response = f.post(&path, "shown_revision=0&add_pattern=a/&add_owners=b").await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(f.gateway.calls().is_empty());

    for form in ["add_pattern=a/&add_owners=b", "shown_revision=0&pattern-1=a/"] {
        let response = f.post(&path, &f.signed(form)).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{form}");
    }
    assert!(f.owner_saves().is_empty());
}
