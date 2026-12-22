//! The item list's column chooser, Plan column and saved views bar.

use super::*;

const VIEW: &str = "7b1f3c2a-5d84-4e19-9a6b-0c2d8e4f1a53";
const OTHER: &str = "c4a9e017-2f6d-4b83-8d5e-61b7a0f9c248";

fn headers(page: &str) -> Vec<String> {
    let head = page
        .split("<thead><tr>")
        .nth(1)
        .unwrap_or_else(|| panic!("no table: {page}"));
    let head = head.split("</tr>").next().unwrap();
    head.split("</th>")
        .filter_map(|cell| cell.split("<th>").nth(1))
        .map(str::to_string)
        .collect()
}

fn fields_sent(f: &Fixture) -> Vec<String> {
    let calls = f.tracker_calls();
    let call = calls.iter().rev().find(|c| c.path.ends_with("/items/list")).unwrap();
    let mut fields: Vec<String> = serde_json::from_value(call.body["fields"].clone()).unwrap();
    fields.sort();
    fields
}

fn plain(page: &str) -> String {
    page.replace("&#x2f;", "/").replace("&amp;", "&")
}

/// The `href` of the link whose text is `label`.
fn href_of(page: &str, label: &str) -> String {
    let page = plain(page);
    let end = [format!(">{label}</a>"), format!("><b>{label}</b></a>")]
        .iter()
        .find_map(|marker| page.find(marker.as_str()))
        .unwrap_or_else(|| panic!("no link {label}: {page}"));
    let href = page[..end].rsplit(r#"href=""#).next().unwrap();
    href.split('"').next().unwrap().to_string()
}

fn params(href: &str) -> Vec<(String, String)> {
    let url = url::Url::parse(&format!("http://portal{href}")).unwrap();
    url.query_pairs().into_owned().collect()
}

fn param(href: &str, key: &str) -> Option<String> {
    params(href).into_iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

/// A stored view of ASH; `owner` empty is a shared one.
fn seed_view(f: &Fixture, id: &str, name: &str, owner: &str, query: &str, columns: &[&str]) {
    let mut state = f.gateway.state.lock().unwrap();
    let project = state.tracker.projects[0]["id"].clone();
    state.tracker.views.push(json!({
        "id": id, "project": project, "owner": owner, "created_by": USER_ID, "name": name, "query": query,
        "columns": columns, "version": 1, "created_at": "2026-12-01T00:00:00Z", "updated_at": "2026-12-01T00:00:00Z",
    }));
}

fn read_only(f: &Fixture) {
    f.gateway.state.lock().unwrap().tracker.projects[0]["actions"] = json!(["read"]);
}

fn stored(f: &Fixture) -> Vec<serde_json::Value> {
    f.gateway.state.lock().unwrap().tracker.views.clone()
}

async fn seeded() -> Fixture {
    let f = fixture(false, false).await;
    seed_filters(&f);
    f
}

const DEFAULT_HEADERS: [&str; 11] = [
    "Key",
    "Title",
    "Type",
    "Priority",
    "Flags",
    "Area",
    "State",
    "Milestone",
    "Owner",
    "Delegate",
    "Updated",
];

#[tokio::test]
async fn columns_are_the_default_set_without_cols_and_the_chosen_ones_with_it() {
    let f = seeded().await;
    let page = body(f.get_anon("/t/ASH").await).await;
    assert_eq!(headers(&page), DEFAULT_HEADERS);
    assert!(!fields_sent(&f).contains(&"plan".to_string()));

    let page = body(f.get_anon("/t/ASH?cols=state,body,bogus,plan").await).await;
    assert_eq!(headers(&page), ["Key", "Title", "State", "Plan"]);
    assert_eq!(fields_sent(&f), ["claimed_for", "owner", "plan", "state", "title"]);

    // The chooser form's shape: an empty `cols` and one per box, beside `q`.
    let page = body(
        f.get_anon("/t/ASH?q=&cols=&cols=updated_at&cols=type&cols=item_type")
            .await,
    )
    .await;
    assert_eq!(headers(&page), ["Key", "Title", "Type", "Updated"]);
    assert_eq!(query_sent(&f), "");
    assert!(lists(&page, "ASH-2"), "{page}");

    let page = body(f.get_anon("/t/ASH?cols=").await).await;
    assert_eq!(headers(&page), ["Key", "Title"]);
    assert_eq!(fields_sent(&f), ["claimed_for", "owner", "state", "title"]);
}

#[tokio::test]
async fn cols_survives_next_chips_the_filter_form_and_the_default_columns_link() {
    let f = fixture(false, false).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", true);
        for _ in 0..=DEFAULT_PAGE_LIMIT {
            state.tracker.add_item("ASH", "Item", "task", "open");
        }
    }
    let page = body(f.get_anon("/t/ASH?q=&cols=state,plan").await).await;
    let next = pager_href(&page, "Next");
    assert_eq!(param(&next, "cols").as_deref(), Some("state,plan"), "{next}");
    assert_eq!(
        headers(&body(f.get_anon(&next).await).await),
        ["Key", "Title", "State", "Plan"]
    );
    assert_eq!(param(&href_of(&page, "open"), "cols").as_deref(), Some("state,plan"));
    let page = plain(&page);
    assert!(
        page.contains(r#"<input type="hidden" name="cols" value="state,plan">"#),
        "{page}"
    );
    assert!(
        page.contains(r#"<input type="checkbox" name="cols" value="plan" checked> Plan"#),
        "{page}"
    );
    assert!(
        page.contains(r#"<input type="checkbox" name="cols" value="owner"> Owner"#),
        "{page}"
    );
    assert_eq!(href_of(&page, "Default columns"), "/t/ASH?q=");
}

#[tokio::test]
async fn plan_cell_links_the_plans_docs_page_under_the_lists_base() {
    let f = fixture(true, true).await;
    seed_filters(&f);
    f.gateway.state.lock().unwrap().tracker.projects[0]["repository"] = json!(REPO_ID);
    let under_project = plain(&body(f.get_anon("/t/ASH?cols=plan").await).await);
    assert!(
        under_project.contains(r#"<a href="/t/ASH/docs/fog-plan" title="fog-plan">Fog plan</a>"#),
        "{under_project}"
    );
    assert!(
        under_project.contains(r#"<span class="dim">—</span>"#),
        "{under_project}"
    );
    let under_repo = plain(&body(f.get(&format!("/r/{REPO_ID}/issues?cols=plan")).await).await);
    let link = format!(r#"<a href="/r/{REPO_ID}/docs/fog-plan" title="fog-plan">Fog plan</a>"#);
    assert!(under_repo.contains(&link), "{under_repo}");
    assert!(
        under_repo.contains(&format!(r#"action="/r/{REPO_ID}/views""#)),
        "{under_repo}"
    );
}

#[tokio::test]
async fn a_view_link_expands_and_the_open_view_shows_what_changed() {
    let f = seeded().await;
    seed_view(&f, VIEW, "Open bugs", "", "state:open", &["state", "plan"]);
    seed_view(&f, OTHER, "My open work", USER_ID, "", &[]);
    let page = body(f.get("/t/ASH").await).await;
    assert!(page.find(">Open bugs</a>") < page.find(">My views</span>"), "{page}");
    assert!(page.find(">My views</span>") < page.find(">My open work</a>"), "{page}");
    assert!(plain(&page).contains(r#"aria-current="page"><b>Default</b>"#), "{page}");
    assert_eq!(
        param(&href_of(&page, "My open work"), "cols").as_deref(),
        Some(""),
        "no columns is `cols=`"
    );
    let link = href_of(&page, "Open bugs");
    assert_eq!(
        params(&link),
        [
            ("q".into(), "state:open".into()),
            ("cols".into(), "state,plan".into()),
            ("view".into(), VIEW.into())
        ]
    );

    let open = plain(&body(f.get(&link).await).await);
    assert_eq!(headers(&open), ["Key", "Title", "State", "Plan"]);
    assert!(open.contains("<b>Open bugs</b> ▾"), "{open}");
    assert!(!open.contains(">modified</span>"), "{open}");
    assert!(open.contains(r#"aria-disabled="true">Save changes</span>"#), "{open}");
    assert!(!open.contains("Share with project</button>"), "already shared: {open}");

    for changed in [
        link.replace("state%3Aopen", "state%3Adone"),
        link.replace("cols=state%2Cplan", "cols=state"),
    ] {
        assert_ne!(changed, link);
        let page = body(f.get(&changed).await).await;
        assert!(page.contains(">modified</span>"), "{changed}: {page}");
        assert!(page.contains(r#"form="view-save">Save changes</button>"#), "{page}");
    }
    // A chip and the Sort menu keep the view open.
    assert_eq!(param(&href_of(&open, "Priority"), "view").as_deref(), Some(VIEW));
}

#[tokio::test]
async fn save_view_offers_sharing_to_writers_only_and_opens_what_it_stored() {
    let f = seeded().await;
    let page = body(f.get("/t/ASH?cols=state").await).await;
    assert!(page.contains(r#"name="shared""#), "{page}");

    let form = f.signed("name=Triage&shared=1&query=state%3Aopen&cols=state%2Cplan&back=");
    let saved = f.post("/t/ASH/views", &form).await;
    assert_eq!(saved.status(), StatusCode::SEE_OTHER);
    let view = stored(&f).pop().unwrap();
    assert_eq!(view["owner"], "");
    assert_eq!(view["columns"], json!(["state", "plan"]));
    let to = location(&saved);
    assert_eq!(param(to, "view").as_deref(), view["id"].as_str(), "{to}");
    assert_eq!(param(to, "q").as_deref(), Some("state:open"));
    assert_eq!(param(to, "cols").as_deref(), Some("state,plan"));

    read_only(&f);
    let page = body(f.get("/t/ASH").await).await;
    assert!(page.contains("Save view ▾"), "{page}");
    assert!(!page.contains(r#"name="shared""#), "{page}");
    let open = body(f.get(to).await).await;
    assert!(!open.contains("data-open=\"delete-view\""), "{open}");
    assert!(!open.contains(r#"id="view-save""#), "{open}");
}

#[tokio::test]
async fn delete_goes_through_the_dialog() {
    let f = seeded().await;
    seed_view(&f, VIEW, "Open bugs", "", "", &["state"]);
    let open = format!("/t/ASH?q=&cols=state&view={VIEW}");
    let page = plain(&body(f.get(&open).await).await);
    assert!(page.contains(r#"data-open="delete-view">Delete</a>"#), "{page}");
    assert!(
        page.contains(r#"<dialog class="modal" id="delete-view" aria-labelledby="delete-view-title">"#),
        "{page}"
    );
    let asked = plain(&body(f.get(&format!("{open}&confirm=delete-view")).await).await);
    assert!(asked.contains(r#"open data-opened="1""#), "{asked}");
    assert!(asked.contains("Delete the view Open bugs?"), "{asked}");
    assert!(asked.contains("disappears for everyone"), "{asked}");
    assert!(
        asked.contains(r#"<button class="btn danger" type="submit">Delete view</button>"#),
        "{asked}"
    );

    let deleted = f
        .post(
            "/t/ASH/views/delete",
            &f.signed(&format!("view={VIEW}&version=1&back=")),
        )
        .await;
    assert_eq!(deleted.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&deleted), "/t/ASH");
    assert!(stored(&f).is_empty());
}

#[tokio::test]
async fn rename_keeps_the_stored_query_and_share_turns_a_private_view_shared() {
    let f = seeded().await;
    seed_view(&f, VIEW, "Old name", USER_ID, "state:open", &["state"]);
    let open = format!("/t/ASH?q=state%3Adone&cols=plan&view={VIEW}");
    let page = plain(&body(f.get(&format!("{open}&rename={VIEW}")).await).await);
    assert!(page.contains(r#"name="name" value="Old name""#), "{page}");
    assert!(
        page.contains(r#"<input type="hidden" name="query" value="state:open">"#),
        "{page}"
    );

    let form = f.signed(&format!(
        "view={VIEW}&version=1&name=New+name&query=state%3Aopen&cols=state&back="
    ));
    let renamed = f.post("/t/ASH/views/edit", &form).await;
    assert_eq!(renamed.status(), StatusCode::SEE_OTHER);
    assert_eq!(stored(&f)[0]["name"], "New name");
    assert_eq!(stored(&f)[0]["query"], "state:open");

    let shared = f
        .post("/t/ASH/views/share", &f.signed(&format!("view={VIEW}&version=2&back=")))
        .await;
    assert_eq!(shared.status(), StatusCode::SEE_OTHER);
    assert_eq!(stored(&f)[0]["owner"], "");
}

#[tokio::test]
async fn the_owner_of_a_private_view_is_offered_sharing_only_when_it_can_write() {
    let f = seeded().await;
    seed_view(&f, VIEW, "My work", USER_ID, "", &["state"]);
    let open = format!("/t/ASH?q=&cols=state&view={VIEW}");
    let page = body(f.get(&open).await).await;
    assert!(
        page.contains(r#"form="view-share">Share with project</button>"#),
        "{page}"
    );
    assert!(page.contains(r#"<form id="view-share""#), "{page}");

    read_only(&f);
    let page = body(f.get(&open).await).await;
    assert!(
        page.contains(r#"data-open="delete-view""#),
        "still the owner's to delete: {page}"
    );
    assert!(!page.contains("view-share"), "{page}");
    assert!(!page.contains("Share with project"), "{page}");
}

#[tokio::test]
async fn a_refused_write_shows_its_banner_over_the_list_it_was_on() {
    let f = seeded().await;
    seed_view(&f, VIEW, "Open bugs", "", "state:open", &["state"]);
    let back = encoded(&format!("q=&cols=plan&view={VIEW}"));

    let stale = f
        .post(
            "/t/ASH/views/edit",
            &f.signed(&format!(
                "view={VIEW}&version=9&name=Open+bugs&query=&cols=plan&back={back}"
            )),
        )
        .await;
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    let page = body(stale).await;
    assert!(page.contains("another version"), "{page}");
    assert_eq!(headers(&page), ["Key", "Title", "Plan"]);

    let taken = f
        .post("/t/ASH/views", &f.signed("name=open+bugs&shared=1&query=&cols=&back="))
        .await;
    assert_eq!(taken.status(), StatusCode::BAD_REQUEST);
    let page = body(taken).await;
    assert!(page.contains("another shared view of the project has it"), "{page}");

    let gone = f
        .post(
            "/t/ASH/views/delete",
            &f.signed(&format!("view={OTHER}&version=1&back=")),
        )
        .await;
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);
    assert!(body(gone).await.contains("That view no longer exists."));

    let forged = f.post("/t/ASH/views/delete", &format!("view={VIEW}&version=1")).await;
    assert_eq!(forged.status(), StatusCode::FORBIDDEN);
    assert_eq!(stored(&f).len(), 1);
}

#[tokio::test]
async fn anonymous_readers_see_shared_views_without_forms_and_cannot_write() {
    let f = seeded().await;
    seed_view(&f, VIEW, "Open bugs", "", "state:open", &["state"]);
    seed_view(&f, OTHER, "Secret", USER_ID, "", &[]);
    let page = plain(
        &body(
            f.get_anon(&format!("/t/ASH?q=state%3Aopen&cols=state&view={VIEW}"))
                .await,
        )
        .await,
    );
    assert!(page.contains("<b>Open bugs</b></a>"), "{page}");
    assert!(!page.contains("Secret") && !page.contains("My views"), "{page}");
    assert!(
        !page.contains("Save view") && !page.contains(r#"method="post""#),
        "{page}"
    );

    let post = f.post_anon("/t/ASH/views", "name=x&query=&cols=").await;
    assert_eq!(post.status(), StatusCode::SEE_OTHER);
    assert!(location(&post).starts_with("/login"), "{}", location(&post));
    assert_eq!(stored(&f).len(), 2);
}

#[tokio::test]
async fn a_failed_views_read_leaves_the_built_ins_and_the_list() {
    let f = seeded().await;
    seed_view(&f, VIEW, "Open bugs", "", "", &[]);
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
        state.tracker.status_when = Some(|path, _| path.ends_with("/views/list"));
    }
    let response = f.get("/t/ASH").await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = body(response).await;
    assert!(page.contains("stale: saved views could not be read"), "{page}");
    assert!(page.contains("<b>Default</b>") && page.contains(">All</a>"), "{page}");
    assert!(!page.contains("Open bugs"), "{page}");
    assert!(lists(&page, "ASH-1"), "{page}");
}
