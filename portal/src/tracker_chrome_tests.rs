//! Unit tests of [`ProjectChrome`] under `/t/{key}` and `/r/{id}`, and of the tracker pages rendered through
//! `repo-tracker.html`.

use lore_wire::lore::model::v1::Branch;
use serde_json::json;

use super::*;
use crate::lore::{ListedRepository, Listing, RepositoryId};
use crate::views::Views;

const HEX: &str = "01010101010101010101010101010101";

fn project(actions: &[&str]) -> Project {
    Project {
        id: "p1".to_string(),
        key: "ASH".to_string(),
        name: "Ashfall".to_string(),
        description: "Bugs and tasks".to_string(),
        public: true,
        actions: actions.iter().map(|a| (*a).to_string()).collect(),
        repository: HEX.to_string(),
    }
}

fn repo_view() -> RepoView {
    repo_view_as(&["read", "write"])
}

/// The repository's head for a caller holding `actions` on the repository itself.
fn repo_view_as(actions: &[&str]) -> RepoView {
    let listed = ListedRepository {
        id: RepositoryId([1; 16]),
        name: "ashfall-game".to_string(),
        description: Some("Ashfall game project".to_string()),
        topics: Vec::new(),
        registered_at: None,
        default_branch: "main".to_string(),
        public: true,
        actions: actions.iter().map(|a| (*a).to_string()).collect(),
        last_push_at: None,
        last_push_handle: None,
        locks: None,
        stars: 0,
        watchers: 0,
    };
    let mut view = RepoView::new(
        &listed,
        &Listing {
            entries: vec![Branch::default(); 2],
            cut: false,
        },
        "lore.example",
    );
    view.link_project(&project(&["read", "write", "admin"]), true);
    view
}

fn docs_page(chrome: ProjectChrome, user: Option<User>) -> String {
    docs_page_on(chrome, user, "docs")
}

fn docs_page_on(chrome: ProjectChrome, user: Option<User>, tab: &str) -> String {
    let model = json!({
        "title": "ASH docs",
        "user": user,
        "nav": "tracker",
        "tab": tab,
        "project": chrome,
        "base_href": "/docs",
        "query": "",
        "doc_type": "",
        "all_types_href": "/docs",
        "type_chips": [],
        "banner": null,
        "rows": [],
        "prev": null,
        "next": null,
    });
    Views::new(None)
        .unwrap()
        .render("tracker-docs.html", &model)
        .unwrap()
        .replace("&#x2f;", "/")
}

#[test]
fn chrome_under_the_project_links_to_t() {
    let chrome = ProjectChrome::of(&project(&["read", "write", "admin"]), true);
    assert_eq!(chrome.base, "/t/ASH");
    assert_eq!(chrome.href, "/t/ASH");
    assert_eq!(chrome.docs_href, "/t/ASH/docs");
    assert_eq!(chrome.new_item_href, "/t/ASH/items/new");
    assert_eq!(chrome.settings_href, "/t/ASH/settings");
    // A `/t/{key}` page reads no repository: it carries no repository id (decision 5).
    assert_eq!(chrome.repo_href, None);
    assert_eq!(chrome.layout, "tracker-project.html");
    assert!(chrome.repo.is_none());
    assert!(chrome.can_admin && chrome.can_write);
}

#[test]
fn chrome_under_the_repository_links_to_r() {
    let r = format!("/r/{}", HEX);
    let chrome = ProjectChrome::in_repository(&project(&["read", "write"]), true, repo_view());
    assert_eq!(chrome.base, r);
    assert_eq!(chrome.href, format!("{r}/issues"));
    assert_eq!(chrome.docs_href, format!("{r}/docs"));
    assert_eq!(chrome.new_item_href, format!("{r}/issues/new"));
    assert_eq!(chrome.settings_href, format!("{r}/settings/tracker"));
    assert_eq!(chrome.repo_href.as_deref(), Some(r.as_str()));
    assert_eq!(chrome.layout, "repo-tracker.html");
    assert_eq!(chrome.repo.as_ref().map(|repo| repo.href.as_str()), Some(r.as_str()));
    assert!(chrome.can_write && !chrome.can_admin);
}

#[test]
fn item_links_keep_another_projects_item_under_its_own_project() {
    let r = format!("/r/{}", HEX);
    let in_repo = ProjectChrome::in_repository(&project(&["read"]), true, repo_view());
    assert_eq!(in_repo.item_href("ASH-12"), format!("{r}/issues/12"));
    assert_eq!(in_repo.item_href("CORE-3"), "/t/CORE/i/CORE-3");
    assert_eq!(in_repo.item_href("ASHX-4"), "/t/ASHX/i/ASHX-4");
    let tracker = ProjectChrome::of(&project(&["read"]), true);
    assert_eq!(tracker.item_href("ASH-12"), "/t/ASH/i/ASH-12");
    assert_eq!(tracker.item_href("CORE-3"), "/t/CORE/i/CORE-3");
}

