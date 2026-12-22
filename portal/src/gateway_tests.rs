//! The gateway op client against a fake gateway: the headers every call sends, `lorehub.list` paged to
//! the end, each review op's request and the state it leaves, each refusing status as its error, and no secret in an
//! error's text.

use axum::http::StatusCode;
use lore_wire::lore::model::v1::Repository;
use serde_json::json;
use tonic::codegen::Bytes;

use super::inbox::{InboxFilter, Notification};
use super::review::{
    ListFilter, MergeRequestPage, MergeRevisionRef, NewComment, NewMergeRequest, NewRevisionComment, StateCounts,
    ViewedFile,
};
use super::{Gateway, OpError};
use crate::auth::Timeouts;
use crate::config;
use crate::fake_gateway::FakeGateway;
use crate::lore::fake_lore::FakeLore;
use crate::lore::RepositoryId;

pub(super) const API_KEY: &str = "portal-api-key-value";
pub(super) const BEARER: &str = "session-access-token";

fn repository(byte: u8, name: &str) -> Repository {
    Repository {
        id: Bytes::from(vec![byte; 16]),
        name: name.to_string(),
        ..Default::default()
    }
}

/// A client of a fake gateway over a fake loreserver holding `repositories`, and that gateway.
pub(super) async fn client(repositories: Vec<Repository>) -> (Gateway, FakeGateway) {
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
        assert_eq!(call.path, "/lorehub/repositories/list");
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
        assert_eq!(
            (
                listed.description.as_deref().unwrap_or_default(),
                listed.default_branch.as_str()
            ),
            ("the game", "dev")
        );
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
    assert!(listed
        .entries
        .iter()
        .all(|r| r.public && r.last_push_at.is_none() && r.locks.is_none()));
    assert!(!listed.cut);
    let calls = fake.calls();
    assert_eq!(calls.len(), 2, "{calls:?}");
    for call in &calls {
        assert_eq!(call.path, "/lorehub/public/repositories/list");
        assert_eq!(call.api_key.as_deref(), Some(API_KEY));
        assert_eq!(call.bearer, None);
        assert_eq!(call.body["limit"], 100);
    }
    assert_eq!(calls[1].body["cursor"], "2");
}

/// A status and whether an error is the one it maps to.
pub(super) type Case = (StatusCode, fn(&OpError) -> bool);

