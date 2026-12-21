//! Tests of the roadmap forms and of the milestone form's Roadmap select (plan step 8).

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::response::Response;
use serde_json::json;

use crate::fake_gateway::Call;
use crate::session::SESSION_COOKIE;
use crate::tracker_roadmap_pages::tests::{
    archive, body, fixture, milestone, place, project, read_only, roadmap, Fixture, REPO_ID,
};

async fn post(f: &Fixture, path: &str, fields: &str) -> Response {
    let form = format!("csrf={}&{fields}", f.csrf);
    post_raw(f, path, &form).await
}

async fn post_raw(f: &Fixture, path: &str, form: &str) -> Response {
    let request = Request::post(path)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(header::COOKIE, format!("{SESSION_COOKIE}={}", f.cookie));
    f.send(request.body(Body::from(form.to_string())).unwrap()).await
}

fn location(response: &Response) -> String {
    response.headers()[header::LOCATION].to_str().unwrap().to_string()
}

fn calls_to(f: &Fixture, suffix: &str) -> Vec<Call> {
    f.tracker_calls()
        .into_iter()
        .filter(|c| c.path.ends_with(suffix))
        .collect()
}

fn base() -> String {
    format!("/r/{REPO_ID}")
}

#[tokio::test]
async fn the_new_form_creates_a_roadmap_and_goes_to_its_page() {
    let f = fixture(true, true).await;
    project(&f, true);
    let page = body(f.get(&format!("{}/roadmaps/new", base())).await).await;
    assert!(page.contains(r#"name="name""#), "{page}");
    assert!(page.contains("Create roadmap"), "{page}");

    let response = post(
        &f,
        &format!("{}/roadmaps/new", base()),
        "name=Ashfall+1.0&description=Notes",
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let made = f.gateway.state.lock().unwrap().tracker.roadmaps[0].1.clone();
    assert_eq!(made["name"], "Ashfall 1.0");
    assert_eq!(
        location(&response),
        format!("{}/roadmaps/{}", base(), made["id"].as_str().unwrap())
    );
    let calls = calls_to(&f, "/roadmaps");
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].body["description"], "Notes");
}

#[tokio::test]
async fn an_empty_or_taken_name_is_refused_on_the_field() {
    let f = fixture(true, true).await;
    project(&f, true);
    roadmap(&f, "Ashfall 1.0");
    let path = format!("{}/roadmaps/new", base());
    let response = post(&f, &path, "name=+++&description=").await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(body(response).await.contains("Enter a name."));
    assert!(calls_to(&f, "/roadmaps").is_empty());

    let response = post(&f, &path, "name=Ashfall+1.0&description=").await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let page = body(response).await;
    assert!(
        page.contains("ASH already has a roadmap named &quot;Ashfall 1.0&quot;. Pick another name."),
        "{page}"
    );
    assert!(page.contains(r#"value="Ashfall 1.0""#), "{page}");
}

#[tokio::test]
async fn the_edit_form_sends_only_what_changed_and_an_unchanged_save_makes_no_call() {
    let f = fixture(true, true).await;
    project(&f, true);
    let ash = roadmap(&f, "Ashfall 1.0");
    let edit = format!("{}/roadmaps/{ash}/edit", base());
    let page = body(f.get(&edit).await).await;
    assert!(page.contains("expected version 1"), "{page}");
    assert!(page.contains("Delete roadmap"), "{page}");

    let response = post(&f, &edit, "expected_version=1&name=Ashfall+1.0&description=").await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), format!("{}/roadmaps/{ash}", base()));
    assert!(calls_to(&f, "/roadmaps/edit").is_empty());

    let response = post(&f, &edit, "expected_version=1&name=Ashfall+2.0&description=").await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let calls = calls_to(&f, "/roadmaps/edit");
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].body["name"], "Ashfall 2.0");
    assert_eq!(calls[0].body["expected_version"], 1);

    // Stale: the conflict banner names both versions and links the edit page.
    let response = post(&f, &edit, "expected_version=1&name=Ashfall+3.0&description=").await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let page = body(response).await;
    assert!(page.contains("you saw version 1, it is now version 2"), "{page}");
    assert!(page.contains("Reload"), "{page}");
}