#[test]
fn a_malformed_item_key_never_takes_the_repository_form() {
    let r = format!("/r/{}", HEX);
    let in_repo = ProjectChrome::in_repository(&project(&["read"]), true, repo_view());
    // No `{KEY}-{n}`: the page's own key would once take the /r branch and slice past the key (a panic, a misroute).
    assert_eq!(in_repo.item_href("ASH"), "/t/ASH/i/ASH");
    assert_eq!(in_repo.item_href("ASHX9"), "/t/ASH/i/ASHX9");
    assert_eq!(in_repo.item_href("ASH-"), "/t/ASH/i/ASH-");
    assert_eq!(in_repo.item_href("ASH-01"), "/t/ASH/i/ASH-01");
    assert_eq!(in_repo.item_href(""), "/t/ASH/i/");
    assert_eq!(in_repo.item_href("a b/c"), "/t/ASH/i/a+b%2Fc");
    assert_eq!(item_link("ASH", Some(&r), "ASH"), "/t/ASH/i/ASH");
    assert_eq!(item_link("ASH", Some(&r), "ASH-7"), format!("{r}/issues/7"));
    assert_eq!(item_link("ASH", None, "ASHX9"), "/t/ASH/i/ASHX9");
}

#[test]
fn project_base_is_the_repository_or_the_project() {
    let r = format!("/r/{}", HEX);
    assert_eq!(project_base("ASH", Some(&r)), r);
    assert_eq!(project_base("ASH", None), "/t/ASH");
}

