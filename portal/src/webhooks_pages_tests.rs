//! The Webhooks settings pages end to end over the fake gateway: a reader sees no Webhooks entry and is refused the
//! list, an admin's create shows the new secret once, a delivery page draws its request and response bodies, and a
//! redeliver answers on the page and needs the session's CSRF token. An edit sends only the fields it changed, so a
//! description-only edit keeps a held type no source offers now and keeps the creator.

use axum::http::StatusCode;
use serde_json::json;

use super::tests::{body, escaped, fixture, Fixture, REPO};

/// Adds a subscription on `REPO` with one parked delivery whose attempt answered 503, and answers both ids.
fn parked(f: &Fixture) -> (String, String) {
    let mut state = f.gateway.state.lock().unwrap();
    let sub = state.webhooks.add(
        REPO,
        "https://hooks.example.test/lorehub",
        &["branch.pushed"],
        "p-creator",
    );
    let attempt = json!({
        "number": 1,
        "attempted_at": "2026-12-20T10:42:07Z",
        "status": 503,
        "error": null,
        "duration_ms": 112,
        "response_body": "upstream unavailable",
        "response_truncated": false,
    });
    let delivery = state.webhooks.add_delivery(
        &sub,
        "branch.pushed",
        "parked",
        r#"{"type":"branch.pushed","version":1,"note":"<probe>"}"#,
        vec![attempt],
    );
    (sub, delivery)
}

#[tokio::test]
async fn a_reader_sees_no_webhooks_entry_and_is_refused_the_list() {
    let f = fixture(&["read"]).await;
    let settings = body(f.get(&format!("/r/{REPO}/settings")).await).await;
    let webhooks = escaped(&format!("/r/{REPO}/settings/webhooks"));
    assert!(!settings.contains(&webhooks), "{settings}");
    assert!(!settings.contains(">Webhooks"), "{settings}");

    let list = f.get(&format!("/r/{REPO}/settings/webhooks")).await;
    assert_eq!(list.status(), StatusCode::FORBIDDEN);
    let list = body(list).await;
    assert!(list.contains("Forbidden: "), "{list}");
    assert!(!list.contains("Add webhook"), "{list}");
}

#[tokio::test]
async fn an_admins_create_shows_the_secret_once_and_a_reload_does_not() {
    let f = fixture(&["read", "admin"]).await;
    let form = f.signed("url=https%3A%2F%2Fhooks.example.test%2Fci&description=CI&event_types=branch.pushed&event_types=merge_request.merged");
    let created = f.post(&format!("/r/{REPO}/settings/webhooks/new"), &form).await;
    assert_eq!(created.status(), StatusCode::OK);
    let created = body(created).await;
    assert!(created.contains("Webhook created"), "{created}");
    assert!(created.contains("whsec_"), "{created}");
    assert!(created.contains("Copy its secret now."), "{created}");
    assert!(created.contains("hooks.example.test"), "{created}");

    let reload = f.get(&format!("/r/{REPO}/settings/webhooks")).await;
    assert_eq!(reload.status(), StatusCode::OK);
    let reload = body(reload).await;
    assert!(reload.contains("hooks.example.test"), "{reload}");
    assert!(!reload.contains("whsec_"), "{reload}");
    assert!(!reload.contains("Webhook created"), "{reload}");

    let none = f
        .post(
            &format!("/r/{REPO}/settings/webhooks/new"),
            &f.signed("url=https%3A%2F%2Fhooks.example.test%2Fci&description="),
        )
        .await;
    assert_eq!(none.status(), StatusCode::BAD_REQUEST);
    let none = body(none).await;
    assert!(none.contains("Invalid: pick at least one event type."), "{none}");
}

#[tokio::test]
async fn the_delivery_page_shows_the_request_and_response_bodies() {
    let f = fixture(&["read", "admin"]).await;
    let (sub, delivery) = parked(&f);
    let page = f
        .get(&format!("/r/{REPO}/settings/webhooks/{sub}/deliveries/{delivery}"))
        .await;
    assert_eq!(page.status(), StatusCode::OK);
    let page = body(page).await;
    assert!(page.contains("Request body, the envelope as sent"), "{page}");
    assert!(page.contains("branch.pushed"), "{page}");
    assert!(page.contains("&quot;version&quot;:1"), "{page}");
    assert!(page.contains("&lt;probe&gt;"), "{page}");
    assert!(!page.contains("\"version\":1"), "{page}");
    assert!(!page.contains("<probe>"), "{page}");
    assert!(page.contains("upstream unavailable"), "{page}");
    assert!(page.contains("Attempt 1"), "{page}");
    assert!(page.contains("112 ms"), "{page}");

    let missing = f
        .get(&format!(
            "/r/{REPO}/settings/webhooks/{sub}/deliveries/00000000-0000-4000-9000-ffffffffffff"
        ))
        .await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    let missing = body(missing).await;
    assert!(missing.contains("NotFound: this delivery does not exist"), "{missing}");
}