#[tokio::test]
async fn archive_reopen_and_delete_go_to_the_page_or_the_tab() {
    let f = fixture(true, true).await;
    project(&f, true);
    let ash = roadmap(&f, "Ashfall 1.0");
    let launch = milestone(&f, "Launch", "", false);
    place(&f, &launch, &ash);
    let at = format!("{}/roadmaps/{ash}", base());

    let response = post(&f, &format!("{at}/archive"), "expected_version=1").await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), at);
    assert_eq!(
        f.gateway.state.lock().unwrap().tracker.roadmaps[0].1["state"],
        "archived"
    );

    let response = post(&f, &format!("{at}/reopen"), "expected_version=2").await;
    assert_eq!(location(&response), at);
    assert_eq!(f.gateway.state.lock().unwrap().tracker.roadmaps[0].1["state"], "open");

    // A stale delete is refused and the milestone stays on the roadmap.
    let response = post(&f, &format!("{at}/delete"), "expected_version=1").await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert!(body(response).await.contains("you saw version 1, it is now version 3"));

    let response = post(&f, &format!("{at}/delete"), "expected_version=3").await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), format!("{}/roadmap", base()));
    let state = f.gateway.state.lock().unwrap();
    assert!(state.tracker.roadmaps.is_empty());
    assert!(state.tracker.milestones[0].1["roadmap"].is_null());
}

#[tokio::test]
async fn a_reader_and_a_missing_token_are_refused_with_no_call() {
    let f = fixture(true, true).await;
    project(&f, true);
    let ash = roadmap(&f, "Ashfall 1.0");
    let path = format!("{}/roadmaps/{ash}/archive", base());
    let wrong = post_raw(&f, &path, "csrf=nope&expected_version=1").await;
    assert_eq!(wrong.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        post_raw(&f, &path, "expected_version=1").await.status(),
        StatusCode::FORBIDDEN
    );
    assert!(calls_to(&f, "/roadmaps/state").is_empty());

    read_only(&f);
    let page = f.get(&format!("{}/roadmaps/new", base())).await;
    assert_eq!(page.status(), StatusCode::FORBIDDEN);
    assert!(body(page)
        .await
        .contains("Forbidden: you need write access to ASH to change its roadmaps."));
    let response = post(&f, &path, "expected_version=1").await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(
        body(response)
            .await
            .contains("Forbidden: you need write access to ASH to change its roadmaps."),
        "the archive POST names the refusal"
    );
    assert_eq!(f.gateway.state.lock().unwrap().tracker.roadmaps[0].1["state"], "open");
}

