//! End-to-end tests for a roadmap's page `/r/{id}/roadmaps/{roadmap}`.

use axum::http::StatusCode;
use serde_json::json;

use crate::tracker_roadmap_pages::tests::{
    archive, body, fixture, item, link, milestone, place, project, read_only, roadmap, Fixture, REPO_ID,
};

fn url(roadmap: &str) -> String {
    format!("/r/{REPO_ID}/roadmaps/{roadmap}")
}

/// A roadmap with two milestones on it, one loose milestone and one on another roadmap.
async fn seeded() -> (Fixture, String, String, String) {
    let f = fixture(true, true).await;
    project(&f, true);
    let ashfall = roadmap(&f, "Ashfall 1.0");
    let other = roadmap(&f, "Live ops");
    let launch = milestone(&f, "Launch", "2099-01-31", false);
    let old = milestone(&f, "Old", "2020-01-01", true);
    let live = milestone(&f, "Season one", "2099-03-01", false);
    milestone(&f, "Loose", "", false);
    place(&f, &launch, &ashfall);
    place(&f, &old, &ashfall);
    place(&f, &live, &other);
    item(&f, "Fog", "open", Some(&launch));
    item(&f, "Rain", "done", Some(&launch));
    item(&f, "Snow", "done", Some(&old));
    (f, ashfall, launch, old)
}

