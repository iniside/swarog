//! The gateway op client against a fake gateway: the headers every call sends, `lore.list` paged to
//! the end, each refusing status as its error, and no secret in an error's text.

use axum::http::StatusCode;
use lore_wire::lore::model::v1::Repository;
use tonic::codegen::Bytes;

use super::{Gateway, OpError};
use crate::auth::Timeouts;
use crate::config;
use crate::fake_gateway::FakeGateway;
use crate::lore::fake_lore::FakeLore;
use crate::lore::RepositoryId;

const API_KEY: &str = "portal-api-key-value";
const BEARER: &str = "session-access-token";

fn repository(byte: u8, name: &str) -> Repository {
    Repository { id: Bytes::from(vec![byte; 16]), name: name.to_string(), ..Default::default() }
}

/// A client of a fake gateway over a fake loreserver holding `repositories`, and that gateway.
async fn client(repositories: Vec<Repository>) -> (Gateway, FakeGateway) {
    let lore = FakeLore::default();
    lore.state.lock().unwrap().repositories = repositories;
    let fake = FakeGateway::over(&lore);
    let mut vars = crate::tests::complete();
    vars.insert(config::GATEWAY_URL, format!("http://{}", fake.serve().await));
    let config = crate::tests::load(&vars).unwrap();
    (Gateway::new(&config, Timeouts::DEFAULT).unwrap(), fake)
}

#[tokio::test]
async fn the_list_sends_the_api_key_and_the_bearer_on_every_page_and_reads_to_the_end() {
    let (gateway, fake) = client(vec![repository(1, "one"), repository(2, "two"), repository(3, "three")]).await;
    fake.state.lock().unwrap().page = 2;

    let listed = gateway.repositories(BEARER).await.unwrap();

    let names: Vec<_> = listed.entries.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["one", "two", "three"]);
    assert_eq!(listed.entries[0].id, RepositoryId([1; 16]));
    assert!(!listed.cut);
    assert!(listed.entries.iter().all(|r| r.default_branch.is_empty() && !r.public));
    let calls = fake.calls();
    assert_eq!(calls.len(), 2, "{calls:?}");
    for call in &calls {
        assert_eq!(call.path, "/lore/repositories/list");
        assert_eq!(call.api_key.as_deref(), Some(API_KEY));
        assert_eq!(call.bearer.as_deref(), Some(format!("Bearer {BEARER}").as_str()));
        assert_eq!(call.body["limit"], 100);
    }
    assert_eq!(calls[0].body["cursor"], "");
    assert_eq!(calls[1].body["cursor"], "2");
}

#[tokio::test]
async fn both_lists_carry_what_lore_keeps_of_each_repository() {
    let (gateway, fake) = client(vec![repository(1, "one")]).await;
    let row = serde_json::json!({
        "description": "the game",
        "default_branch": "dev",
        "last_push_at": "2026-12-09T10:00:00Z",
        "last_push_handle": "Ann#1234",
        "locks": 3,
    });
    fake.state.lock().unwrap().row = row.as_object().unwrap().clone();
    fake.lore.state.lock().unwrap().public = vec![repository(2, "two")];

    let mine = gateway.repositories(BEARER).await.unwrap();
    let public = gateway.public_repositories().await.unwrap();

    for (listed, id, is_public) in [(&mine.entries[0], 1, false), (&public.entries[0], 2, true)] {
        assert_eq!(listed.id, RepositoryId([id; 16]));
        assert_eq!((listed.description.as_str(), listed.default_branch.as_str()), ("the game", "dev"));
        assert_eq!(listed.last_push_at.as_deref(), Some("2026-12-09T10:00:00Z"));
        assert_eq!(listed.last_push_handle.as_deref(), Some("Ann#1234"));
        assert_eq!((listed.locks, listed.public), (Some(3), is_public));
    }
    assert_eq!(mine.entries[0].actions, ["read"]);
    assert!(public.entries[0].actions.is_empty());
}

#[tokio::test]
async fn the_public_list_sends_the_api_key_alone_on_every_page_and_marks_every_row_public() {
    let (gateway, fake) = client(Vec::new()).await;
    fake.lore.state.lock().unwrap().public = vec![repository(1, "one"), repository(2, "two"), repository(3, "three")];
    fake.state.lock().unwrap().page = 2;

    let listed = gateway.public_repositories().await.unwrap();

    let names: Vec<_> = listed.entries.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["one", "two", "three"]);
    assert!(listed.entries.iter().all(|r| r.public && r.last_push_at.is_none() && r.locks.is_none()));
    assert!(!listed.cut);
    let calls = fake.calls();
    assert_eq!(calls.len(), 2, "{calls:?}");
    for call in &calls {
        assert_eq!(call.path, "/lore/public/repositories/list");
        assert_eq!(call.api_key.as_deref(), Some(API_KEY));
        assert_eq!(call.bearer, None);
        assert_eq!(call.body["limit"], 100);
    }
    assert_eq!(calls[1].body["cursor"], "2");
}

/// A status and whether an error is the one it maps to.
type Case = (StatusCode, fn(&OpError) -> bool);

#[tokio::test]
async fn each_refusing_status_is_its_error_and_no_error_names_a_secret() {
    let cases: [Case; 7] = [
        (StatusCode::UNAUTHORIZED, |e| matches!(e, OpError::Unauthorized)),
        (StatusCode::FORBIDDEN, |e| matches!(e, OpError::Forbidden(text) if text == "LAST_OWNER")),
        (StatusCode::NOT_FOUND, |e| matches!(e, OpError::NotFound)),
        (StatusCode::BAD_REQUEST, |e| matches!(e, OpError::Invalid(text) if text == "LAST_OWNER")),
        (StatusCode::CONFLICT, |e| matches!(e, OpError::Conflict(text) if text == "LAST_OWNER")),
        (StatusCode::SERVICE_UNAVAILABLE, |e| matches!(e, OpError::Unavailable(_))),
        (StatusCode::INTERNAL_SERVER_ERROR, |e| matches!(e, OpError::Failed(_))),
    ];
    for (status, expected) in cases {
        let (gateway, fake) = client(vec![repository(1, "one")]).await;
        fake.state.lock().unwrap().status = Some((status, "LAST_OWNER".to_string()));
        let error = gateway.repositories(BEARER).await.unwrap_err();
        assert!(expected(&error), "{status}: {error:?}");
        let text = format!("{error} {error:?}");
        assert!(!text.contains(API_KEY) && !text.contains(BEARER), "{text}");
    }
}

#[tokio::test]
async fn a_gateway_that_takes_no_connection_is_unavailable() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let mut vars = crate::tests::complete();
    vars.insert(config::GATEWAY_URL, format!("http://{addr}"));
    let gateway = Gateway::new(&crate::tests::load(&vars).unwrap(), Timeouts::DEFAULT).unwrap();
    let error = gateway.repositories(BEARER).await.unwrap_err();
    assert!(matches!(error, OpError::Unavailable(_)), "{error:?}");
    let text = format!("{error} {error:?}");
    assert!(!text.contains(API_KEY) && !text.contains(BEARER), "{text}");
}
