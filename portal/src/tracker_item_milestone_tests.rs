//! The Milestone column and chip of the Items list, and the Milestone field, picker and history line of the issue page.
//! The helpers are the milestone page tests'.

use axum::http::StatusCode;
use serde_json::json;

use super::{body, escaped, fixture, item_on, location, milestone, project, read_only, Fixture, REPO_ID};

fn encoded(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

/// An item of ASH on no milestone; returns its key.
fn item_off(f: &Fixture, title: &str) -> String {
    let mut state = f.gateway.state.lock().unwrap();
    let made = state.tracker.add_item("ASH", title, "task", "open");
    made["key"].as_str().unwrap().to_string()
}

/// The version of the stored item.
fn version_of(f: &Fixture, key: &str) -> i64 {
    let state = f.gateway.state.lock().unwrap();
    state.tracker.items.iter().find(|i| i["key"] == key).unwrap()["version"]
        .as_i64()
        .unwrap()
}

/// The id of the milestone the stored item is on.
fn milestone_of(f: &Fixture, key: &str) -> Option<String> {
    let state = f.gateway.state.lock().unwrap();
    state
        .tracker
        .milestone_of(key)
        .map(|m| m["id"].as_str().unwrap().to_string())
}

fn issues() -> String {
    format!("/r/{REPO_ID}/issues")
}

fn issue(n: &str) -> String {
    format!("/r/{REPO_ID}/issues/{n}")
}

/// The cells of the row of item `key` on the Items list, the key cell first.
fn cells(page: &str, key: &str) -> Vec<String> {
    let from = page
        .find(&format!(">{key}</a>"))
        .unwrap_or_else(|| panic!("no row for {key}: {page}"));
    let start = page[..from].rfind("<tr>").unwrap();
    let end = from + page[from..].find("</tr>").unwrap();
    page[start..end].split("<td").skip(1).map(str::to_string).collect()
}

#[tokio::test]
async fn the_items_list_has_a_milestone_column_after_state_that_links_or_shows_a_dash() {
    let f = fixture(true, true).await;
    project(&f, true);
    let launch = milestone(&f, "Launch", "", false);
    let on = item_on(&f, "On it", "open", &launch);
    let off = item_off(&f, "Loose");
    let link = format!(
        r#"<a href="{}">Launch</a>"#,
        escaped(&format!("/r/{REPO_ID}/roadmap/{launch}"))
    );

    // The signed-out list draws the same column: the mockup's signed-out Issues page has none, the signed-in one does.
    for page in [
        body(f.get(&issues()).await).await,
        body(f.get_anon(&issues()).await).await,
    ] {
        assert!(
            page.contains("<th>State</th><th>Milestone</th><th>Owner</th>"),
            "{page}"
        );
        let on_row = cells(&page, &on);
        assert!(on_row[7].contains(&link), "{on_row:?}");
        let off_row = cells(&page, &off);
        assert!(off_row[7].contains(r#"<span class="dim">—</span>"#), "{off_row:?}");
        assert!(!off_row[7].contains("<a "), "{off_row:?}");
    }
    let fields = f
        .tracker_calls()
        .into_iter()
        .filter(|c| c.path.ends_with("/items/list"))
        .map(|c| c.body.to_string())
        .collect::<Vec<_>>();
    assert!(fields.iter().all(|b| b.contains(r#""milestone""#)), "{fields:?}");
}

#[tokio::test]
async fn the_milestone_chip_lists_open_then_closed_milestones_quotes_spaces_and_offers_no_milestone() {
    let f = fixture(true, true).await;
    project(&f, true);
    let alpha = milestone(&f, "Ashfall Alpha", "2027-01-31", false);
    milestone(&f, "Tools", "", false);
    milestone(&f, "Vertical slice", "", true);
    item_on(&f, "On alpha", "open", &alpha);
    item_off(&f, "Loose");

    let page = body(f.get(&format!("{}?q=", issues())).await).await;
    assert!(page.contains(">milestone</button>"), "{page}");
    let item = |href: String, rest: &str| format!(r#"<a class="menu-item" role="menuitem" href="{href}">{rest}</a>"#);
    let href = |q: &str| escaped(&format!("{}?q={}", issues(), encoded(q)));
    assert!(
        page.contains(&item(href(r#"milestone:"Ashfall Alpha""#), "Ashfall Alpha")),
        "a title with a space is quoted: {page}"
    );
    assert!(page.contains(&item(href("milestone:Tools"), "Tools")), "{page}");
    assert!(
        page.contains(&item(
            href(r#"milestone:"Vertical slice""#),
            r#"Vertical slice <span class="dim small">closed</span>"#
        )),
        "a closed milestone is offered and marked: {page}"
    );
    assert!(
        page.contains(&format!(
            r#"<a class="menu-item mono" role="menuitem" href="{}">no:milestone</a>"#,
            href("no:milestone")
        )),
        "{page}"
    );
    let at = |label: &str| page.find(&format!(">{label}")).unwrap();
    assert!(
        at("Ashfall Alpha") < at("Tools") && at("Tools") < at("Vertical slice"),
        "open first: {page}"
    );

    // Selected, the chip names the title and clears only its own filter, whatever else the box holds.
    let q = r#"state:open milestone:"Ashfall Alpha" type:task"#;
    let page = body(f.get(&format!("{}?q={}", issues(), encoded(q))).await).await;
    assert!(page.contains("milestone: <b>Ashfall Alpha</b>"), "{page}");
    assert!(
        page.contains(&format!(
            r#"<a class="filter-chip" href="{}" aria-label="Clear milestone filter">"#,
            href("state:open type:task")
        )),
        "{page}"
    );
    assert!(page.contains("On alpha") && !page.contains("Loose"), "{page}");

    // `no:milestone` is the chip's active state too: it clears itself and offers no `milestone:X` beside it.
    let q = "state:open no:milestone";
    let page = body(f.get(&format!("{}?q={}", issues(), encoded(q))).await).await;
    assert!(page.contains("milestone: <b>none</b>"), "{page}");
    assert!(
        page.contains(&format!(
            r#"<a class="filter-chip" href="{}" aria-label="Clear milestone filter">"#,
            href("state:open")
        )),
        "{page}"
    );
    assert!(
        !page.contains(&item(href("state:open no:milestone milestone:Tools"), "Tools")),
        "{page}"
    );
    assert!(!page.contains(">no:milestone</a>"), "{page}");
    assert!(page.contains("Loose") && !page.contains("On alpha"), "{page}");
}

#[tokio::test]
async fn an_unknown_milestone_in_the_filter_is_the_modules_refusal_with_the_query_kept() {
    let f = fixture(true, true).await;
    project(&f, true);
    milestone(&f, "Ashfall Alpha", "", false);
    let response = f
        .get(&format!("{}?q={}", issues(), encoded(r#"milestone:"Ashfal Alpha""#)))
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let page = body(response).await;
    assert!(
        page.contains("milestone: no milestone of that title in the project"),
        "{page}"
    );
}

#[tokio::test]
async fn the_issue_page_shows_a_reader_the_milestone_with_its_due_date_and_a_dash_without_one() {
    let f = fixture(true, true).await;
    project(&f, true);
    let alpha = milestone(&f, "Ashfall Alpha", "2027-01-31", false);
    let nodue = milestone(&f, "Tools", "", false);
    item_on(&f, "On alpha", "open", &alpha);
    item_on(&f, "On tools", "open", &nodue);
    item_off(&f, "Loose");
    read_only(&f);

    let page = body(f.get(&issue("1")).await).await;
    assert!(
        page.contains(&format!(
            r#"<a href="{}">Ashfall Alpha</a> <span class="dim small">due 2027-01-31</span>"#,
            escaped(&format!("/r/{REPO_ID}/roadmap/{alpha}"))
        )),
        "{page}"
    );
    assert!(!page.contains("Set milestone"), "a reader has no picker: {page}");
    let page = body(f.get_anon(&issue("2")).await).await;
    assert!(
        page.contains(&format!(
            r#"<a href="{}">Tools</a></td>"#,
            escaped(&format!("/r/{REPO_ID}/roadmap/{nodue}"))
        )),
        "{page}"
    );
    let page = body(f.get(&issue("3")).await).await;
    assert!(
        page.contains(r#"Milestone</th><td><span class="dim">—</span></td>"#),
        "{page}"
    );
}

#[tokio::test]
async fn the_writer_picker_offers_the_open_milestones_and_none_and_posts_the_version() {
    let f = fixture(true, true).await;
    project(&f, true);
    let alpha = milestone(&f, "Ashfall Alpha", "2027-01-31", false);
    let tools = milestone(&f, "Tools", "", false);
    let old = milestone(&f, "Vertical slice", "", true);
    let key = item_on(&f, "On alpha", "open", &alpha);
    let version = version_of(&f, &key);

    let page = body(f.get(&issue("1")).await).await;
    assert!(page.contains(r#"<details class="pop-anchor""#), "{page}");
    assert!(
        page.contains(r#"aria-haspopup="menu">Ashfall Alpha ▾</summary>"#),
        "{page}"
    );
    assert!(
        page.contains(&format!(
            r#"<form method="post" action="{}">"#,
            escaped(&format!("{}/milestone", issue("1")))
        )),
        "{page}"
    );
    assert!(
        page.contains(&format!(r#"name="expected_version" value="{version}""#)),
        "{page}"
    );
    let button = |id: &str| format!(r#"type="submit" name="milestone" value="{id}""#);
    assert!(
        page.contains(&button(&alpha)) && page.contains(&button(&tools)),
        "{page}"
    );
    assert!(
        !page.contains(&button(&old)) && !page.contains("Vertical slice"),
        "closed ones are not offered: {page}"
    );
    assert!(
        page.contains(&button("")) && page.contains("No milestone</button>"),
        "{page}"
    );
    assert!(
        page.contains(&format!(
            r#"aria-checked="true" type="submit" name="milestone" value="{alpha}""#
        )),
        "{page}"
    );
    assert!(
        page.contains(r#"<span class="dim small">due 2027-01-31</span>"#),
        "{page}"
    );
    assert!(page.contains(r#"<span class="dim small">no due date</span>"#), "{page}");
    assert!(page.contains("Closed milestones are not offered"), "{page}");

    // On none, the button says so and the none entry is the checked one.
    let loose = item_off(&f, "Loose");
    assert_eq!(loose, "ASH-2");
    let page = body(f.get(&issue("2")).await).await;
    assert!(page.contains("No milestone ▾</summary>"), "{page}");
    assert!(
        page.contains(r#"aria-checked="true" type="submit" name="milestone" value="""#),
        "{page}"
    );
}

#[tokio::test]
async fn picking_a_milestone_puts_the_item_on_it_and_none_takes_it_off_and_the_history_links_it() {
    let f = fixture(true, true).await;
    project(&f, true);
    let alpha = milestone(&f, "Ashfall Alpha", "", false);
    let tools = milestone(&f, "Tools", "", false);
    let key = item_off(&f, "Loose");
    let path = format!("{}/milestone", issue("1"));

    let version = version_of(&f, &key);
    let response = f
        .post(&path, &format!("expected_version={version}&milestone={alpha}"))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), issue("1"));
    assert_eq!(milestone_of(&f, &key), Some(alpha.clone()));
    let sent = f
        .tracker_calls()
        .into_iter()
        .filter(|c| c.path == "/tracker/items/ASH-1/milestone")
        .map(|c| c.body)
        .collect::<Vec<_>>();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0]["milestone"], json!(alpha));
    assert_eq!(sent[0]["expected_version"], json!(version));

    let version = version_of(&f, &key);
    let response = f
        .post(&path, &format!("expected_version={version}&milestone={tools}"))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let page = body(f.get(&issue("1")).await).await;
    let tools_page = escaped(&format!("/r/{REPO_ID}/roadmap/{tools}"));
    let alpha_page = escaped(&format!("/r/{REPO_ID}/roadmap/{alpha}"));
    assert!(
        page.contains(&format!(
            r#"set milestone to <a href="{alpha_page}">Ashfall Alpha</a> ·"#
        )),
        "the first move is a set: {page}"
    );
    assert!(
        page.contains(&format!(
            r#"changed milestone from Ashfall Alpha to <a href="{tools_page}">Tools</a> ·"#
        )),
        "the new milestone links, the old one is text: {page}"
    );

    let version = version_of(&f, &key);
    let response = f.post(&path, &format!("expected_version={version}&milestone=")).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(milestone_of(&f, &key), None);
    let page = body(f.get(&issue("1")).await).await;
    assert!(page.contains("cleared milestone (was Tools) ·"), "{page}");
}

#[tokio::test]
async fn a_stale_version_a_closed_milestone_a_reader_and_a_missing_token_are_refused_with_the_items_banners() {
    let f = fixture(true, true).await;
    project(&f, true);
    let alpha = milestone(&f, "Ashfall Alpha", "", false);
    let old = milestone(&f, "Vertical slice", "", true);
    let key = item_off(&f, "Loose");
    let path = format!("{}/milestone", issue("1"));
    let version = version_of(&f, &key);

    let response = f
        .post(&path, &format!("expected_version={}&milestone={alpha}", version + 1))
        .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let page = body(response).await;
    assert!(page.contains("item version changed; reload and try again"), "{page}");

    let response = f
        .post(&path, &format!("expected_version={version}&milestone={old}"))
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let page = body(response).await;
    assert!(page.contains("milestone: the milestone is closed"), "{page}");
    assert_eq!(milestone_of(&f, &key), None);

    let calls = f.tracker_calls().len();
    let response = f
        .post_raw(&path, &format!("expected_version={version}&milestone={alpha}"))
        .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(f.tracker_calls().len(), calls, "a missing token reaches no op");

    read_only(&f);
    let response = f
        .post(&path, &format!("expected_version={version}&milestone={alpha}"))
        .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(milestone_of(&f, &key), None);
}