#[tokio::test]
async fn a_reader_opening_the_roadmap_edit_page_gets_the_forbidden_banner_and_no_form() {
    let f = fixture(true, true).await;
    project(&f, true);
    let ash = roadmap(&f, "Ashfall 1.0");
    read_only(&f);
    let response = f.get(&format!("{}/roadmaps/{ash}/edit", base())).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let page = body(response).await;
    assert!(
        page.contains("Forbidden: you need write access to ASH to change its roadmaps."),
        "{page}"
    );
    assert!(!page.contains(r#"name="name""#), "{page}");
}

#[tokio::test]
async fn the_milestone_form_offers_open_roadmaps_presets_and_sends_the_choice() {
    let f = fixture(true, true).await;
    project(&f, true);
    let ash = roadmap(&f, "Ashfall 1.0");
    let live = roadmap(&f, "Live ops");
    let old = roadmap(&f, "Prototype");
    archive(&f, &old);
    let page = body(f.get(&format!("{}/roadmap/new?roadmap={live}", base())).await).await;
    assert!(
        page.contains(&format!(r#"<option value="{live}" selected>Live ops</option>"#)),
        "{page}"
    );
    assert!(
        page.contains(&format!(r#"<option value="{ash}">Ashfall 1.0</option>"#)),
        "{page}"
    );
    assert!(page.contains(r#"<option value="">Not on a roadmap</option>"#), "{page}");
    assert!(!page.contains("Prototype"), "{page}");

    let response = post(
        &f,
        &format!("{}/roadmap/new", base()),
        &format!("title=Beta&description=&due_date=&roadmap={live}"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let calls = calls_to(&f, "/milestones");
    assert_eq!(calls[0].body["roadmap"], json!(live));

    // An archived roadmap is refused with the banner and the form stays.
    let response = post(
        &f,
        &format!("{}/roadmap/new", base()),
        &format!("title=Gamma&description=&due_date=&roadmap={old}"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let page = body(response).await;
    assert!(
        page.contains("The roadmap &quot;Prototype&quot; is archived or no longer exists."),
        "{page}"
    );
    assert!(page.contains(r#"value="Gamma""#), "{page}");
}

#[tokio::test]
async fn the_milestone_edit_keeps_moves_and_clears_the_roadmap() {
    let f = fixture(true, true).await;
    project(&f, true);
    let old = roadmap(&f, "Prototype");
    let live = roadmap(&f, "Live ops");
    let launch = milestone(&f, "Launch", "", false);
    place(&f, &launch, &old);
    archive(&f, &old);
    let edit = format!("{}/roadmap/{launch}/edit", base());
    let page = body(f.get(&edit).await).await;
    assert!(
        page.contains(&format!(
            r#"<option value="{old}" selected>Prototype (archived)</option>"#
        )),
        "{page}"
    );

    // Keeping the archived roadmap is no change: no call at all.
    let same = format!("expected_version=1&title=Launch&description=&due_date=&roadmap={old}");
    let response = post(&f, &edit, &same).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(calls_to(&f, "/milestones/edit").is_empty());

    let response = post(
        &f,
        &edit,
        &format!("expected_version=1&title=Launch&description=&due_date=&roadmap={live}"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let calls = calls_to(&f, "/milestones/edit");
    assert_eq!(calls[0].body["roadmap"], json!(live));

    let response = post(
        &f,
        &edit,
        "expected_version=2&title=Launch&description=&due_date=&roadmap=",
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let calls = calls_to(&f, "/milestones/edit");
    assert_eq!(calls[1].body["clear"], json!(["roadmap"]));
}

#[tokio::test]
async fn the_milestone_page_names_its_roadmap_in_the_facts_and_the_crumbs() {
    let f = fixture(true, true).await;
    project(&f, true);
    let ash = roadmap(&f, "Ashfall 1.0");
    let launch = milestone(&f, "Launch", "", false);
    let loose = milestone(&f, "Loose", "", false);
    place(&f, &launch, &ash);
    let page = body(f.get(&format!("{}/roadmap/{launch}", base())).await).await;
    let href = format!("{}/roadmaps/{ash}", base()).replace('/', "&#x2f;");
    assert!(
        page.contains(&format!(r#"Roadmap <a href="{href}">Ashfall 1.0</a>"#)),
        "{page}"
    );
    assert!(
        page.contains(&format!(
            r#"<a href="{href}">Ashfall 1.0</a><span class="sep">/</span><span class="cur">Launch"#
        )),
        "{page}"
    );
    let page = body(f.get(&format!("{}/roadmap/{loose}", base())).await).await;
    assert!(page.contains("Not on a roadmap"), "{page}");
}

const GONE: &str = "is archived or no longer exists.";

/// Removes the roadmap the way a delete does: every milestone on it moves to no roadmap and its version bumps.
fn delete_roadmap(f: &Fixture, id: &str) {
    let mut state = f.gateway.state.lock().unwrap();
    state.tracker.roadmaps.retain(|(_, r)| r["id"] != id);
    for (_, m) in state.tracker.milestones.iter_mut() {
        if m["roadmap"]["id"] == id {
            m["roadmap"] = serde_json::Value::Null;
            m["version"] = json!(m["version"].as_i64().unwrap_or(1) + 1);
        }
    }
}

#[tokio::test]
async fn a_milestone_created_on_a_deleted_roadmap_shows_the_banner_and_writes_nothing() {
    let f = fixture(true, true).await;
    project(&f, true);
    let gone = roadmap(&f, "Prototype");
    roadmap(&f, "Live ops");
    delete_roadmap(&f, &gone);
    let response = post(
        &f,
        &format!("{}/roadmap/new", base()),
        &format!("title=Gamma&description=&due_date=&roadmap={gone}"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let page = body(response).await;
    assert!(page.contains(GONE), "{page}");
    assert!(page.contains(r#"value="Gamma""#), "{page}");
    assert!(f.gateway.state.lock().unwrap().tracker.milestones.is_empty());
}

#[tokio::test]
async fn a_milestone_moved_to_a_deleted_roadmap_shows_the_banner_and_stays_put() {
    let f = fixture(true, true).await;
    project(&f, true);
    let ash = roadmap(&f, "Ashfall 1.0");
    let gone = roadmap(&f, "Prototype");
    let launch = milestone(&f, "Launch", "", false);
    place(&f, &launch, &ash);
    delete_roadmap(&f, &gone);
    let response = post(
        &f,
        &format!("{}/roadmap/{launch}/edit", base()),
        &format!("expected_version=1&title=Launch&description=&due_date=&roadmap={gone}"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let page = body(response).await;
    assert!(page.contains(GONE), "{page}");
    let state = f.gateway.state.lock().unwrap();
    assert_eq!(state.tracker.milestones[0].1["roadmap"]["id"], json!(ash));
    assert_eq!(state.tracker.milestones[0].1["version"], 1);
}

#[tokio::test]
async fn an_edit_sent_after_its_roadmap_was_deleted_is_a_conflict_with_the_banner_and_changes_nothing() {
    let f = fixture(true, true).await;
    project(&f, true);
    let gone = roadmap(&f, "Prototype");
    let launch = milestone(&f, "Launch", "", false);
    place(&f, &launch, &gone);
    // The form was opened while the milestone was on the roadmap; the roadmap is deleted before the save.
    delete_roadmap(&f, &gone);
    let response = post(
        &f,
        &format!("{}/roadmap/{launch}/edit", base()),
        &format!("expected_version=1&title=Renamed&description=&due_date=&roadmap={gone}"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let page = body(response).await;
    assert!(page.contains("you saw version 1, it is now version 2"), "{page}");
    assert!(page.contains(GONE), "{page}");
    assert!(page.contains(r#"value="Renamed""#), "{page}");
    assert_eq!(
        f.gateway.state.lock().unwrap().tracker.milestones[0].1["title"],
        "Launch"
    );
}

#[tokio::test]
async fn a_stale_milestone_edit_that_changed_the_roadmap_is_a_conflict_and_moves_nothing() {
    let f = fixture(true, true).await;
    project(&f, true);
    let ash = roadmap(&f, "Ashfall 1.0");
    let live = roadmap(&f, "Live ops");
    let launch = milestone(&f, "Launch", "", false);
    place(&f, &launch, &ash);
    let edit = format!("{}/roadmap/{launch}/edit", base());
    let response = post(
        &f,
        &edit,
        &format!("expected_version=1&title=Launch+2&description=&due_date=&roadmap={ash}"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);

    let response = post(
        &f,
        &edit,
        &format!("expected_version=1&title=Launch&description=&due_date=&roadmap={live}"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let page = body(response).await;
    assert!(page.contains("you saw version 1, it is now version 2"), "{page}");
    assert!(page.contains("Reload"), "{page}");
    assert!(!page.contains(GONE), "{page}");
    assert_eq!(
        f.gateway.state.lock().unwrap().tracker.milestones[0].1["roadmap"]["id"],
        json!(ash)
    );
}

#[tokio::test]
async fn a_not_found_that_is_not_the_roadmap_is_not_read_as_a_gone_roadmap() {
    let f = fixture(true, true).await;
    project(&f, true);
    let live = roadmap(&f, "Live ops");
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.status = Some((StatusCode::NOT_FOUND, "tracker: unknown project".to_string()));
        state.tracker.status_when = Some(|path, _| path.ends_with("/milestones"));
    }
    let response = post(
        &f,
        &format!("{}/roadmap/new", base()),
        &format!("title=Gamma&description=&due_date=&roadmap={live}"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let page = body(response).await;
    assert!(
        page.contains("This project does not exist, or you may not read it."),
        "{page}"
    );
    assert!(!page.contains(GONE), "{page}");
}

#[tokio::test]
async fn a_failed_roadmaps_read_does_not_draw_the_new_form_with_a_silent_default() {
    let f = fixture(true, true).await;
    project(&f, true);
    let live = roadmap(&f, "Live ops");
    let launch = milestone(&f, "Launch", "", false);
    place(&f, &launch, &live);
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.status = Some((StatusCode::SERVICE_UNAVAILABLE, "tracker down".to_string()));
        state.tracker.status_when = Some(|path, _| path.ends_with("/roadmaps/list"));
    }
    let response = f.get(&format!("{}/roadmap/new?roadmap={live}", base())).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let page = body(response).await;
    assert!(!page.contains(r#"name="title""#), "{page}");
    assert!(!page.contains("Not on a roadmap"), "{page}");

    // An edit keeps the milestone's own roadmap as the choice, so it still draws.
    let response = f.get(&format!("{}/roadmap/{launch}/edit", base())).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = body(response).await;
    assert!(
        page.contains(&format!(r#"<option value="{live}" selected>Live ops</option>"#)),
        "{page}"
    );
}

/// Fails the roadmap list read, leaving every other call alone.
fn fail_roadmap_list(f: &Fixture) {
    let mut state = f.gateway.state.lock().unwrap();
    state.tracker.status = Some((StatusCode::SERVICE_UNAVAILABLE, "tracker down".to_string()));
    state.tracker.status_when = Some(|path, _| path.ends_with("/roadmaps/list"));
}

#[tokio::test]
async fn a_rerender_for_another_error_says_the_submitted_roadmap_is_no_longer_offered() {
    let f = fixture(true, true).await;
    project(&f, true);
    let archived = roadmap(&f, "Prototype");
    let deleted = roadmap(&f, "Scrapped");
    let launch = milestone(&f, "Launch", "", false);
    archive(&f, &archived);
    delete_roadmap(&f, &deleted);
    for gone in [&archived, &deleted] {
        for (path, fields) in [
            (format!("{}/roadmap/new", base()), ""),
            (format!("{}/roadmap/{launch}/edit", base()), "expected_version=1&"),
        ] {
            let form = format!("{fields}title=&description=&due_date=&roadmap={gone}");
            let response = post(&f, &path, &form).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            let page = body(response).await;
            assert!(page.contains("Enter a title."), "{page}");
            assert!(page.contains(GONE), "{path} {gone}: {page}");
        }
    }
    assert!(calls_to(&f, "/milestones").is_empty());
    assert!(calls_to(&f, "/milestones/edit").is_empty());
}

#[tokio::test]
async fn a_rerender_that_still_offers_the_submitted_roadmap_has_no_roadmap_banner() {
    let f = fixture(true, true).await;
    project(&f, true);
    let old = roadmap(&f, "Prototype");
    let launch = milestone(&f, "Launch", "", false);
    place(&f, &launch, &old);
    archive(&f, &old);
    let live = roadmap(&f, "Live ops");
    for (path, fields, sent) in [
        (format!("{}/roadmap/new", base()), "", live.as_str()),
        (format!("{}/roadmap/new", base()), "", ""),
        // The milestone's own archived roadmap stays offered to its edit.
        (
            format!("{}/roadmap/{launch}/edit", base()),
            "expected_version=1&",
            old.as_str(),
        ),
    ] {
        let form = format!("{fields}title=&description=&due_date=&roadmap={sent}");
        let page = body(post(&f, &path, &form).await).await;
        assert!(page.contains("Enter a title."), "{page}");
        assert!(!page.contains(GONE), "{path} {sent}: {page}");
    }
}

#[tokio::test]
async fn a_roadmap_list_that_fails_after_a_not_found_leaves_the_not_found_page() {
    let f = fixture(true, true).await;
    project(&f, true);
    let gone = roadmap(&f, "Prototype");
    delete_roadmap(&f, &gone);
    fail_roadmap_list(&f);
    let response = post(
        &f,
        &format!("{}/roadmap/new", base()),
        &format!("title=Gamma&description=&due_date=&roadmap={gone}"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let page = body(response).await;
    assert!(!page.contains(GONE), "{page}");
    assert!(f.gateway.state.lock().unwrap().tracker.milestones.is_empty());
}

#[tokio::test]
async fn a_failed_create_whose_form_cannot_read_the_roadmaps_is_the_503_page() {
    let f = fixture(true, true).await;
    project(&f, true);
    let live = roadmap(&f, "Live ops");
    milestone(&f, "Launch", "", false);
    fail_roadmap_list(&f);
    let response = post(
        &f,
        &format!("{}/roadmap/new", base()),
        &format!("title=Launch&description=&due_date=&roadmap={live}"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(calls_to(&f, "/milestones").len(), 1, "the create was refused first");
    let page = body(response).await;
    assert!(!page.contains(r#"name="title""#), "{page}");
}

/// The milestone is deleted between the edit's read and its write: the write answers NotFound.
#[tokio::test]
async fn a_milestone_deleted_before_the_edit_is_written_is_the_not_found_page() {
    let f = fixture(true, true).await;
    project(&f, true);
    let live = roadmap(&f, "Live ops");
    let launch = milestone(&f, "Launch", "", false);
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.status = Some((StatusCode::NOT_FOUND, "tracker: unknown milestone".to_string()));
        state.tracker.status_when = Some(|path, _| path.ends_with("/milestones/edit"));
    }
    let response = post(
        &f,
        &format!("{}/roadmap/{launch}/edit", base()),
        &format!("expected_version=1&title=Launch&description=&due_date=&roadmap={live}"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(calls_to(&f, "/milestones/edit").len(), 1);
    let page = body(response).await;
    assert!(!page.contains(GONE), "{page}");
}