#[test]
fn tracker_page_under_the_repository_draws_the_repo_head_and_the_tracker_sub_head() {
    let r = format!("/r/{}", HEX);
    let user = Some(User::new("aiko", "csrf-token"));
    let html = docs_page(
        ProjectChrome::in_repository(&project(&["read", "write", "admin"]), true, repo_view()),
        user,
    );
    assert!(html.contains(r#"<span class="mono">ashfall-game</span>"#), "{html}");
    assert!(
        html.contains(&format!(r#"<a class="tab" href="{r}">Files</a>"#)),
        "{html}"
    );
    // One tab bar, no project head and no tracker sub-head (decision D7).
    assert_eq!(html.matches(r#"<div class="tabs">"#).count(), 1, "{html}");
    assert!(!html.contains("<h2 class=\"row\""), "{html}");
    assert!(
        !html.contains(&format!(r#"<a class="tab" href="{r}/issues">Items</a>"#)),
        "{html}"
    );
    assert!(
        html.contains(&format!(r#"<a class="tab" href="{r}/issues">Issues</a>"#)),
        "{html}"
    );
    assert!(
        html.contains(&format!(r#"<a class="tab" href="{r}/roadmap">Roadmap</a>"#)),
        "{html}"
    );
    assert!(
        html.contains(&format!(r#"<a class="tab on" href="{r}/docs">Docs</a>"#)),
        "{html}"
    );
    assert!(
        html.contains(&format!(r#"<a class="tab" href="{r}/settings/tracker">Settings</a>"#)),
        "{html}"
    );
    assert!(html.contains(&format!(r#"<a href="/repositories">Repositories</a><span class="sep">/</span><a class="mono" href="{r}">ashfall-game</a><span class="sep">/</span><span class="cur">Docs</span>"#)), "{html}");
    assert!(
        html.contains(".doc-title {") && html.contains(".key {") && html.contains(".clone {"),
        "{html}"
    );
    assert!(
        !html.contains("/t/ASH") && !html.contains("You are not signed in"),
        "{html}"
    );
}

#[test]
fn anonymous_tracker_page_under_the_repository_shows_the_public_projects_banner() {
    let mut view = repo_view();
    view.tracker_settings = None;
    view.tracker_duplicates = None;
    let html = docs_page(ProjectChrome::in_repository(&project(&["read"]), false, view), None);
    assert!(
        html.contains("You are not signed in. You see public projects only and cannot write."),
        "{html}"
    );
    assert!(
        !html.contains("New item") && !html.contains("/settings/tracker"),
        "{html}"
    );
}

#[test]
fn tracker_page_under_the_project_keeps_the_tracker_layout() {
    let html = docs_page(
        ProjectChrome::of(&project(&["read"]), true),
        Some(User::new("aiko", "csrf-token")),
    );
    assert!(html.contains(r#"<a href="/tracker">Tracker</a>"#), "{html}");
    assert!(
        html.contains(r#"<a class="tab on" href="/t/ASH/docs">Docs</a>"#),
        "{html}"
    );
    assert!(!html.contains("ashfall-game"), "{html}");
}

fn items_page(chrome: ProjectChrome, user: Option<User>) -> String {
    let model = json!({
        "title": "ASH issues",
        "user": user,
        "nav": "tracker",
        "tab": "items",
        "project": chrome,
        "base_href": "/issues",
        "query": "",
        "own_query": false,
        "cols": null,
        "view": null,
        "clear_href": "/issues?q=",
        "views": { "links": [], "stale": false, "open": null, "can_save": false },
        "delete_dialog": null,
        "columns": [],
        "default_columns_href": "/issues",
        "banner": null,
        "chips": [],
        "sort_label": "Newest",
        "sorts": [],
        "rows": [],
        "prev": null,
        "next": null,
    });
    Views::new(None)
        .unwrap()
        .render("tracker-items.html", &model)
        .unwrap()
        .replace("&#x2f;", "/")
}

#[test]
fn issue_list_shows_the_new_item_button_for_writers_only() {
    let r = format!("/r/{}", HEX);
    let writer = items_page(
        ProjectChrome::in_repository(&project(&["read", "write"]), true, repo_view()),
        Some(User::new("aiko", "csrf-token")),
    );
    assert!(
        writer.contains(&format!(r#"<a class="btn primary" href="{r}/issues/new">New item</a>"#)),
        "{writer}"
    );
    let reader = items_page(
        ProjectChrome::in_repository(&project(&["read"]), true, repo_view()),
        Some(User::new("aiko", "csrf-token")),
    );
    assert!(!reader.contains("New item"), "{reader}");
    let anonymous = items_page(
        ProjectChrome::in_repository(&project(&["read"]), false, repo_view()),
        None,
    );
    assert!(!anonymous.contains("New item"), "{anonymous}");
}

#[test]
fn settings_sub_tabs_show_duplicates_for_project_admins_only() {
    let r = format!("/r/{}", HEX);
    let user = || Some(User::new("aiko", "csrf-token"));
    let manager = || repo_view_as(&["read", "write", "admin"]);
    let chrome = ProjectChrome::in_repository(&project(&["read", "write", "admin"]), true, manager());
    let html = docs_page_on(chrome, user(), "settings");
    assert!(
        html.contains(&format!(r#"<a class="tab" href="{r}/settings">General</a>"#)),
        "{html}"
    );
    assert!(
        html.contains(&format!(
            r#"<a class="tab on" href="{r}/settings/tracker">Issues &amp; Docs</a>"#
        )),
        "{html}"
    );
    assert!(
        html.contains(&format!(
            r#"<a class="tab" href="{r}/settings/tracker/duplicates">Duplicates</a>"#
        )),
        "{html}"
    );
    let mut without = manager();
    without.tracker_settings = None;
    without.tracker_duplicates = None;
    let html = docs_page_on(
        ProjectChrome::in_repository(&project(&["read", "write"]), true, without),
        user(),
        "settings",
    );
    assert!(
        !html.contains("Duplicates") && !html.contains("Issues &amp; Docs"),
        "{html}"
    );
    assert!(
        html.contains(&format!(r#"<a class="tab" href="{r}/settings/webhooks">Webhooks</a>"#)),
        "{html}"
    );
}

#[test]
fn settings_sub_tabs_leave_out_general_for_a_project_admin_who_cannot_manage_the_repository() {
    let r = format!("/r/{}", HEX);
    let admin = project(&["read", "write", "admin"]);
    let chrome = ProjectChrome::in_repository(&admin, true, repo_view_as(&["read", "write"]));
    let html = docs_page_on(chrome, Some(User::new("aiko", "csrf-token")), "settings");
    assert!(
        html.contains(&format!(
            r#"<a class="tab on" href="{r}/settings/tracker">Issues &amp; Docs</a>"#
        )),
        "{html}"
    );
    assert!(
        html.contains(&format!(
            r#"<a class="tab" href="{r}/settings/tracker/duplicates">Duplicates</a>"#
        )),
        "{html}"
    );
    assert!(
        !html.contains(&format!(r#"href="{r}/settings""#)),
        "General sends the caller to a NotFound: {html}"
    );
}

#[test]
fn project_tab_links_come_from_one_helper_and_a_signed_out_caller_is_never_admin() {
    let r = format!("/r/{}", HEX);
    let draw = |actions: &[&str], signed_in: bool| {
        let mut view = repo_view_as(&["read"]);
        view.tracker_settings = None;
        view.tracker_duplicates = None;
        view.link_project(&project(actions), signed_in);
        view
    };
    let admin = draw(&["read", "admin"], true);
    assert_eq!(admin.tracker_issues.as_deref(), Some(format!("{r}/issues").as_str()));
    assert_eq!(admin.tracker_settings, Some(admin.tracker_settings_href()));
    assert_eq!(
        admin.tracker_settings.as_deref(),
        Some(format!("{r}/settings/tracker").as_str())
    );
    assert_eq!(
        admin.tracker_duplicates.as_deref(),
        Some(format!("{r}/settings/tracker/duplicates").as_str())
    );
    for view in [
        draw(&["read", "write", "decide"], true),
        draw(&["read", "admin"], false),
    ] {
        assert!(view.tracker_issues.is_some() && view.tracker_docs.is_some() && view.tracker_roadmap.is_some());
        assert!(view.tracker_settings.is_none() && view.tracker_duplicates.is_none());
    }
}