#[tokio::test]
async fn a_redeliver_with_the_csrf_token_is_queued_and_without_it_refused() {
    let f = fixture(&["read", "admin"]).await;
    let (sub, delivery) = parked(&f);
    let path = format!("/r/{REPO}/settings/webhooks/{sub}/deliveries/{delivery}/redeliver");

    let refused = f.post(&path, "").await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    {
        let mut state = f.gateway.state.lock().unwrap();
        assert_eq!(state.webhooks.delivery(&delivery)["summary"]["state"], "parked");
    }

    let queued = f.post(&path, &f.signed("")).await;
    assert_eq!(queued.status(), StatusCode::OK);
    let queued = body(queued).await;
    assert!(
        queued.contains("Queued again. A new attempt follows shortly."),
        "{queued}"
    );
    let mut state = f.gateway.state.lock().unwrap();
    assert_eq!(state.webhooks.delivery(&delivery)["summary"]["state"], "pending");
}

/// Adds a subscription of `p-creator` on `REPO` holding `branch.pushed` and `lock.changed`, the second one no
/// source offers now, and answers its id.
fn holding_a_dropped_type(f: &Fixture) -> String {
    let mut state = f.gateway.state.lock().unwrap();
    state.webhooks.add(
        REPO,
        "https://hooks.example.test/lorehub",
        &["branch.pushed", "lock.changed"],
        "p-creator",
    )
}

/// The body of the one `webhooks.update` call the gateway took.
fn update_body(f: &Fixture, sub: &str) -> serde_json::Value {
    let path = format!("/webhooks/subscriptions/{sub}/update");
    let mut updates: Vec<_> = f.gateway.calls().into_iter().filter(|c| c.path == path).collect();
    assert_eq!(updates.len(), 1, "one update call");
    updates.remove(0).body
}

#[tokio::test]
async fn a_description_only_edit_keeps_a_type_no_longer_offered_and_the_creator() {
    let f = fixture(&["read", "admin"]).await;
    let sub = holding_a_dropped_type(&f);
    let page = f.get(&format!("/r/{REPO}/settings/webhooks/{sub}")).await;
    assert_eq!(page.status(), StatusCode::OK);
    let page = body(page).await;
    assert!(page.contains("No longer offered"), "{page}");
    assert!(
        page.contains(r#"name="event_types" value="lock.changed" checked"#),
        "{page}"
    );
    assert!(
        page.contains(r#"name="event_types" value="branch.pushed" checked"#),
        "{page}"
    );

    // The form as the browser posts it: both boxes checked, only the description changed.
    let form = f.signed(concat!(
        "revision=1&shown_url=https%3A%2F%2Fhooks.example.test%2Florehub&shown_description=",
        "&shown_event_types=branch.pushed&shown_event_types=lock.changed",
        "&url=https%3A%2F%2Fhooks.example.test%2Florehub&description=CI",
        "&event_types=branch.pushed&event_types=lock.changed",
    ));
    let saved = f
        .post(&format!("/r/{REPO}/settings/webhooks/{sub}/update"), &form)
        .await;
    assert_eq!(saved.status(), StatusCode::SEE_OTHER);
    let sent = update_body(&f, &sub);
    assert!(sent["event_types"].is_null(), "{sent}");
    assert!(sent["url"].is_null(), "{sent}");
    assert_eq!(sent["description"], "CI");

    let mut state = f.gateway.state.lock().unwrap();
    let held = state.webhooks.subscription(&sub);
    assert_eq!(held["creator_id"], "p-creator");
    assert_eq!(held["description"], "CI");
    assert_eq!(held["event_types"], json!(["branch.pushed", "lock.changed"]));
}

#[tokio::test]
async fn an_edit_that_changes_the_types_sends_them_and_makes_the_editor_the_creator() {
    let f = fixture(&["read", "admin"]).await;
    let sub = holding_a_dropped_type(&f);
    let form = f.signed(concat!(
        "revision=1&shown_url=https%3A%2F%2Fhooks.example.test%2Florehub&shown_description=",
        "&shown_event_types=branch.pushed&shown_event_types=lock.changed",
        "&url=https%3A%2F%2Fhooks.example.test%2Florehub&description=",
        "&event_types=branch.pushed",
    ));
    let saved = f
        .post(&format!("/r/{REPO}/settings/webhooks/{sub}/update"), &form)
        .await;
    assert_eq!(saved.status(), StatusCode::SEE_OTHER);
    let sent = update_body(&f, &sub);
    assert_eq!(sent["event_types"], json!(["branch.pushed"]), "{sent}");
    assert!(sent["description"].is_null(), "{sent}");

    let mut state = f.gateway.state.lock().unwrap();
    let caller = state.reviews.caller_id.clone();
    let held = state.webhooks.subscription(&sub);
    assert_eq!(held["creator_id"], json!(caller));
    assert_eq!(held["event_types"], json!(["branch.pushed"]));
}
