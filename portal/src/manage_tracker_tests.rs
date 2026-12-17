//! The Issues & Docs panel of a repository's Settings tab end to end: the create form while no project is linked,
//! `tracker.create` with the repository, its name and its visibility when known, the refusals drawn on the panel,
//! and the linked project with its Tracker settings link.

use axum::http::StatusCode;
use serde_json::json;

use super::tests::{body, escaped, fixture, fixture_with, location, Fixture, REPO};

/// The bodies of the `tracker.create` calls the gateway took.
fn creates(f: &Fixture) -> Vec<serde_json::Value> {
    f.gateway
        .calls()
        .into_iter()
        .filter(|c| c.method == "POST" && c.path == "/tracker/projects")
        .map(|c| c.body)
        .collect()
}

#[tokio::test]
async fn creating_the_project_from_settings_links_it_and_the_issues_tab_appears() {
    let f = fixture_with(&["admin"], Some(true)).await;
    f.members();
    let settings_url = format!("/r/{REPO}/settings");
    let issues = escaped(&format!("/r/{REPO}/issues"));

    let before = f.get(&settings_url).await;
    assert_eq!(before.status(), StatusCode::OK);
    let before = body(before).await;
    assert!(
        before.contains("Issues &amp; Docs") && before.contains("not linked"),
        "{before}"
    );
    assert!(
        before.contains(&format!(
            r#"action="{}/settings/tracker/create""#,
            escaped(&format!("/r/{REPO}"))
        )),
        "{before}"
    );
    assert!(!before.contains(&format!(r#"href="{issues}">Issues</a>"#)), "{before}");

    let created = f
        .post(&format!("/r/{REPO}/settings/tracker/create"), &f.signed("key=GAME"))
        .await;
    assert_eq!(created.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&created), format!("/r/{REPO}/issues"));
    let sent = creates(&f);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["key"], "GAME");
    assert_eq!(sent[0]["name"], "game");
    assert_eq!(sent[0]["public"], true);
    assert_eq!(sent[0]["repository"], REPO);
    {
        let state = f.gateway.state.lock().unwrap();
        let project = state.tracker.projects.iter().find(|p| p["key"] == "GAME").unwrap();
        assert_eq!(project["repository"], REPO);
    }

    let after = body(f.get(&settings_url).await).await;
    assert!(after.contains(&format!(r#"href="{issues}">Issues</a>"#)), "{after}");
    assert!(
        after.contains("linked") && after.contains(r#"<span class="mono">GAME</span>"#),
        "{after}"
    );
    assert!(
        after.contains(&format!(
            r#"href="{}">Tracker settings</a>"#,
            escaped(&format!("/r/{REPO}/settings/tracker"))
        )),
        "{after}"
    );
    assert!(!after.contains("Create project"), "{after}");
    assert_eq!(f.get(&format!("/r/{REPO}/issues")).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn a_refused_create_is_the_settings_tab_with_its_message_and_the_key_sent() {
    let f = fixture_with(&["admin"], Some(true)).await;
    f.members();
    let create_url = format!("/r/{REPO}/settings/tracker/create");

    let no_csrf = f.post(&create_url, "key=GAME").await;
    assert_eq!(no_csrf.status(), StatusCode::FORBIDDEN);
    assert!(creates(&f).is_empty());

    let bad_key = f.post(&create_url, &f.signed("key=game1")).await;
    assert_eq!(bad_key.status(), StatusCode::BAD_REQUEST);
    let bad_key = body(bad_key).await;
    assert!(
        bad_key.contains("key: 2 to 10 ASCII uppercase letters") && bad_key.contains(r#"value="game1""#),
        "{bad_key}"
    );
    assert!(
        bad_key.contains("Members"),
        "the Settings tab is drawn again: {bad_key}"
    );

    f.gateway
        .state
        .lock()
        .unwrap()
        .tracker
        .add_project("GAME", "Other game", false);
    let taken = f.post(&create_url, &f.signed("key=GAME")).await;
    assert_eq!(taken.status(), StatusCode::CONFLICT);
    let taken = body(taken).await;
    assert!(
        taken.contains("project key already exists") && taken.contains(r#"value="GAME""#),
        "{taken}"
    );

    // A project the caller does not read already holds the repository: the form shows, the create is refused.
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("HIDDEN", "Hidden", false);
        let hidden = state
            .tracker
            .projects
            .iter_mut()
            .find(|p| p["key"] == "HIDDEN")
            .unwrap();
        hidden["repository"] = json!(REPO);
        state.tracker.unreadable.push("HIDDEN".to_string());
    }
    let repository_taken = f.post(&create_url, &f.signed("key=FRESH")).await;
    assert_eq!(repository_taken.status(), StatusCode::CONFLICT);
    let repository_taken = body(repository_taken).await;
    assert!(
        repository_taken.contains("repository is already linked to another project"),
        "{repository_taken}"
    );
    assert!(!f
        .gateway
        .state
        .lock()
        .unwrap()
        .tracker
        .projects
        .iter()
        .any(|p| p["key"] == "FRESH"));
}

#[tokio::test]
async fn a_repository_of_unknown_visibility_gets_a_private_project() {
    let f = fixture(&["admin"]).await;
    f.members();
    let created = f
        .post(&format!("/r/{REPO}/settings/tracker/create"), &f.signed("key=GAME"))
        .await;
    assert_eq!(created.status(), StatusCode::SEE_OTHER);
    let sent = creates(&f);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["public"], false);
    assert_eq!(sent[0]["repository"], REPO);
}

#[tokio::test]
async fn a_caller_without_admin_or_owner_creates_nothing() {
    let f = fixture(&["read"]).await;
    let refused = f
        .post(&format!("/r/{REPO}/settings/tracker/create"), &f.signed("key=GAME"))
        .await;
    assert_eq!(refused.status(), StatusCode::NOT_FOUND);
    assert!(creates(&f).is_empty());
}