#[tokio::test]
async fn each_refusing_status_is_its_error_and_no_error_names_a_secret() {
    let cases: [Case; 7] = [
        (StatusCode::UNAUTHORIZED, |e| matches!(e, OpError::Unauthorized)),
        (
            StatusCode::FORBIDDEN,
            |e| matches!(e, OpError::Forbidden(text) if text == "LAST_OWNER"),
        ),
        (StatusCode::NOT_FOUND, |e| matches!(e, OpError::NotFound)),
        (
            StatusCode::BAD_REQUEST,
            |e| matches!(e, OpError::Invalid(text) if text == "LAST_OWNER"),
        ),
        (
            StatusCode::CONFLICT,
            |e| matches!(e, OpError::Conflict(text) if text == "LAST_OWNER"),
        ),
        (StatusCode::SERVICE_UNAVAILABLE, |e| {
            matches!(e, OpError::Unavailable(_))
        }),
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

/// The review ops through a fake gateway, the caller `Ann`, `Bob` a reviewer: each op's path, body, bearer and
/// API key, and the state the next read shows.
#[tokio::test]
async fn each_review_op_sends_its_path_and_body_as_the_user_and_the_next_read_shows_it() {
    let (gateway, fake) = client(Vec::new()).await;
    let review = gateway.review(BEARER);
    let labels = ["art".to_string()];
    let bob = ["Bob#5678".to_string()];
    let new = NewMergeRequest {
        repository: "r1",
        source_branch: FEATURE,
        target_branch: MAIN,
        title: "Add trees",
        description: "Forest pass",
        draft: true,
        labels: &labels,
        reviewers: &bob,
    };

    let created = review.create(&new).await.unwrap();
    assert!(
        created.draft && created.state == "open" && created.author_id == "user-ann",
        "{created:?}"
    );
    let id = created.id.as_str();
    assert!(review.ready(id).await.unwrap().state == "open");
    assert_eq!(
        review.edit(id, "Add pines", "Second pass").await.unwrap().title,
        "Add pines"
    );
    let reviewers = review.set_reviewers(id, &bob).await.unwrap();
    assert_eq!(
        (reviewers[0].handle.as_str(), reviewers[0].state.as_str()),
        ("Bob#5678", "requested")
    );
    let comment = NewComment {
        body: "Nice",
        file: "a.txt",
        line: 3,
        side: "new",
        revision: "",
        thread_root: "",
    };
    let root = review.comment(id, &comment).await.unwrap();
    let reply = NewComment {
        body: "Thanks",
        thread_root: &root.id,
        ..NewComment::default()
    };
    assert_eq!(review.comment(id, &reply).await.unwrap().thread_root, root.id);
    review.resolve(id, &root.id).await.unwrap();
    let revision = "c".repeat(64);
    review.viewed(id, "a.txt", &revision, true).await.unwrap();
    review.viewed(id, "b.txt", &revision, true).await.unwrap();
    review.viewed(id, "b.txt", &revision, false).await.unwrap();
    let viewed = review.viewed_files(id, "", 10).await.unwrap();
    assert_eq!(
        viewed.items,
        [ViewedFile {
            file: "a.txt".to_string(),
            revision: revision.clone()
        }]
    );
    fake.state.lock().unwrap().reviews.caller_id = "user-bob".to_string();
    let approval = review.review(id, "approve", "Ship it", "").await.unwrap();
    assert_eq!(
        (approval.handle.as_str(), approval.state.as_str()),
        ("Bob#5678", "approved")
    );

    let view = review.get(id, "", 50).await.unwrap();
    assert!(
        !view.merge_request.draft && view.merge_request.description == "Second pass",
        "{view:?}"
    );
    assert_eq!(
        (view.approvals, view.merge_request.comment_count, view.comments.len()),
        (1, 3, 3)
    );
    assert!(view.comments[0].resolved && view.comments[0].line == 3 && view.comments[0].side == "new");
    assert_eq!(view.comments[0].resolved_by_handle, "Ann#1234");
    assert_eq!(
        (view.comments[2].body.as_str(), view.comments[2].author_handle.as_str()),
        ("Ship it", "Bob#5678")
    );
    assert_eq!(approval.verdict_comment, "Ship it");
    assert_eq!(view.comments[0].author_handle, "Ann#1234");
    assert_eq!(review.close(id).await.unwrap().state, "closed");
    let filter = ListFilter {
        repository: "r1",
        state: "closed",
        ..ListFilter::default()
    };
    let page = review.list(&filter, "", 20).await.unwrap();
    assert_eq!(
        (page.items.len(), page.counts),
        (
            1,
            StateCounts {
                open: 0,
                merged: 0,
                closed: 1,
                draft: 0
            }
        )
    );
    assert_eq!(review.reopen(id).await.unwrap().state, "open");
    let timeline = review.timeline(id, "", 50).await.unwrap();
    let kinds: Vec<&str> = timeline.items.iter().map(|ev| ev.kind.as_str()).collect();
    assert_eq!(
        kinds,
        ["opened", "ready", "edited", "resolved", "reviewed", "closed", "reopened"]
    );
    assert_eq!(timeline.items[3].detail, "a.txt");
    assert_eq!(timeline.items[4].detail, "approve");
    assert_eq!(timeline.next_cursor, "");

    let calls = fake.calls();
    for call in &calls {
        assert_eq!(call.api_key.as_deref(), Some(API_KEY), "{call:?}");
        assert_eq!(
            call.bearer.as_deref(),
            Some(format!("Bearer {BEARER}").as_str()),
            "{call:?}"
        );
    }
    let at = |path: &str| format!("/review/merge-requests/{id}/{path}");
    let expected = [
        (
            "/review/merge-requests".to_string(),
            json!({
                "repository": "r1", "source_branch": FEATURE, "target_branch": MAIN, "title": "Add trees",
                "description": "Forest pass", "draft": 1, "labels": ["art"], "reviewers": ["Bob#5678"],
            }),
        ),
        (at("ready"), json!({})),
        (
            at("edit"),
            json!({ "title": "Add pines", "description": "Second pass" }),
        ),
        (at("reviewers"), json!({ "reviewers": ["Bob#5678"] })),
        (
            at("comments"),
            json!({
                "body": "Nice", "file": "a.txt", "line": 3, "side": "new", "revision": "", "thread_root": "",
            }),
        ),
        (
            at("comments"),
            json!({
                "body": "Thanks", "file": "", "line": 0, "side": "", "revision": "", "thread_root": root.id,
            }),
        ),
        (at("resolve"), json!({ "comment_id": root.id })),
        (
            at("viewed"),
            json!({ "file": "a.txt", "revision": revision, "viewed": 1 }),
        ),
        (
            at("viewed"),
            json!({ "file": "b.txt", "revision": revision, "viewed": 1 }),
        ),
        (
            at("viewed"),
            json!({ "file": "b.txt", "revision": revision, "viewed": 0 }),
        ),
        (at("viewed/list"), json!({ "cursor": "", "limit": 10 })),
        (
            at("review"),
            json!({ "verdict": "approve", "body": "Ship it", "head": "" }),
        ),
        (at("get"), json!({ "cursor": "", "limit": 50 })),
        (at("close"), json!({})),
        (
            "/review/merge-requests/list".to_string(),
            json!({
                "repository": "r1", "state": "closed", "author_id": "", "reviewer_id": "", "cursor": "", "limit": 20,
            }),
        ),
        (at("reopen"), json!({})),
        (at("timeline"), json!({ "cursor": "", "limit": 50 })),
    ];
    let taken: Vec<_> = calls.iter().map(|c| (c.path.clone(), c.body.clone())).collect();
    assert_eq!(taken, expected);
}

#[tokio::test]
async fn the_review_list_filters_counts_every_state_and_pages_newest_first() {
    let (gateway, fake) = client(Vec::new()).await;
    {
        let mut state = fake.state.lock().unwrap();
        let reviews = &mut state.reviews;
        let one = reviews.add("r1", A, MAIN, "one", "user-ann", "open");
        reviews.add("r1", &"b".repeat(32), MAIN, "two", "user-bob", "merged");
        reviews.add("r1", &"c".repeat(32), MAIN, "three", "user-ann", "closed");
        reviews.add("r1", &"d".repeat(32), MAIN, "four", "user-ann", "open");
        reviews.add("r2", &"e".repeat(32), MAIN, "five", "user-ann", "open");
        let named = json!({ "user_id": "user-bob", "handle": "Bob#5678", "state": "requested" });
        reviews
            .reviewers
            .insert(one["id"].as_str().unwrap().to_string(), vec![named]);
    }
    let review = gateway.review(BEARER);
    let titles = |page: &MergeRequestPage| page.items.iter().map(|m| m.title.clone()).collect::<Vec<_>>();

    let mine = ListFilter {
        repository: "r1",
        state: "open",
        author_id: "user-ann",
        ..ListFilter::default()
    };
    let first = review.list(&mine, "", 1).await.unwrap();
    assert_eq!(
        (titles(&first), first.counts),
        (
            vec!["four".to_string()],
            StateCounts {
                open: 2,
                merged: 0,
                closed: 1,
                draft: 0
            }
        )
    );
    let second = review.list(&mine, &first.next_cursor, 1).await.unwrap();
    assert_eq!(
        (titles(&second), second.next_cursor.as_str()),
        (vec!["one".to_string()], "")
    );
    let every = review.list(&ListFilter::default(), "", 0).await.unwrap();
    assert_eq!(
        (every.items.len(), every.counts),
        (
            5,
            StateCounts {
                open: 3,
                merged: 1,
                closed: 1,
                draft: 0
            }
        )
    );
    let asked = ListFilter {
        reviewer_id: "user-bob",
        ..ListFilter::default()
    };
    assert_eq!(titles(&review.list(&asked, "", 0).await.unwrap()), ["one"]);
}

/// Branch ids, as review keeps them.
const FEATURE: &str = "66666666666666666666666666666666";
const MAIN: &str = "00000000000000000000000000000000";
const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

/// Uuid text no merge request of the fake carries.
const MISSING: &str = "ffffffff-ffff-4fff-8fff-ffffffffffff";

/// Each review op called on merge request `id`, its answer dropped.
async fn every_review_op(gateway: &Gateway, id: &str) -> Vec<(&'static str, Result<(), OpError>)> {
    let review = gateway.review(BEARER);
    let new = NewMergeRequest {
        repository: "r1",
        source_branch: A,
        target_branch: MAIN,
        title: "t",
        ..Default::default()
    };
    vec![
        ("list", review.list(&ListFilter::default(), "", 0).await.map(drop)),
        ("get", review.get(id, "", 0).await.map(drop)),
        ("create", review.create(&new).await.map(drop)),
        ("ready", review.ready(id).await.map(drop)),
        ("edit", review.edit(id, "t", "").await.map(drop)),
        ("set_reviewers", review.set_reviewers(id, &[]).await.map(drop)),
        (
            "comment",
            review
                .comment(
                    id,
                    &NewComment {
                        body: "b",
                        ..Default::default()
                    },
                )
                .await
                .map(drop),
        ),
        ("resolve", review.resolve(id, "c").await),
        ("review", review.review(id, "approve", "", "").await.map(drop)),
        ("viewed", review.viewed(id, "f", &"c".repeat(64), true).await),
        ("viewed_files", review.viewed_files(id, "", 0).await.map(drop)),
        ("close", review.close(id).await.map(drop)),
        ("reopen", review.reopen(id).await.map(drop)),
        ("timeline", review.timeline(id, "", 0).await.map(drop)),
        (
            "by_merge_revisions",
            review
                .by_merge_revisions("00000000000000000000000000000000", &[])
                .await
                .map(drop),
        ),
        (
            "revision_comments",
            review
                .revision_comments("00000000000000000000000000000000", &"a".repeat(64), "", 0)
                .await
                .map(drop),
        ),
        (
            "comment_revision",
            review
                .comment_revision(
                    "00000000000000000000000000000000",
                    &"a".repeat(64),
                    &NewRevisionComment {
                        body: "b",
                        ..Default::default()
                    },
                )
                .await
                .map(drop),
        ),
    ]
}

#[tokio::test]
async fn each_refusing_status_of_every_review_op_is_its_error_and_no_error_names_a_secret() {
    let cases: [Case; 7] = [
        (StatusCode::UNAUTHORIZED, |e| matches!(e, OpError::Unauthorized)),
        (
            StatusCode::FORBIDDEN,
            |e| matches!(e, OpError::Forbidden(text) if text == "REASON"),
        ),
        (StatusCode::NOT_FOUND, |e| matches!(e, OpError::NotFound)),
        (
            StatusCode::BAD_REQUEST,
            |e| matches!(e, OpError::Invalid(text) if text == "REASON"),
        ),
        (
            StatusCode::CONFLICT,
            |e| matches!(e, OpError::Conflict(text) if text == "REASON"),
        ),
        (StatusCode::SERVICE_UNAVAILABLE, |e| {
            matches!(e, OpError::Unavailable(_))
        }),
        (StatusCode::INTERNAL_SERVER_ERROR, |e| matches!(e, OpError::Failed(_))),
    ];
    let (gateway, fake) = client(Vec::new()).await;
    for (status, expected) in cases {
        fake.state.lock().unwrap().status = Some((status, "REASON".to_string()));
        let answers = every_review_op(&gateway, MISSING).await;
        assert_eq!(answers.len(), 17);
        for (op, answer) in answers {
            let error = answer.unwrap_err();
            assert!(expected(&error), "{op} {status}: {error:?}");
            let text = format!("{error} {error:?}");
            assert!(!text.contains(API_KEY) && !text.contains(BEARER), "{text}");
        }
    }
    assert_eq!(fake.calls().len(), 7 * 17, "a refused op is called once, never retried");
}

#[tokio::test]
async fn the_review_ops_answer_the_rules_the_fake_keeps_as_their_errors() {
    let (gateway, fake) = client(Vec::new()).await;
    let review = gateway.review(BEARER);
    let (open, closed, theirs) = {
        let mut state = fake.state.lock().unwrap();
        let reviews = &mut state.reviews;
        let open = reviews.add("r1", A, MAIN, "open", "user-ann", "open");
        let closed = reviews.add("r1", &"b".repeat(32), MAIN, "closed", "user-ann", "closed");
        let theirs = reviews.add("r1", &"c".repeat(32), MAIN, "theirs", "user-bob", "open");
        (
            open["id"].as_str().unwrap().to_string(),
            closed["id"].as_str().unwrap().to_string(),
            theirs["id"].as_str().unwrap().to_string(),
        )
    };

    assert!(matches!(review.get("mr-none", "", 0).await, Err(OpError::NotFound)));
    assert!(matches!(review.get(MISSING, "", 0).await, Err(OpError::NotFound)));
    assert!(matches!(
        review.edit(&theirs, "t", "").await,
        Err(OpError::Forbidden(_))
    ));
    assert!(matches!(review.edit(&theirs, "", "").await, Err(OpError::Invalid(_))));
    assert!(matches!(
        review.review("mr-none", "maybe", "", "").await,
        Err(OpError::NotFound)
    ));
    assert!(matches!(
        review.review(MISSING, "maybe", "", "").await,
        Err(OpError::Invalid(_))
    ));
    assert!(matches!(
        review
            .comment(
                &closed,
                &NewComment {
                    body: "b",
                    ..Default::default()
                }
            )
            .await,
        Err(OpError::Conflict(_))
    ));
    let orphan = NewComment {
        body: "b",
        thread_root: "c-none",
        ..Default::default()
    };
    assert!(matches!(review.comment(&open, &orphan).await, Err(OpError::Invalid(_))));
    assert!(matches!(review.ready(&open).await, Err(OpError::Invalid(_))));
    assert!(matches!(
        review.review(&open, "approve", "", "").await,
        Err(OpError::Invalid(_))
    ));
    let again = NewMergeRequest {
        repository: "r1",
        source_branch: A,
        target_branch: MAIN,
        title: "t",
        ..Default::default()
    };
    assert!(matches!(review.create(&again).await, Err(OpError::Conflict(_))));
    let named = NewMergeRequest {
        source_branch: "feature",
        ..again
    };
    let error = review.create(&named).await.unwrap_err();
    assert!(
        matches!(&error, OpError::Invalid(text) if text == "source_branch must be 32 lowercase hex characters"),
        "{error:?}"
    );
    let upper = "A".repeat(32);
    let error = review
        .create(&NewMergeRequest {
            target_branch: &upper,
            ..again
        })
        .await
        .unwrap_err();
    assert!(
        matches!(&error, OpError::Invalid(text) if text == "target_branch must be 32 lowercase hex characters"),
        "{error:?}"
    );
    assert!(matches!(review.reopen(&open).await, Err(OpError::Conflict(_))));
    assert!(matches!(
        review.timeline("not-a-uuid", "", 0).await,
        Err(OpError::NotFound)
    ));
    assert!(matches!(review.timeline(MISSING, "", 0).await, Err(OpError::NotFound)));
    assert!(matches!(
        review.timeline(&open, "bad", 0).await,
        Err(OpError::Invalid(_))
    ));
    assert!(matches!(review.timeline(&open, "", -1).await, Err(OpError::Invalid(_))));
}

#[tokio::test]
async fn timeline_pages_events_and_rejects_unreadable_repository() {
    let (gateway, fake) = client(Vec::new()).await;
    let review = gateway.review(BEARER);
    let mr = {
        let mut state = fake.state.lock().unwrap();
        let mr = state.reviews.add("r1", A, MAIN, "tl", "user-ann", "open");
        let id = mr["id"].as_str().unwrap().to_string();
        state.reviews.timeline_events.insert(
            id.clone(),
            vec![
                json!({ "id": "e1", "kind": "opened", "actor_id": "user-ann", "actor_handle": "Ann#1234", "detail": "", "created_at": "2026-12-10T12:00:00Z" }),
                json!({ "id": "e2", "kind": "pushed", "actor_id": "", "actor_handle": "", "detail": "a".repeat(64), "created_at": "2026-12-10T12:01:00Z" }),
            ],
        );
        id
    };
    let first = review.timeline(&mr, "", 1).await.unwrap();
    assert_eq!(
        (
            first.items.len(),
            first.items[0].kind.as_str(),
            first.next_cursor.as_str()
        ),
        (1, "opened", "1")
    );
    let second = review.timeline(&mr, &first.next_cursor, 1).await.unwrap();
    assert_eq!(
        (
            second.items.len(),
            second.items[0].kind.as_str(),
            second.next_cursor.as_str()
        ),
        (1, "pushed", "")
    );
    fake.state.lock().unwrap().reviews.unreadable = vec!["r1".to_string()];
    assert!(matches!(review.timeline(&mr, "", 10).await, Err(OpError::NotFound)));
}

#[tokio::test]
async fn by_merge_revisions_returns_matched_refs_and_enforces_validation_and_unreadable() {
    let (gateway, fake) = client(Vec::new()).await;
    let review = gateway.review(BEARER);
    let repo = "0123456789abcdef0123456789abcdef";
    let rev1 = "1".repeat(64);
    let rev2 = "2".repeat(64);
    let id1 = {
        let mut state = fake.state.lock().unwrap();
        let mut mr = state.reviews.add(repo, A, MAIN, "merged one", "user-ann", "merged");
        mr["merge_revision"] = json!(rev1);
        *state.reviews.merge_requests.last_mut().unwrap() = mr.clone();
        mr["id"].as_str().unwrap().to_string()
    };

    let found = review
        .by_merge_revisions(repo, &[rev2.clone(), rev1.clone()])
        .await
        .unwrap();
    assert_eq!(
        found,
        [MergeRevisionRef {
            revision: rev1.clone(),
            merge_request_id: id1,
            number: 1,
            target_branch: MAIN.to_string()
        }]
    );
    assert!(matches!(
        review.by_merge_revisions("bad", std::slice::from_ref(&rev1)).await,
        Err(OpError::Invalid(_))
    ));
    assert!(matches!(
        review.by_merge_revisions(repo, &["bad".to_string()]).await,
        Err(OpError::Invalid(_))
    ));
    let over: Vec<String> = (0..51).map(|i| format!("{i:064x}")).collect();
    assert!(matches!(
        review.by_merge_revisions(repo, &over).await,
        Err(OpError::Invalid(_))
    ));
    fake.state.lock().unwrap().reviews.unreadable = vec![repo.to_string()];
    assert!(matches!(
        review.by_merge_revisions(repo, &[rev1]).await,
        Err(OpError::NotFound)
    ));
}

#[tokio::test]
async fn revision_comments_round_trip_paginate_reply_and_reject_invalid_or_unreadable() {
    let (gateway, fake) = client(Vec::new()).await;
    let review = gateway.review(BEARER);
    let repo = "0123456789abcdef0123456789abcdef";
    let rev = "a".repeat(64);
    let other_rev = "b".repeat(64);

    let general = review
        .comment_revision(
            repo,
            &rev,
            &NewRevisionComment {
                body: "Overall good",
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        (
            general.repository.as_str(),
            general.revision.as_str(),
            general.author_id.as_str(),
            general.author_handle.as_str(),
            general.body.as_str(),
            general.file.as_str(),
            general.line,
            general.side.as_str(),
            general.thread_root.as_str(),
        ),
        (
            repo,
            rev.as_str(),
            "user-ann",
            "Ann#1234",
            "Overall good",
            "",
            0,
            "",
            ""
        ),
    );

    let line = review
        .comment_revision(
            repo,
            &rev,
            &NewRevisionComment {
                body: "Check line",
                file: "src/a.txt",
                line: 10,
                side: "new",
                thread_root: "",
            },
        )
        .await
        .unwrap();
    let reply = review
        .comment_revision(
            repo,
            &rev,
            &NewRevisionComment {
                body: "Done",
                thread_root: &line.id,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(reply.thread_root, line.id);

    let p1 = review.revision_comments(repo, &rev, "", 2).await.unwrap();
    assert_eq!(
        (p1.items.len(), p1.items[0].id.as_str(), p1.next_cursor.as_str()),
        (2, general.id.as_str(), "2")
    );
    let p2 = review.revision_comments(repo, &rev, &p1.next_cursor, 2).await.unwrap();
    assert_eq!(
        (p2.items.len(), p2.items[0].id.as_str(), p2.next_cursor.as_str()),
        (1, reply.id.as_str(), "")
    );
    assert!(review
        .revision_comments(repo, &other_rev, "", 10)
        .await
        .unwrap()
        .items
        .is_empty());

    assert!(matches!(
        review.revision_comments("bad", &rev, "", 0).await,
        Err(OpError::Invalid(_))
    ));
    assert!(matches!(
        review.revision_comments(repo, "bad", "", 0).await,
        Err(OpError::Invalid(_))
    ));
    assert!(matches!(
        review.revision_comments(repo, &rev, "bad", 0).await,
        Err(OpError::Invalid(_))
    ));
    assert!(matches!(
        review.revision_comments(repo, &rev, "", -1).await,
        Err(OpError::Invalid(_))
    ));
    assert!(matches!(
        review
            .comment_revision(repo, &rev, &NewRevisionComment::default())
            .await,
        Err(OpError::Invalid(_))
    ));
    assert!(matches!(
        review
            .comment_revision(
                repo,
                &rev,
                &NewRevisionComment {
                    body: "x",
                    file: "a",
                    line: 1,
                    side: "both",
                    thread_root: ""
                },
            )
            .await,
        Err(OpError::Invalid(_))
    ));
    assert!(matches!(
        review
            .comment_revision(
                repo,
                &rev,
                &NewRevisionComment {
                    body: "x",
                    thread_root: &reply.id,
                    ..Default::default()
                },
            )
            .await,
        Err(OpError::Invalid(_))
    ));
    assert!(matches!(
        review
            .comment_revision(
                repo,
                &other_rev,
                &NewRevisionComment {
                    body: "x",
                    thread_root: &line.id,
                    ..Default::default()
                },
            )
            .await,
        Err(OpError::Invalid(_))
    ));

    fake.state.lock().unwrap().reviews.unreadable = vec![repo.to_string()];
    assert!(matches!(
        review.revision_comments(repo, &rev, "", 10).await,
        Err(OpError::NotFound)
    ));
    assert!(matches!(
        review
            .comment_revision(
                repo,
                &rev,
                &NewRevisionComment {
                    body: "x",
                    ..Default::default()
                }
            )
            .await,
        Err(OpError::NotFound)
    ));
}

#[tokio::test]
async fn an_anonymous_review_reads_the_public_ops_without_a_bearer_and_the_signed_in_one_the_user_ops() {
    let (gateway, fake) = client(Vec::new()).await;
    let (branch_a, branch_b) = (FEATURE, MAIN);
    let id = {
        let mut state = fake.state.lock().unwrap();
        let id = state.reviews.add("r1", branch_a, branch_b, "Add trees", ANN, "open")["id"]
            .as_str()
            .unwrap()
            .to_string();
        id
    };
    let anonymous = gateway.review_as(None);
    let filter = ListFilter {
        repository: "r1",
        ..ListFilter::default()
    };

    let page = anonymous.list(&filter, "", 10).await.unwrap();
    assert_eq!(
        (
            page.items.len(),
            page.items[0].author_id.as_str(),
            page.items[0].author_handle.as_str()
        ),
        (1, "", "Ann#1234")
    );
    let view = anonymous.get(&id, "", 10).await.unwrap();
    assert_eq!(view.merge_request.author_id, "");
    let timeline = anonymous.timeline(&id, "", 10).await.unwrap();
    assert_eq!(timeline.items.len(), 1);
    let calls = fake.calls();
    let paths: Vec<_> = calls.iter().map(|c| c.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "/review/public/merge-requests/list",
            format!("/review/public/merge-requests/{id}/get").as_str(),
            format!("/review/public/merge-requests/{id}/timeline").as_str(),
        ]
    );
    for call in &calls {
        assert_eq!(call.api_key.as_deref(), Some(API_KEY));
        assert_eq!(call.bearer, None, "{call:?}");
    }
    assert_eq!(
        calls[0].body,
        json!({ "repository": "r1", "state": "", "cursor": "", "limit": 10 })
    );

    let signed_in = gateway.review_as(Some(BEARER));
    signed_in.list(&filter, "", 10).await.unwrap();
    signed_in.get(&id, "", 10).await.unwrap();
    signed_in.timeline(&id, "", 10).await.unwrap();
    let calls = fake.calls();
    let paths: Vec<_> = calls[3..].iter().map(|c| c.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "/review/merge-requests/list",
            format!("/review/merge-requests/{id}/get").as_str(),
            format!("/review/merge-requests/{id}/timeline").as_str(),
        ]
    );
    for call in &calls[3..] {
        assert_eq!(call.bearer.as_deref(), Some(format!("Bearer {BEARER}").as_str()));
    }
}

#[tokio::test]
async fn an_anonymous_review_makes_no_call_for_a_write_or_a_user_filtered_list() {
    let (gateway, fake) = client(Vec::new()).await;
    let anonymous = gateway.review_as(None);
    let mine = ListFilter {
        repository: "r1",
        author_id: ANN,
        ..ListFilter::default()
    };
    let assigned = ListFilter {
        repository: "r1",
        reviewer_id: ANN,
        ..ListFilter::default()
    };
    for filter in [mine, assigned, ListFilter::default()] {
        let error = anonymous.list(&filter, "", 10).await.unwrap_err();
        assert!(matches!(error, OpError::Unauthorized), "{filter:?}: {error:?}");
    }
    assert!(matches!(
        anonymous.open_counts(&["r1".to_string()]).await,
        Err(OpError::Unauthorized)
    ));
    assert!(matches!(anonymous.close("mr").await, Err(OpError::Unauthorized)));
    assert!(matches!(anonymous.resolve("mr", "c").await, Err(OpError::Unauthorized)));
    assert!(matches!(anonymous.rules("r1").await, Err(OpError::Unauthorized)));
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
}

#[tokio::test]
async fn a_merge_request_id_stays_one_path_segment() {
    let (gateway, fake) = client(Vec::new()).await;
    let error = gateway.review(BEARER).get("a/../../lore b?", "", 0).await.unwrap_err();
    assert!(matches!(error, OpError::NotFound), "{error:?}");
    assert_eq!(
        fake.calls()[0].path,
        "/review/merge-requests/a%2F..%2F..%2Flore%20b%3F/get"
    );
    for id in ["", ".", ".."] {
        let error = gateway.review(BEARER).close(id).await.unwrap_err();
        assert!(matches!(error, OpError::NotFound), "{id:?}: {error:?}");
    }
    assert_eq!(fake.calls().len(), 1, "an id no segment carries is never sent");
}

/// The caller of the fake's inbox and of its locks.
const ANN: &str = "user-ann";
const BOB: &str = "user-bob";

fn lock(path: &str, owner_id: &str) -> serde_json::Value {
    json!({ "path": path, "owner_id": owner_id, "owner_handle": "", "locked_at": "2026-12-09T10:00:00Z" })
}

#[tokio::test]
async fn my_locks_sends_the_bearer_once_with_its_cursor_and_limit_and_pages_the_callers_locks() {
    let (gateway, fake) = client(Vec::new()).await;
    fake.state.lock().unwrap().locks = vec![lock("a.bin", ANN), lock("b.bin", BOB), lock("c.bin", ANN)];

    let first = gateway.my_locks(BEARER, "", 1).await.unwrap();
    let second = gateway.my_locks(BEARER, &first.next, 1).await.unwrap();

    assert_eq!((first.locks[0].path.as_str(), first.next.as_str()), ("a.bin", "1"));
    assert_eq!((second.locks[0].path.as_str(), second.next.as_str()), ("c.bin", ""));
    assert_eq!(second.locks[0].locked_at.as_deref(), Some("2026-12-09T10:00:00Z"));
    let calls = fake.calls();
    assert_eq!(calls.len(), 2, "{calls:?}");
    for (call, cursor) in calls.iter().zip(["", "1"]) {
        assert_eq!(call.path, "/lorehub/my-locks/list");
        assert_eq!(call.api_key.as_deref(), Some(API_KEY));
        assert_eq!(call.bearer.as_deref(), Some(format!("Bearer {BEARER}").as_str()));
        assert_eq!(call.body, json!({ "cursor": cursor, "limit": 1 }));
    }
}

fn activity_event(message: &str) -> serde_json::Value {
    json!({
        "repository": RepositoryId([1; 16]).hex(), "repository_name": "one", "kind": "pushed", "branch_name": "main",
        "at": "2026-12-17T10:00:00.000001Z", "actor_id": "user-agent", "actor_handle": "Bot#0001",
        "actor_kind": "agent", "agent_of_handle": "Ann#1234", "revision_number": 7, "revision_count": 2,
        "revisions_truncated": false, "message": message,
    })
}

#[tokio::test]
async fn activity_pins_and_the_pinned_list_send_their_paths_and_bodies_as_the_user_once() {
    let (gateway, fake) = client(vec![repository(1, "one"), repository(2, "two")]).await;
    fake.state.lock().unwrap().activity = vec![activity_event("Add trees"), activity_event("Add rocks")];
    let (one, two) = (RepositoryId([1; 16]), RepositoryId([2; 16]));

    let first = gateway.activity(BEARER, "", 1).await.unwrap();
    gateway.pin(BEARER, &one).await.unwrap();
    gateway.pin(BEARER, &two).await.unwrap();
    gateway.unpin(BEARER, &one).await.unwrap();
    let pinned = gateway.pinned(BEARER).await.unwrap();

    assert_eq!((first.items.len(), first.next.as_str()), (1, "1"));
    let event = &first.items[0];
    assert_eq!(
        (event.actor_kind.as_str(), event.agent_of_handle.as_deref()),
        ("agent", Some("Ann#1234"))
    );
    assert_eq!(
        (event.revision_number, event.message.as_deref()),
        (Some(7), Some("Add trees"))
    );
    let names: Vec<_> = pinned
        .iter()
        .map(|r| (r.id, r.name.as_str(), r.actions.len()))
        .collect();
    assert_eq!(names, [(two, "two", 0)]);
    let calls = fake.calls();
    for call in &calls {
        assert_eq!(call.api_key.as_deref(), Some(API_KEY), "{call:?}");
        assert_eq!(
            call.bearer.as_deref(),
            Some(format!("Bearer {BEARER}").as_str()),
            "{call:?}"
        );
    }
    let taken: Vec<_> = calls.iter().map(|c| (c.path.clone(), c.body.clone())).collect();
    let expected = [
        ("/lorehub/activity".to_string(), json!({ "cursor": "", "limit": 1 })),
        (format!("/lorehub/repositories/{}/pin", one.hex()), json!({})),
        (format!("/lorehub/repositories/{}/pin", two.hex()), json!({})),
        (format!("/lorehub/repositories/{}/unpin", one.hex()), json!({})),
        ("/lorehub/pins/list".to_string(), json!({})),
    ];
    assert_eq!(taken, expected);
}

#[tokio::test]
async fn each_refusing_status_of_activity_and_the_pin_ops_is_its_error() {
    let (gateway, fake) = client(vec![repository(1, "one")]).await;
    {
        let mut state = fake.state.lock().unwrap();
        state.activity_status = Some((StatusCode::SERVICE_UNAVAILABLE, String::new()));
        state.pinned_status = Some((StatusCode::UNAUTHORIZED, String::new()));
        state.pin_status = Some((StatusCode::BAD_REQUEST, "pin limit reached".to_string()));
        state.review_activity_status = Some((StatusCode::SERVICE_UNAVAILABLE, String::new()));
    }
    let one = RepositoryId([1; 16]);

    assert!(matches!(
        gateway.activity(BEARER, "", 30).await,
        Err(OpError::Unavailable(_))
    ));
    assert!(matches!(gateway.pinned(BEARER).await, Err(OpError::Unauthorized)));
    assert!(matches!(gateway.pin(BEARER, &one).await, Err(OpError::Invalid(reason)) if reason == "pin limit reached"));
    assert!(matches!(gateway.unpin(BEARER, &one).await, Err(OpError::Invalid(_))));
    assert!(matches!(
        gateway.review(BEARER).activity("", 30).await,
        Err(OpError::Unavailable(_))
    ));
    assert_eq!(fake.calls().len(), 5);
    fake.state.lock().unwrap().pin_status = None;
    let unknown = RepositoryId([9; 16]);
    assert!(matches!(gateway.pin(BEARER, &unknown).await, Err(OpError::NotFound)));
}

#[tokio::test]
async fn review_activity_and_a_list_with_review_state_send_their_bodies_and_read_the_answers() {
    let (gateway, fake) = client(Vec::new()).await;
    let id = {
        let mut state = fake.state.lock().unwrap();
        let reviews = &mut state.reviews;
        let id = reviews.add("r1", A, MAIN, "one", ANN, "open")["id"]
            .as_str()
            .unwrap()
            .to_string();
        let approved = json!({ "user_id": BOB, "handle": "Bob#5678", "state": "approved", "current": true });
        reviews.reviewers.insert(id.clone(), vec![approved]);
        reviews.activity = vec![json!({
            "merge_request_id": id, "number": 1, "title": "one", "repository": "r1", "kind": "reviewed",
            "verdict": "approve", "actor_id": "user-agent", "actor_handle": "Bot#0001", "actor_kind": "agent",
            "agent_of_handle": "Bob#5678", "at": "2026-12-17T10:00:00Z",
        })];
        id
    };
    let review = gateway.review(BEARER);
    let plain = ListFilter {
        repository: "r1",
        ..ListFilter::default()
    };
    let stated = ListFilter {
        with_review_state: true,
        ..plain
    };

    let activity = review.activity("", 30).await.unwrap();
    let without = review.list(&plain, "", 10).await.unwrap();
    let with = review.list(&stated, "", 10).await.unwrap();
    let view = review.get(&id, "", 10).await.unwrap();

    assert_eq!((activity.items.len(), activity.next_cursor.as_str()), (1, ""));
    let event = &activity.items[0];
    assert_eq!(
        (event.kind.as_str(), event.verdict.as_str(), event.number),
        ("reviewed", "approve", 1)
    );
    assert_eq!(
        (event.actor_kind.as_str(), event.agent_of_handle.as_deref()),
        ("agent", Some("Bob#5678"))
    );
    assert!(without.review_states.is_empty());
    assert_eq!(with.review_states.len(), 1);
    let state = &with.review_states[0];
    assert_eq!((state.merge_request_id.as_str(), state.approvals), (id.as_str(), 1));
    assert_eq!(
        (state.reviewers.clone(), state.merge_allowed),
        (view.reviewers, view.merge_allowed)
    );
    let bodies: Vec<_> = fake
        .calls()
        .iter()
        .take(3)
        .map(|c| (c.path.clone(), c.body.clone()))
        .collect();
    let list = |flag: Option<bool>| {
        let mut body = json!({
            "repository": "r1", "state": "", "author_id": "", "reviewer_id": "", "cursor": "", "limit": 10,
        });
        if let Some(flag) = flag {
            body["with_review_state"] = json!(flag);
        }
        ("/review/merge-requests/list".to_string(), body)
    };
    assert_eq!(
        bodies,
        [
            ("/review/activity".to_string(), json!({ "cursor": "", "limit": 30 })),
            list(None),
            list(Some(true))
        ]
    );
}

#[tokio::test]
async fn the_fake_activity_ops_and_public_list_answer_as_their_contracts_do() {
    let (gateway, fake) = client(Vec::new()).await;
    {
        let mut state = fake.state.lock().unwrap();
        state.activity = (0..60).map(|i| activity_event(&format!("m{i}"))).collect();
        let id = state.reviews.add("r1", A, MAIN, "one", ANN, "open")["id"]
            .as_str()
            .unwrap()
            .to_string();
        let event = json!({
            "merge_request_id": id, "number": 1, "title": "one", "repository": "r1", "kind": "opened", "verdict": "",
            "actor_id": ANN, "actor_handle": "Ann#1234", "actor_kind": "person", "at": "2026-12-17T10:00:00Z",
        });
        state.reviews.activity = vec![event; 60];
    }

    assert_eq!(
        gateway.activity(BEARER, "", 80).await.unwrap().items.len(),
        50,
        "lorehub clamps to 50"
    );
    let malformed = gateway.activity(BEARER, "x", 10).await;
    assert!(
        matches!(&malformed, Err(OpError::Invalid(reason)) if reason == "lorehub: malformed cursor"),
        "{malformed:?}"
    );
    let zero = gateway.activity(BEARER, "", 0).await;
    assert!(
        matches!(&zero, Err(OpError::Invalid(reason)) if reason == "lorehub: zero limit"),
        "{zero:?}"
    );

    let review = gateway.review(BEARER);
    assert_eq!(
        review.activity("", 80).await.unwrap().items.len(),
        50,
        "MAX_ACTIVITY_LIMIT clamps"
    );
    assert_eq!(
        review.activity("", 0).await.unwrap().items.len(),
        50,
        "0 reads DEFAULT_PAGE_LIMIT"
    );
    let negative = review.activity("", -1).await;
    assert!(
        matches!(&negative, Err(OpError::Invalid(reason)) if reason == "limit must not be negative"),
        "{negative:?}"
    );

    let asked = json!({ "repository": "r1", "state": "", "cursor": "", "limit": 10, "with_review_state": true });
    let public: serde_json::Value = gateway
        .call("review/public/merge-requests/list", None, &asked)
        .await
        .unwrap();
    assert_eq!(public["items"].as_array().map(Vec::len), Some(1), "{public}");
    assert!(
        public.get("review_states").is_none(),
        "publicList never carries the review state: {public}"
    );
}

/// Ann's inbox: r1 requested (unread), r2 commented (unread), r1 commented (unread), r1 merged (read); Bob's one row.
fn fill_inbox(fake: &FakeGateway) {
    let mut state = fake.state.lock().unwrap();
    let inbox = &mut state.inbox;
    inbox.add(ANN, "review.requested", "r1", "one", false);
    inbox.add(ANN, "review.commented", "r2", "two", false);
    inbox.add(ANN, "review.commented", "r1", "three", false);
    inbox.add(ANN, "review.merged", "r1", "four", true);
    inbox.add(BOB, "review.requested", "r1", "bob's", false);
}

fn titles(items: &[Notification]) -> Vec<&str> {
    items.iter().map(|n| n.title.as_str()).collect()
}

#[tokio::test]
async fn each_inbox_op_sends_its_path_and_body_as_the_user_once() {
    let (gateway, fake) = client(Vec::new()).await;
    fill_inbox(&fake);
    let inbox = gateway.inbox(BEARER);

    let filter = InboxFilter {
        unread_only: true,
        repository: "r1",
        kind: "review.commented",
    };
    let page = inbox.list(&filter, "", 10).await.unwrap();
    let id = page.items[0].id.clone();
    inbox.mark_read(&id).await.unwrap();
    inbox
        .mark_all_read(
            &page.newest,
            &InboxFilter {
                repository: "r1",
                ..InboxFilter::default()
            },
        )
        .await
        .unwrap();
    inbox.mark_read("a/b c").await.unwrap_err();

    let calls = fake.calls();
    for call in &calls {
        assert_eq!(call.api_key.as_deref(), Some(API_KEY), "{call:?}");
        assert_eq!(
            call.bearer.as_deref(),
            Some(format!("Bearer {BEARER}").as_str()),
            "{call:?}"
        );
    }
    let taken: Vec<_> = calls.iter().map(|c| (c.path.clone(), c.body.clone())).collect();
    let expected = [
        (
            "/notifications/list".to_string(),
            json!({
                "cursor": "", "limit": 10, "unread_only": 1, "repository": "r1", "kind": "review.commented",
            }),
        ),
        (format!("/notifications/{id}/read"), json!({})),
        (
            "/notifications/read".to_string(),
            json!({ "up_to": page.newest, "repository": "r1", "kind": "" }),
        ),
        ("/notifications/a%2Fb%20c/read".to_string(), json!({})),
    ];
    assert_eq!(taken, expected);
    assert_eq!(
        (
            page.items[0].title.as_str(),
            page.items[0].kind.as_str(),
            page.items[0].repository.as_str()
        ),
        ("three", "review.commented", "r1")
    );
}

#[tokio::test]
async fn the_inbox_list_filters_pages_newest_first_and_counts_every_unread_row_of_the_caller() {
    let (gateway, fake) = client(Vec::new()).await;
    fill_inbox(&fake);
    let inbox = gateway.inbox(BEARER);
    let all = InboxFilter::default();

    let first = inbox.list(&all, "", 3).await.unwrap();
    assert_eq!((titles(&first.items), first.unread), (vec!["four", "three", "two"], 3));
    assert!(!first.next_cursor.is_empty() && !first.items[0].read_at.is_empty() && first.items[1].read_at.is_empty());
    let last = inbox.list(&all, &first.next_cursor, 3).await.unwrap();
    assert_eq!((titles(&last.items), last.next_cursor.as_str()), (vec!["one"], ""));
    let default_limit = inbox.list(&all, "", 0).await.unwrap();
    assert_eq!(default_limit.items.len(), 4);

    let unread = inbox
        .list(
            &InboxFilter {
                unread_only: true,
                ..all
            },
            "",
            0,
        )
        .await
        .unwrap();
    assert_eq!(titles(&unread.items), ["three", "two", "one"]);
    let by_repository = inbox
        .list(
            &InboxFilter {
                repository: "r2",
                ..all
            },
            "",
            0,
        )
        .await
        .unwrap();
    assert_eq!((titles(&by_repository.items), by_repository.unread), (vec!["two"], 3));
    let by_kind = inbox
        .list(
            &InboxFilter {
                kind: "review.merged",
                ..all
            },
            "",
            0,
        )
        .await
        .unwrap();
    assert_eq!(titles(&by_kind.items), ["four"]);
    let both = InboxFilter {
        unread_only: true,
        repository: "r1",
        kind: "review.commented",
    };
    assert_eq!(titles(&inbox.list(&both, "", 0).await.unwrap().items), ["three"]);
    let empty = inbox
        .list(
            &InboxFilter {
                repository: "r9",
                ..all
            },
            "",
            0,
        )
        .await
        .unwrap();
    assert_eq!((empty.items.len(), empty.newest.as_str()), (0, ""));

    fake.state.lock().unwrap().reviews.caller_id = BOB.to_string();
    let bob = inbox.list(&all, "", 0).await.unwrap();
    assert_eq!((titles(&bob.items), bob.unread), (vec!["bob's"], 1));
}

#[tokio::test]
async fn mark_all_read_stamps_only_unread_rows_at_or_below_newest_that_the_filters_keep() {
    let (gateway, fake) = client(Vec::new()).await;
    fill_inbox(&fake);
    let inbox = gateway.inbox(BEARER);
    let r1 = InboxFilter {
        repository: "r1",
        ..InboxFilter::default()
    };

    let shown = inbox.list(&r1, "", 0).await.unwrap();
    fake.state
        .lock()
        .unwrap()
        .inbox
        .add(ANN, "review.commented", "r1", "arrived later", false);
    inbox.mark_all_read(&shown.newest, &r1).await.unwrap();

    let after = inbox.list(&InboxFilter::default(), "", 0).await.unwrap();
    let state: Vec<(&str, bool)> = after
        .items
        .iter()
        .map(|n| (n.title.as_str(), n.read_at.is_empty()))
        .collect();
    assert_eq!(
        state,
        [
            ("arrived later", true),
            ("four", false),
            ("three", false),
            ("two", true),
            ("one", false)
        ]
    );
    assert_eq!(after.unread, 2);
    let first_read = shown.items[0].read_at.clone();
    assert_eq!(after.items[1].read_at, first_read, "a row already read keeps its stamp");
    fake.state.lock().unwrap().reviews.caller_id = BOB.to_string();
    assert_eq!(
        inbox.list(&InboxFilter::default(), "", 0).await.unwrap().unread,
        1,
        "another user's row is not stamped"
    );
}

#[tokio::test]
async fn the_inbox_answers_the_rules_the_module_keeps_as_their_errors() {
    let (gateway, fake) = client(Vec::new()).await;
    fill_inbox(&fake);
    let inbox = gateway.inbox(BEARER);
    let all = InboxFilter::default();
    let ours = inbox.list(&all, "", 0).await.unwrap().items[1].id.clone();
    let bobs = fake
        .state
        .lock()
        .unwrap()
        .inbox
        .add(BOB, "review.merged", "r1", "bob's second", false)["id"]
        .as_str()
        .unwrap()
        .to_string();

    assert!(matches!(inbox.list(&all, "", -1).await, Err(OpError::Invalid(_))));
    assert!(matches!(inbox.list(&all, "garbage", 0).await, Err(OpError::Invalid(_))));
    assert!(matches!(inbox.mark_all_read("", &all).await, Err(OpError::Invalid(_))));
    assert!(matches!(
        inbox.mark_all_read("garbage", &all).await,
        Err(OpError::Invalid(_))
    ));
    assert!(matches!(inbox.mark_read("not-a-uuid").await, Err(OpError::NotFound)));
    assert!(matches!(
        inbox.mark_read("ffffffff-ffff-4fff-8fff-ffffffffffff").await,
        Err(OpError::NotFound)
    ));
    assert!(
        matches!(inbox.mark_read(&bobs).await, Err(OpError::NotFound)),
        "another user's row is NotFound, never Forbidden"
    );
    inbox.mark_read(&ours).await.unwrap();
    inbox.mark_read(&ours).await.unwrap();
    let read = inbox.list(&all, "", 0).await.unwrap();
    assert_eq!(read.unread, 2);
}

/// Each inbox op and `lorehub.myLocks` called once, its answer dropped.
async fn every_inbox_op(gateway: &Gateway) -> Vec<(&'static str, Result<(), OpError>)> {
    let inbox = gateway.inbox(BEARER);
    let all = InboxFilter::default();
    vec![
        ("my_locks", gateway.my_locks(BEARER, "", 0).await.map(drop)),
        ("list", inbox.list(&all, "", 0).await.map(drop)),
        (
            "mark_read",
            inbox.mark_read("00000000-0000-4000-9000-000000000001").await,
        ),
        ("mark_all_read", inbox.mark_all_read("n1", &all).await),
    ]
}

#[tokio::test]
async fn each_refusing_status_of_the_inbox_ops_and_my_locks_is_its_error_and_none_is_retried() {
    let cases: [Case; 7] = [
        (StatusCode::UNAUTHORIZED, |e| matches!(e, OpError::Unauthorized)),
        (
            StatusCode::FORBIDDEN,
            |e| matches!(e, OpError::Forbidden(text) if text == "REASON"),
        ),
        (StatusCode::NOT_FOUND, |e| matches!(e, OpError::NotFound)),
        (
            StatusCode::BAD_REQUEST,
            |e| matches!(e, OpError::Invalid(text) if text == "REASON"),
        ),
        (
            StatusCode::CONFLICT,
            |e| matches!(e, OpError::Conflict(text) if text == "REASON"),
        ),
        (StatusCode::SERVICE_UNAVAILABLE, |e| {
            matches!(e, OpError::Unavailable(_))
        }),
        (StatusCode::INTERNAL_SERVER_ERROR, |e| matches!(e, OpError::Failed(_))),
    ];
    let (gateway, fake) = client(Vec::new()).await;
    for (status, expected) in cases {
        fake.state.lock().unwrap().status = Some((status, "REASON".to_string()));
        let answers = every_inbox_op(&gateway).await;
        assert_eq!(answers.len(), 4);
        for (op, answer) in answers {
            let error = answer.unwrap_err();
            assert!(expected(&error), "{op} {status}: {error:?}");
            let text = format!("{error} {error:?}");
            assert!(!text.contains(API_KEY) && !text.contains(BEARER), "{text}");
        }
    }
    assert_eq!(fake.calls().len(), 7 * 4, "a refused op is called once, never retried");
}

#[tokio::test]
async fn a_notification_id_stays_one_path_segment() {
    let (gateway, fake) = client(Vec::new()).await;
    let error = gateway.inbox(BEARER).mark_read("a/../../lore b?").await.unwrap_err();
    assert!(matches!(error, OpError::NotFound), "{error:?}");
    assert_eq!(fake.calls()[0].path, "/notifications/a%2F..%2F..%2Flore%20b%3F/read");
    for id in ["", ".", ".."] {
        let error = gateway.inbox(BEARER).mark_read(id).await.unwrap_err();
        assert!(matches!(error, OpError::NotFound), "{id:?}: {error:?}");
    }
    assert_eq!(fake.calls().len(), 1, "an id no segment carries is never sent");
}
