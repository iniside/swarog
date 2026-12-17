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
    let listed = ListedRepository {
        id: RepositoryId([1; 16]),
        name: "ashfall-game".to_string(),
        description: "Ashfall game project".to_string(),
        default_branch: "main".to_string(),
        public: true,
        actions: vec!["read".to_string(), "write".to_string()],
        last_push_at: None,
        last_push_handle: None,
        locks: None,
    };
    RepoView::new(
        &listed,
        &Listing {
            entries: vec![Branch::default(); 2],
            cut: false,
        },
        "lore.example",
    )
}

fn docs_page(chrome: ProjectChrome, user: Option<User>) -> String {
    let model = json!({
        "title": "ASH docs",
        "user": user,
        "nav": "tracker",
        "tab": "docs",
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
    assert!(
        html.contains(r#"<h2 class="row" style="gap: 10px"><span class="mono">ASH</span><span>Ashfall</span>"#),
        "{html}"
    );
    assert!(
        html.contains(&format!(r#"<a class="btn primary" href="{r}/issues/new">New item</a>"#)),
        "{html}"
    );
    assert!(
        html.contains(&format!(r#"<a class="tab" href="{r}/issues">Items</a>"#)),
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
    let html = docs_page(
        ProjectChrome::in_repository(&project(&["read"]), false, repo_view()),
        None,
    );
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
