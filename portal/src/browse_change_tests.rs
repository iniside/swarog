//! A new file, a deleted one and a change for a new branch: what is sent, and what the page says and keeps.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use lore_wire::lore::model::v1::Branch;
use lore_wire::lore::thin_client::v1::NodeType;
use serde_json::{json, Value};
use tokio::sync::Semaphore;
use tonic::codegen::Bytes;
use tower::ServiceExt as _;

use super::tests::{area, content, field, fixture, fixture_with, has, input, Fixture, HEAD, NEXT};
use super::{suggested, titled, MAX_TITLE_BYTES};
use crate::browse_pages::tests::{hex, page, stored, typed, REPO};
use crate::fake_issuer::Faults;
use crate::limits::MAX_CHANGE_BYTES;

const ID: &str = "0123456789abcdef0123456789abcdef";

fn at(route: &str) -> String {
    format!("/r/{REPO}/{route}")
}

/// The form of `fields` for the branch `main` at [`HEAD`], for the new branch [`ID`] unless they say `where`.
fn form(f: &Fixture, fields: &[(&str, &str)]) -> String {
    let mut all = vec![
        ("csrf", f.session.csrf.clone()),
        ("branch", "main".to_string()),
        ("head", hex(&HEAD)),
        ("id", ID.to_string()),
    ];
    if !fields.iter().any(|(name, _)| *name == "where") {
        all.push(("where", "new".to_string()));
    }
    all.extend(fields.iter().map(|(name, value)| (*name, value.to_string())));
    let all: Vec<String> = all
        .iter()
        .map(|(name, value)| format!("{name}={}", field(value)))
        .collect();
    all.join("&")
}

fn edited<'a>(text: &'a str, name: &'a str) -> [(&'a str, &'a str); 6] {
    [
        ("text", text),
        ("message", "Edit it"),
        ("name", name),
        ("target", "main"),
        ("title", "A title"),
        ("description", "Why"),
    ]
}

fn added<'a>(path: &'a str, text: &'a str) -> [(&'a str, &'a str); 4] {
    [("where", "here"), ("path", path), ("text", text), ("message", "")]
}

const DELETED: [(&str, &str); 2] = [("where", "here"), ("message", "Delete it")];

fn opened() -> String {
    json!({ "state": "opened", "merge_request_id": "mr-1", "number": 4 }).to_string()
}

fn refused(refusal: Value) -> String {
    json!({ "state": "refused", "refusal": refusal }).to_string()
}

fn proposed(f: &Fixture) -> Vec<Value> {
    let calls = f.gateway.calls().into_iter();
    calls.filter(|c| c.path == "/review/changes").map(|c| c.body).collect()
}

/// Gives the repository a second branch, `name`, at the head `latest`.
fn branched(f: &Fixture, id: &[u8], name: &str, latest: [u8; 32]) {
    f.lore.state.lock().unwrap().branches.push(Branch {
        id: Bytes::copy_from_slice(id),
        name: name.to_string(),
        latest: Bytes::copy_from_slice(&latest),
        ..Branch::default()
    });
}

