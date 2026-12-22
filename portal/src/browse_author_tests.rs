//! The author handles the browse pages read through `lorehub.users` for a signed-in reader with a grant.

use axum::http::StatusCode;

use super::tests::{authored, hex, page, sig, signed_in_over, MARTA, MARTA_HANDLE, REPO, STALE};
use crate::fake_gateway::{Call, FakeGateway};
use crate::fake_issuer::FakeIssuer;
use crate::lore::SCAN_BOUND;

/// The pages that name a revision's author: history, revision, branches, folder and file.
fn authored_pages() -> [String; 5] {
    [
        format!("/r/{REPO}/history"),
        format!("/r/{REPO}/rev/{}", hex(&sig("m1"))),
        format!("/r/{REPO}/branches"),
        format!("/r/{REPO}"),
        format!("/r/{REPO}/blob/guide.md"),
    ]
}

/// The `lorehub.users` calls `gateway` took.
fn users_calls(gateway: &FakeGateway) -> Vec<Call> {
    gateway
        .calls()
        .into_iter()
        .filter(|c| c.path == format!("/lorehub/repositories/{REPO}/users"))
        .collect()
}

/// Opens each of [`authored_pages`] over [`authored`], through a gateway `lore_users` sets up: each answers 200 and
/// costs exactly one `lorehub.users` call for the one author, with the session's token; the body of each page.
async fn open_authored(lore_users: impl Fn(&mut crate::fake_gateway::State)) -> Vec<(String, String)> {
    let issuer = FakeIssuer::start().await;
    let fake = authored();
    let gateway = &FakeGateway::over(&fake);
    lore_users(&mut gateway.state.lock().unwrap());
    let (app, session, _) = signed_in_over(&issuer, &fake, gateway, SCAN_BOUND).await;
    let mut pages = Vec::new();
    for path in authored_pages() {
        let before = users_calls(gateway).len();
        let (status, body) = page(&app, &path, &session).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        let calls = users_calls(gateway);
        assert_eq!(calls.len(), before + 1, "{path}: one lorehub.users call per page");
        let call = calls.last().unwrap();
        assert_eq!(
            call.body,
            serde_json::json!({ "ids": [MARTA] }),
            "{path}: the distinct ids of the page"
        );
        assert!(
            call.bearer.as_deref().is_some_and(|b| b.starts_with("Bearer ")),
            "{path}: the session's token"
        );
        pages.push((path, body));
    }
    pages
}

#[tokio::test]
async fn every_page_naming_a_revisions_author_shows_the_handle_lore_users_answers() {
    let named = |state: &mut crate::fake_gateway::State| {
        state.users = vec![serde_json::json!({ "id": MARTA, "handle": MARTA_HANDLE, "display_name": "Marta" })];
    };
    for (path, body) in open_authored(named).await {
        assert!(body.contains(MARTA_HANDLE), "{path}: {body}");
        assert!(!body.contains(&MARTA[..8]), "{path}: no id once named: {body}");
    }
}

type Setup<'a> = &'a dyn Fn(&mut crate::fake_gateway::State);

#[tokio::test]
async fn an_author_lore_users_leaves_out_or_a_failed_call_shows_unknown_user_never_the_id() {
    let left_out = |_: &mut crate::fake_gateway::State| {};
    let failing = |state: &mut crate::fake_gateway::State| {
        state.users_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    };
    let setups: [(Setup, bool); 2] = [(&left_out, false), (&failing, true)];
    for (setup, partial) in setups {
        for (path, body) in open_authored(setup).await {
            assert!(body.contains(crate::views::UNKNOWN_USER), "{path}: {body}");
            assert!(
                !body.contains(&MARTA[..8]) && !body.contains(MARTA_HANDLE),
                "{path}: {body}"
            );
            assert_eq!(
                body.contains(STALE),
                partial,
                "only a failed lorehub.users call is partial: {path}: {body}"
            );
        }
    }
}