#[tokio::test]
async fn the_page_lists_only_its_milestones_with_the_facts_and_the_writer_buttons() {
    let (f, ashfall, launch, old) = seeded().await;
    let response = f.get(&url(&ashfall)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = body(response).await;
    assert!(page.contains("Ashfall 1.0"), "{page}");
    assert!(page.contains("2 milestones"), "{page}");
    assert!(
        page.contains(r#"<span class="dim">· 1 open, 1 closed</span>"#),
        "{page}"
    );
    assert!(page.contains("<b>2</b> of 3 done"), "{page}");
    assert!(page.contains("Next due"), "{page}");
    assert!(
        page.contains(r#"Open <span class="dim" style="font-weight: 400">1</span>"#),
        "{page}"
    );
    assert!(
        page.contains(r#"Closed <span class="dim" style="font-weight: 400">1</span>"#),
        "{page}"
    );
    for id in [&launch, &old] {
        assert!(
            page.contains(&format!(
                r#"<a class="ms-title" href="{}">"#,
                link(&format!("/roadmap/{id}"))
            )),
            "{page}"
        );
    }
    assert!(!page.contains("Season one"), "another roadmap's milestone: {page}");
    assert!(!page.contains("Loose"), "a milestone on no roadmap: {page}");
    assert!(!page.contains("Not on a milestone"), "{page}");
    assert!(
        page.contains(&format!(
            r#"<a class="btn" href="{}">Edit</a>"#,
            link(&format!("/roadmaps/{ashfall}/edit"))
        )),
        "{page}"
    );
    assert!(
        page.contains(&format!(
            r#"action="{}""#,
            link(&format!("/roadmaps/{ashfall}/archive"))
        )),
        "{page}"
    );
    assert!(
        page.contains(r#"<button class="btn" type="submit">Archive</button>"#),
        "{page}"
    );
    assert!(
        page.contains(&format!(
            r#"<a class="btn primary sm" href="{}">New milestone on this roadmap</a>"#,
            link(&format!("/roadmap/new?roadmap={ashfall}"))
        )),
        "{page}"
    );
    assert!(
        page.contains(&format!(
            r#"<a href="{}">Roadmap</a><span class="sep">/</span>"#,
            link("/roadmap")
        )),
        "{page}"
    );
    assert!(!page.contains("rm-strip\""), "the list view draws no strip: {page}");
}

#[tokio::test]
async fn the_timeline_view_places_this_roadmaps_milestones_only() {
    let (f, ashfall, _, _) = seeded().await;
    let page = body(f.get(&format!("{}?view=timeline", url(&ashfall))).await).await;
    assert!(page.contains(r#"class="rm-strip""#), "{page}");
    assert!(page.contains(r#"class="rm-today""#), "{page}");
    assert!(page.contains("31 Jan"), "{page}");
    assert!(!page.contains("Season one"), "{page}");
    assert!(!page.contains("tbl rm-list"), "the timeline has no list table: {page}");
}

#[tokio::test]
async fn readers_and_signed_out_callers_get_no_buttons_and_the_public_twin() {
    let (f, ashfall, _, _) = seeded().await;
    read_only(&f);
    let reader = f.get(&url(&ashfall)).await;
    assert_eq!(reader.status(), StatusCode::OK);
    let anon = f.get_anon(&url(&ashfall)).await;
    assert_eq!(anon.status(), StatusCode::OK);
    for page in [body(reader).await, body(anon).await] {
        assert!(page.contains("Launch"), "{page}");
        for hidden in ["Edit", "Archive", "New milestone"] {
            assert!(!page.contains(hidden), "{hidden}: {page}");
        }
    }
    assert!(
        f.tracker_calls()
            .iter()
            .any(|c| c.path.starts_with("/tracker/public/projects/")
                && c.path.ends_with("/roadmaps/get")
                && c.bearer.is_none()),
        "the signed-out page must call publicRoadmap without a bearer: {:?}",
        f.tracker_calls().iter().map(|c| c.path.clone()).collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn an_archived_roadmap_says_so_and_offers_reopen_instead_of_archive() {
    let (f, ashfall, _, _) = seeded().await;
    archive(&f, &ashfall);
    let page = body(f.get(&url(&ashfall)).await).await;
    assert!(page.contains("This roadmap is archived."), "{page}");
    assert!(
        page.contains(&format!(r#"action="{}""#, link(&format!("/roadmaps/{ashfall}/reopen")))),
        "{page}"
    );
    assert!(
        page.contains(r#"<button class="btn sm" type="submit">Reopen</button>"#),
        "{page}"
    );
    assert!(!page.contains(">Archive</button>"), "{page}");
    assert!(!page.contains("New milestone on this roadmap"), "{page}");
    assert!(page.contains(r#"<span class="badge plain">archived</span>"#), "{page}");
}

#[tokio::test]
async fn a_roadmap_without_milestones_is_an_empty_state_for_each_caller() {
    let f = fixture(true, true).await;
    project(&f, true);
    let empty = roadmap(&f, "Live ops");
    let writer = body(f.get(&url(&empty)).await).await;
    assert!(writer.contains("No milestones on this roadmap"), "{writer}");
    assert!(
        writer.contains(&format!(
            r#"<a class="btn sm primary" href="{}">New milestone on this roadmap</a>"#,
            link(&format!("/roadmap/new?roadmap={empty}"))
        )),
        "{writer}"
    );
    read_only(&f);
    let reader = body(f.get(&url(&empty)).await).await;
    let anon = body(f.get_anon(&url(&empty)).await).await;
    for page in [reader, anon] {
        assert!(page.contains("No milestones on this roadmap"), "{page}");
        assert!(page.contains("This roadmap has no milestones yet."), "{page}");
        assert!(page.contains("All roadmaps"), "{page}");
        assert!(!page.contains("New milestone"), "{page}");
    }
}

#[tokio::test]
async fn an_unknown_roadmap_is_not_found_with_a_way_back() {
    let f = fixture(true, true).await;
    project(&f, true);
    for id in ["0123456789abcdef0123456789abcdef", "not-a-roadmap"] {
        let response = f.get(&url(id)).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{id}");
        let page = body(response).await;
        assert!(
            page.contains("has no roadmap with this id, or it was deleted"),
            "{page}"
        );
        assert!(
            page.contains(&format!(
                r#"<a class="btn sm" href="{}">All roadmaps</a>"#,
                link("/roadmap")
            )),
            "{page}"
        );
    }
}

#[tokio::test]
async fn a_failed_roadmap_read_is_an_error_state_with_the_request_id() {
    let (f, ashfall, _, _) = seeded().await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.status = Some((StatusCode::SERVICE_UNAVAILABLE, "tracker down".to_string()));
        state.tracker.status_when = Some(|path, _| path.ends_with("/roadmaps/get"));
    }
    let response = f.get(&url(&ashfall)).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let page = body(response).await;
    assert!(page.contains("Could not load this roadmap"), "{page}");
    assert!(page.contains("req:"), "{page}");
    assert!(page.contains(r#"<span class="mono">503</span>"#), "{page}");
}

#[tokio::test]
async fn a_private_project_signed_out_is_not_found() {
    let f = fixture(true, true).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", false);
        state.tracker.projects[0]["repository"] = json!(REPO_ID);
    }
    let id = roadmap(&f, "Ashfall 1.0");
    assert_eq!(f.get_anon(&url(&id)).await.status(), StatusCode::NOT_FOUND);
}