#[tokio::test]
async fn a_change_goes_to_a_new_branch_unless_the_person_picks_the_viewed_one() {
    let f = fixture(b"one\r\n").await;
    branched(&f, b"other-id", "edit/a-b", NEXT);
    f.answers(StatusCode::OK, &opened());
    let (_, body) = page(&f.app, &at("edit/a%20b.txt"), &f.cookie).await;
    has(
        &body,
        &[
            r#"value="new" checked"#,
            r#"<option value="main" selected>"#,
            r#"<option value="edit&#x2f;a-b">"#,
        ],
    );
    assert!(!body.contains(r#"value="here" checked"#));
    assert_eq!(input(&body, "name"), "edit&#x2f;a-b-2", "the first name is taken");
    assert_eq!(input(&body, "title"), "Edit a b.txt");
    let id = input(&body, "id").to_string();
    assert_eq!(id.len(), 32);
    let (_, again) = page(&f.app, &at("edit/a%20b.txt"), &f.cookie).await;
    assert_ne!(input(&again, "id"), id, "each form has a branch id of its own");

    let (status, location, body) = f
        .send(&at("edit/a%20b.txt"), form(&f, &edited("two\r\n", "edit/mine")))
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    assert_eq!(location, Some(at("mr/mr-1")));
    let sent = proposed(&f);
    assert_eq!(sent.len(), 1);
    let change = &sent[0]["change"];
    for (name, value) in [
        ("repository", REPO),
        ("branch", ID),
        ("name", "edit/mine"),
        ("parent", &hex(b"main-id")),
        ("start", &hex(&HEAD)),
        ("target_branch", &hex(b"main-id")),
        ("title", "A title"),
        ("description", "Why"),
        ("message", "Edit it"),
    ] {
        assert_eq!(change[name], value, "{name}");
    }
    assert_eq!(change["files"][0]["action"], "replace");
    assert_eq!(content(change), b"two\r\n");
    assert!(sent[0]["token"].as_str().is_some_and(|token| !token.is_empty()));
}

#[tokio::test]
async fn a_new_branch_starts_at_the_head_the_person_saw_though_the_branch_moved() {
    let f = fixture(b"one\n").await;
    f.answers(StatusCode::OK, &opened());
    f.lore.state.lock().unwrap().branches[0].latest = Bytes::from_static(&NEXT);
    let (status, _, body) = f.send(&at("edit/a%20b.txt"), form(&f, &edited("two\n", "b"))).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    assert_eq!(proposed(&f)[0]["change"]["start"], hex(&HEAD));
}

#[tokio::test]
async fn the_id_stays_while_the_change_may_go_on_and_is_new_once_it_ended() {
    let cases = [
        (
            StatusCode::OK,
            json!({ "state": "running" }).to_string(),
            "Not finished yet.",
            true,
        ),
        (
            StatusCode::OK,
            "not json".to_string(),
            "No answer from the server.",
            true,
        ),
        (
            StatusCode::BAD_GATEWAY,
            String::new(),
            "No answer from the server.",
            true,
        ),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "preparing took too long and nothing was changed; try again".to_string(),
            "could not prepare the change",
            true,
        ),
        (
            StatusCode::OK,
            refused(json!({ "reason": "busy", "text": "the server is preparing other changes", "lasting": false })),
            "the server is preparing other changes.",
            true,
        ),
        (
            StatusCode::OK,
            refused(json!({ "reason": "name_taken", "text": "taken", "lasting": true })),
            "exists. Choose another name. Nothing was written.",
            false,
        ),
        (
            StatusCode::OK,
            refused(json!({ "reason": "other_change", "text": "other", "lasting": true })),
            "an earlier press of this form sent another change",
            false,
        ),
        (
            StatusCode::OK,
            refused(json!({ "reason": "target_gone", "text": "the change is on the new branch", "lasting": true })),
            "The change is on the new branch.",
            false,
        ),
    ];
    for (status, answer, said, same) in cases {
        let f = fixture(b"one\n").await;
        f.answers(status, &answer);
        let (status, _, body) = f.send(&at("edit/a%20b.txt"), form(&f, &edited("two\n", "mine"))).await;
        assert!(!status.is_success() && !status.is_redirection(), "{said}: {status}");
        has(&body, &[said]);
        assert_eq!(area(&body), "two\n", "{said}");
        assert_eq!(input(&body, "id") == ID, same, "{said}");
        for (name, value) in [("name", "mine"), ("title", "A title"), ("message", "Edit it")] {
            assert_eq!(input(&body, name), value, "{said}");
        }
        assert_eq!(proposed(&f).len(), 1, "sent once: {said}");
        if same {
            // What the page shows, sent again, is the same change.
            f.answers(StatusCode::OK, &opened());
            let again = form(&f, &edited(&area(&body), input(&body, "name")));
            assert_eq!(f.send(&at("edit/a%20b.txt"), again).await.0, StatusCode::SEE_OTHER);
            let sent = proposed(&f);
            assert_eq!(sent[0]["change"], sent[1]["change"], "{said}");
        }
    }
}

#[tokio::test]
async fn a_lost_answer_about_a_new_branch_says_nothing_of_the_viewed_one() {
    let f = fixture(b"one\n").await;
    f.answers(StatusCode::BAD_GATEWAY, "");
    let (_, _, body) = f.send(&at("edit/a%20b.txt"), form(&f, &edited("two\n", "mine"))).await;
    has(
        &body,
        &[
            r#"Your change may be on the new branch <span class="ref" style="overflow-wrap: anywhere">mine</span> already"#,
            "with nothing changed: it goes on where it stopped and makes nothing twice.",
            ">Merge requests</a>",
        ],
    );
    assert!(!body.contains("is now at"), "{body}");
    assert!(!body.contains("Nothing was written"), "{body}");
}

#[tokio::test]
async fn what_a_new_file_leaves_empty_is_filled_the_same_way_each_time() {
    let f = fixture(b"one\n").await;
    f.answers(StatusCode::OK, &opened());
    let fields = [
        ("path", "Docs/Patrol Notes.md"),
        ("text", ""),
        ("message", " "),
        ("name", ""),
        ("title", ""),
    ];
    assert_eq!(f.send(&at("new"), form(&f, &fields)).await.0, StatusCode::SEE_OTHER);
    // The branch the first press made is the form's own, so its name is not taken.
    let id: Vec<u8> = (0..16)
        .map(|i| u8::from_str_radix(&ID[i * 2..i * 2 + 2], 16).unwrap())
        .collect();
    branched(&f, &id, "add/patrol-notes", NEXT);
    assert_eq!(f.send(&at("new"), form(&f, &fields)).await.0, StatusCode::SEE_OTHER);
    let sent = proposed(&f);
    assert_eq!(sent[0]["change"], sent[1]["change"]);
    let change = &sent[0]["change"];
    assert_eq!(change["name"], "add/patrol-notes");
    assert_eq!(change["message"], "Add Patrol Notes.md");
    assert_eq!(change["title"], "Add Patrol Notes.md");
    assert_eq!(change["target_branch"], hex(b"main-id"));
    assert_eq!(change["files"][0]["action"], "add");
    assert_eq!(content(change), b"", "an empty file is a file");
}

#[tokio::test]
async fn a_new_file_is_sent_with_its_path_and_lf_ends() {
    let f = fixture(b"one\n").await;
    f.answers(StatusCode::OK, r#"{"state":"committed"}"#);
    let (status, body) = page(&f.app, &at("new/Docs/deep"), &f.cookie).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(input(&body, "path"), "Docs&#x2f;deep&#x2f;");
    let fields = added(" Docs/deep/a b.md ", "one\r\ntwo\rthree");
    let (status, location, body) = f.send(&at("new/Docs/deep"), form(&f, &fields)).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    assert_eq!(location, Some(at("blob/Docs/deep/a%20b.md")));
    let sent = &f.sent()[0];
    assert_eq!(sent["files"][0]["path"], "Docs/deep/a b.md");
    assert_eq!(sent["files"][0]["action"], "add");
    assert_eq!(sent["message"], "Add a b.md");
    assert_eq!(content(sent), b"one\ntwo\nthree");
}

#[tokio::test]
async fn a_path_that_cannot_be_is_told_in_words_and_keeps_the_form() {
    let f = fixture(b"one\n").await;
    f.answers(StatusCode::OK, r#"{"state":"committed"}"#);
    for path in ["", "Docs/", "/a.md", "a//b", "../a", "a/./b"] {
        let (status, _, body) = f.send(&at("new"), form(&f, &added(path, "typed"))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
        has(
            &body,
            &["Not created: ", "the path needs a file name", "Your text is kept."],
        );
        assert_eq!(input(&body, "path"), path.replace('/', "&#x2f;"));
        assert_eq!(area(&body), "typed");
    }
    let over = "a".repeat(MAX_CHANGE_BYTES + 1);
    let (status, _, _) = f.send(&at("new"), form(&f, &added("a.md", &over))).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(f.sent().is_empty());

    let refusals = [
        ("name", "", "this name is reserved or not allowed."),
        ("windows", "aux.md", "Windows cannot hold a file or folder named "),
        ("link", "", " is a link to another repository, or lies under one."),
        (
            "exists",
            "",
            " already exists. Names that differ only in case count as the same.",
        ),
        ("other_case", "docs/A.md", ">docs&#x2f;A.md</span> already exists."),
        ("folder", "", " is a folder."),
        (
            "inside_file",
            "Docs",
            ">Docs</span> is a file, so nothing can be inside it.",
        ),
    ];
    for (reason, in_the_way, said) in refusals {
        let file = json!({ "path": "Docs/a.md", "reason": reason, "at": in_the_way });
        let refusal = json!({ "reason": "files", "files": [file], "lasting": true });
        f.answers(StatusCode::OK, &refused(refusal));
        for goes in ["here", "new"] {
            let fields = [("where", goes), ("path", "Docs/a.md"), ("text", "typed")];
            let (status, _, body) = f.send(&at("new"), form(&f, &fields)).await;
            assert_eq!(status, StatusCode::CONFLICT, "{reason}");
            has(
                &body,
                &["Not created: ", said, "Nothing was written. Your text is kept."],
            );
            assert_eq!(area(&body), "typed", "{reason}");
            assert_eq!(input(&body, "id") == ID, goes == "here", "{reason}");
        }
    }
}

#[tokio::test]
async fn a_new_file_on_a_branch_that_moved_needs_a_second_press_and_replaces_nothing() {
    let cases: [(&str, &[u8], &str); 2] = [
        ("a.md", b"theirs", "The path is still free there"),
        ("a b.txt", b"theirs", "The path is taken there now"),
    ];
    for (path, theirs, said) in cases {
        let f = fixture(b"one\n").await;
        f.answers(StatusCode::OK, &refused(json!({ "reason": "head_moved" })));
        f.moves(theirs);
        let (status, _, body) = f.send(&at("new"), form(&f, &added(path, "typed"))).await;
        assert_eq!(status, StatusCode::CONFLICT);
        has(&body, &["got a new revision", "rev:0202020", said]);
        assert_eq!(input(&body, "head"), hex(&NEXT));
        assert_eq!(f.sent().len(), 1);
    }
    let f = fixture(b"one\n").await;
    f.answers(StatusCode::BAD_GATEWAY, "");
    f.moves(b"typed");
    let (_, _, body) = f.send(&at("new"), form(&f, &added("a b.txt", "typed"))).await;
    has(&body, &["already holds this file with this text"]);
}

#[tokio::test]
async fn a_deleted_file_is_named_sent_once_and_not_deleted_over_a_change() {
    let f = fixture(b"one\n").await;
    f.answers(StatusCode::OK, r#"{"state":"committed"}"#);
    let (_, body) = page(&f.app, &at("blob/a%20b.txt"), &f.cookie).await;
    has(&body, &[">Delete</a>"]);
    let (status, body) = page(&f.app, &at("delete/a%20b.txt"), &f.cookie).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    has(
        &body,
        &[r#"Delete <span class="mono">a b.txt</span>"#, "Its history stays."],
    );
    assert!(
        !body.contains("The folder is left empty."),
        "the root is no folder to leave"
    );
    assert_eq!(input(&body, "message"), "Delete a b.txt");
    assert_eq!(input(&body, "name"), "delete&#x2f;a-b");
    let (status, location, _) = f.send(&at("delete/a%20b.txt"), form(&f, &DELETED)).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location, Some(format!("/r/{REPO}")));
    let file = &f.sent()[0]["files"][0];
    assert_eq!((&file["action"], &file["path"]), (&json!("delete"), &json!("a b.txt")));
    assert!(file.get("content").is_none());

    // Somebody changed the file since: the form keeps the old head, so no press deletes what the person did not see.
    let f = fixture(b"one\n").await;
    f.answers(StatusCode::OK, &refused(json!({ "reason": "head_moved" })));
    f.moves(b"theirs");
    let (status, _, body) = f.send(&at("delete/a%20b.txt"), form(&f, &DELETED)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    has(&body, &["Not deleted: ", "This file changed there. Look at it"]);
    assert_eq!(input(&body, "head"), hex(&HEAD));

    let f = fixture(b"one\n").await;
    f.answers(StatusCode::OK, &refused(json!({ "reason": "head_moved" })));
    let other = vec![stored(&f.lore, "other.txt", b"x")];
    f.gateway.state.lock().unwrap().commit_moves = Some((Bytes::from_static(&NEXT), other));
    let (_, _, body) = f.send(&at("delete/a%20b.txt"), form(&f, &DELETED)).await;
    has(
        &body,
        &[
            "no longer has this file",
            "An earlier press may have deleted it.",
            &format!(r#"href="&#x2f;r&#x2f;{REPO}" target="_blank""#),
        ],
    );
}

#[tokio::test]
async fn the_last_file_of_a_folder_says_so_and_its_folder_is_not_opened_after() {
    let f = fixture(b"one\n").await;
    let file = stored(&f.lore, "docs/a.md", b"x");
    {
        let mut lore = f.lore.state.lock().unwrap();
        lore.levels
            .insert(String::new(), vec![typed("docs", NodeType::Directory, 0)]);
        lore.levels.insert("docs".to_string(), vec![file]);
    }
    f.answers(StatusCode::OK, r#"{"state":"committed"}"#);
    let (_, body) = page(&f.app, &at("delete/docs/a.md"), &f.cookie).await;
    has(&body, &["The folder is left empty."]);
    let (_, location, _) = f.send(&at("delete/docs/a.md"), form(&f, &DELETED)).await;
    assert_eq!(location, Some(format!("/r/{REPO}")));
}

#[tokio::test]
async fn who_may_not_write_is_offered_nothing_and_sends_nothing() {
    let f = fixture(b"one\n").await;
    f.answers(StatusCode::OK, &opened());
    let (_, root) = page(&f.app, &format!("/r/{REPO}"), &f.cookie).await;
    has(&root, &[">New file</a>"]);
    f.gateway.state.lock().unwrap().actions = Some(vec!["read".to_string()]);
    let (_, root) = page(&f.app, &format!("/r/{REPO}"), &f.cookie).await;
    assert!(!root.contains(">New file</a>"));
    let (_, blob) = page(&f.app, &at("blob/a%20b.txt"), &f.cookie).await;
    assert!(!blob.contains(">Delete</a>"));
    for (route, fields) in [
        ("new", vec![("path", "a.md"), ("text", "typed")]),
        ("delete/a%20b.txt", vec![("message", "m")]),
        ("edit/a%20b.txt", vec![("message", "m"), ("text", "typed")]),
    ] {
        let (status, body) = page(&f.app, &at(route), &f.cookie).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{route}");
        has(&body, &["You cannot change this repository"]);
        for goes in ["here", "new"] {
            let mut fields = fields.clone();
            fields.push(("where", goes));
            let (status, _, body) = f.send(&at(route), form(&f, &fields)).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{route} {goes}");
            has(&body, &["you need the right to write"]);
        }
    }
    assert!(f.sent().is_empty() && proposed(&f).is_empty());
}

#[tokio::test]
async fn a_form_is_held_to_the_branch_it_was_opened_on() {
    let f = fixture(b"one\n").await;
    f.answers(StatusCode::OK, r#"{"state":"committed"}"#);
    let (_, body) = page(&f.app, &at("edit/a%20b.txt"), &f.cookie).await;
    assert_eq!(input(&body, "branch"), "main");
    // The default branch is another one by the time of the press, at the same head.
    branched(&f, b"trunk-id", "trunk", HEAD);
    f.lore.state.lock().unwrap().repositories[0].default_branch_name = "trunk".to_string();
    let fields = [("where", "here"), ("text", "two\n"), ("message", "m")];
    let (status, location, body) = f.send(&at("edit/a%20b.txt"), form(&f, &fields)).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    assert_eq!(location, Some(at("blob/a%20b.txt?branch=main")));
    assert_eq!(f.sent()[0]["branch"], hex(b"main-id"));
}

#[tokio::test]
async fn typed_text_outlives_the_session_and_is_sent_only_by_a_new_press() {
    let f = fixture(b"one\n").await;
    f.answers(StatusCode::OK, &opened());
    let edit = at("edit/a%20b.txt");
    let sent = form(&f, &edited("typed <b>\n", "mine"));

    // Signed out: the text comes back with a way to sign in, and no address holds it.
    for cookie in [None, Some("gone")] {
        let (status, location, body) = f.send_as(cookie, true, &edit, sent.clone()).await;
        assert_eq!((status, location), (StatusCode::UNAUTHORIZED, None));
        has(
            &body,
            &["you are not signed in any more", ">Sign in</a>", "login?next="],
        );
        assert_eq!(area(&body), "typed <b>\n");
        assert_eq!(input(&body, "csrf"), "");
        assert_eq!(input(&body, "id"), ID);
        assert_eq!(input(&body, "name"), "mine");
        // Another site's form gets nothing back.
        let (status, location, body) = f.send_as(cookie, false, &edit, sent.clone()).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert!(location.unwrap().starts_with("/login"));
        assert!(!body.contains("typed"));
    }

    // Signed in again: the form is of the old sign-in, so it is shown with the new one's token.
    let old = sent.replace(&f.session.csrf, "old");
    let (status, _, body) = f.send_as(Some(&f.cookie), true, &edit, old.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    has(&body, &["you signed in again after this page was opened"]);
    assert_eq!(area(&body), "typed <b>\n");
    assert_eq!(input(&body, "csrf"), f.session.csrf);
    let (status, _, body) = f.send_as(Some(&f.cookie), false, &edit, old).await;
    assert_eq!((status, body.as_str()), (StatusCode::FORBIDDEN, ""));
    assert!(proposed(&f).is_empty());
}

/// Sends a form that never ends, from a page of the portal, without a session.
async fn stalled(f: &Fixture) -> StatusCode {
    let request = Request::post(at("edit/a%20b.txt")).header("sec-fetch-site", "same-origin");
    let body = Body::from_stream(futures::stream::pending::<Result<Bytes, std::io::Error>>());
    let answer = f.app.clone().oneshot(request.body(body).unwrap()).await;
    answer.unwrap().status()
}

#[tokio::test]
async fn forms_without_a_session_are_read_few_at_once_and_not_for_long() {
    let places = Arc::new(Semaphore::new(1));
    let held = places.clone();
    let f = fixture_with(b"one\n", |portal| {
        portal.lone_forms.places = held;
        portal.lone_forms.budget = Duration::from_secs(60);
    })
    .await;
    let edit = at("edit/a%20b.txt");
    let sent = form(&f, &edited("typed", "mine"));
    let refused = tokio::select! {
        status = stalled(&f) => panic!("answered {status} within its time"),
        refused = async {
            while places.available_permits() > 0 {
                tokio::task::yield_now().await;
            }
            let refused = f.send_as(None, true, &edit, sent.clone()).await;
            // A live session needs no place.
            let (status, _, body) = f.send(&edit, sent.replace("where=new", "where=no")).await;
            assert_eq!((status, area(&body).as_str()), (StatusCode::BAD_REQUEST, "typed"));
            refused
        } => refused,
    };
    assert_eq!(refused.0, StatusCode::BAD_REQUEST);
    has(&refused.2, &["Not sent: the form did not arrive"]);
    // The client that stalled is gone, and its place is free.
    let (status, _, body) = f.send_as(None, true, &edit, sent).await;
    assert_eq!((status, area(&body).as_str()), (StatusCode::UNAUTHORIZED, "typed"));

    let f = fixture_with(b"one\n", |portal| portal.lone_forms.budget = Duration::from_millis(50)).await;
    let answer = tokio::time::timeout(Duration::from_secs(20), stalled(&f)).await;
    assert_eq!(answer.expect("the read has a deadline"), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn after_an_issuer_outage_one_press_is_enough() {
    let f = fixture(b"one\n").await;
    f.answers(StatusCode::OK, &opened());
    let edit = at("edit/a%20b.txt");
    {
        let mut login = f.session.login.lock().await;
        login.expires = Instant::now();
        login.refresh_token = Some("refresh".to_string());
    }
    f.issuer.set_faults(Faults {
        token_status: Some((StatusCode::SERVICE_UNAVAILABLE, None)),
        ..Faults::default()
    });
    let sent = form(&f, &edited("two\n", "mine"));
    let (status, _, body) = f.send_as(Some(&f.cookie), true, &edit, sent.clone()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    has(&body, &["your sign-in could not be renewed."]);
    assert!(proposed(&f).is_empty());
    assert_eq!(area(&body), "two\n");

    // The issuer answers again.
    f.issuer.set_faults(Faults::default());
    f.session.login.lock().await.expires = Instant::now() + Duration::from_secs(900);
    let again = sent.replace(&f.session.csrf, input(&body, "csrf"));
    let (status, location, body) = f.send_as(Some(&f.cookie), true, &edit, again).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    assert_eq!(location, Some(at("mr/mr-1")));
    assert_eq!(proposed(&f).len(), 1);
}

#[tokio::test]
async fn what_the_page_filled_in_follows_a_changed_path_and_what_was_typed_stays() {
    const SHOWN: [&str; 8] = [
        "id",
        "message",
        "name",
        "title",
        "filled_path",
        "filled_message",
        "filled_name",
        "filled_title",
    ];
    // What a browser sends of the page `body` after the person changed `typed`.
    let press = |f: &Fixture, body: &str, typed: &[(&str, &str)]| {
        let shown = SHOWN.map(|name| (name, input(body, name).replace("&#x2f;", "/")));
        let mut fields: Vec<(&str, &str)> = vec![("text", "typed")];
        fields.extend(shown.iter().map(|(name, value)| (*name, value.as_str())));
        fields.retain(|(name, _)| !typed.iter().any(|(changed, _)| changed == name));
        fields.extend(typed);
        form(f, &fields).replacen(&format!("id={ID}&"), "", 1)
    };
    let taken = json!({ "path": "a.md", "reason": "exists" });
    let taken = refused(json!({ "reason": "files", "files": [taken], "lasting": true }));

    let f = fixture(b"one\n").await;
    f.answers(StatusCode::OK, &taken);
    let (_, first) = page(&f.app, &at("new"), &f.cookie).await;
    let (_, _, body) = f.send(&at("new"), press(&f, &first, &[("path", "a.md")])).await;
    assert_eq!(input(&body, "message"), "Add a.md");
    let (_, _, body) = f.send(&at("new"), press(&f, &body, &[("path", "b.md")])).await;
    let (_, _, body) = f.send(&at("new"), press(&f, &body, &[("path", "b.md")])).await;
    f.answers(StatusCode::OK, &opened());
    let typed = [("path", "c.md"), ("title", "My title")];
    assert_eq!(
        f.send(&at("new"), press(&f, &body, &typed)).await.0,
        StatusCode::SEE_OTHER
    );
    let sent: Vec<[String; 3]> = proposed(&f)
        .iter()
        .map(|sent| ["message", "name", "title"].map(|name| sent["change"][name].as_str().unwrap().to_string()))
        .collect();
    let b = ["Add b.md", "add/b", "Add b.md"];
    assert_eq!(
        sent,
        [
            ["Add a.md", "add/a", "Add a.md"],
            b,
            b,
            ["Add c.md", "add/c", "My title"]
        ]
    );

    // Typed from the start, though the page would have filled in the same.
    let f = fixture(b"one\n").await;
    f.answers(StatusCode::OK, &taken);
    let typed = [
        ("path", "a.md"),
        ("message", "Add a.md"),
        ("name", "mine"),
        ("title", "T"),
    ];
    let (_, _, body) = f.send(&at("new"), press(&f, &first, &typed)).await;
    f.send(&at("new"), press(&f, &body, &[("path", "b.md")])).await;
    let change = &proposed(&f)[1]["change"];
    assert_eq!(change["files"][0]["path"], "b.md");
    assert_eq!(
        (&change["message"], &change["name"], &change["title"]),
        (&json!("Add a.md"), &json!("mine"), &json!("T"))
    );
}

#[tokio::test]
async fn a_damaged_form_is_shown_and_not_sent() {
    let f = fixture(b"one\n").await;
    f.answers(StatusCode::OK, &opened());
    let whole = form(&f, &edited("typed", "mine"));
    let damaged = [
        whole.replace("text=typed", "text=typed%FF"),
        whole.replace("where=new", "where=elsewhere"),
        whole.replace("&where=new", ""),
        whole.replace("branch=main&", ""),
        whole.replace(ID, "no-id"),
    ];
    for form in damaged {
        let (status, _, body) = f.send(&at("edit/a%20b.txt"), form.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{form}");
        has(&body, &["the form could not be read whole", "typed"]);
        assert_eq!(input(&body, "id").len(), 32);
    }
    assert!(f.sent().is_empty() && proposed(&f).is_empty());
}

#[tokio::test]
async fn a_target_no_branch_has_is_told() {
    let f = fixture(b"one\n").await;
    f.answers(StatusCode::OK, &opened());
    let mut fields = edited("two", "mine");
    fields[3].1 = "gone";
    let (status, _, body) = f.send(&at("edit/a%20b.txt"), form(&f, &fields)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    has(
        &body,
        &[
            "there is no branch ",
            " to be the target.",
            r#"<option value="gone" selected>"#,
        ],
    );
    assert!(proposed(&f).is_empty());
}

#[test]
fn a_suggested_name_is_short_plain_and_free() {
    let long = format!("{}.txt", "x".repeat(300));
    let cases = [
        ("Docs/BTTask_WardenPatrol.cpp", "edit/bttask-wardenpatrol"),
        (".gitignore", "edit/gitignore"),
        ("za\u{17c}\u{f3}\u{142}\u{107} -- g.txt", "edit/za-g"),
        ("\u{65e5}\u{672c}.md", "edit/file"),
        (&long, &format!("edit/{}", "x".repeat(40))),
    ];
    for (path, name) in cases {
        assert_eq!(suggested("edit", path, &[]), name, "{path}");
    }
    assert_eq!(suggested("edit", "a.b", &["edit/A", "edit/a-2", "main"]), "edit/a-3");
}

#[test]
fn a_title_is_the_first_line_and_fits() {
    assert_eq!(titled(" one \r\ntwo"), "one ");
    let long = titled(&"\u{20ac}".repeat(100));
    assert_eq!(long.len(), MAX_TITLE_BYTES / 3 * 3);
}
