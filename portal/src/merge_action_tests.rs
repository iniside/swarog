//! The Merge button and what the box says of a merge from the page, over the fakes: who sees the button, that one
//! press sends one merge, each state and refusal, a lost answer, an older gateway and the CSRF guard.

use std::time::Duration;

use axum::http::StatusCode;
use serde_json::{json, Value};

use super::{change, conflict, fixture, fixture_with, merge_box, Fixture, BOB, BOB_HANDLE, MINE};
use crate::auth::Timeouts;
use crate::fake_gateway::review::NOW;
use crate::fake_issuer::HANDLE;

const BUTTON: &str = r#"data-open="merge">Merge</a>"#;
const FORM: &str = "data-merge>";
const LOST: &str = "The merge may have happened, or may still be running. Reload to see before you merge again.";

impl Fixture {
    fn writer(&self) {
        self.gateway.state.lock().unwrap().actions = Some(vec!["read".to_string(), "write".to_string()]);
    }

    async fn mine_page(&self, query: &str) -> String {
        let (status, body) = self.page(&format!("{}{query}", self.path(&self.mine))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }

    fn merges(&self) -> Vec<Value> {
        let calls = self.gateway.calls().into_iter();
        calls.filter(|c| c.path.ends_with("/merge")).map(|c| c.body).collect()
    }

    fn answer(&self, answer: Result<Value, (StatusCode, &'static str)>) {
        self.gateway.state.lock().unwrap().reviews.merge_answer = Some(answer);
    }

    fn standing(&self, running: Option<Value>, refusal: Option<Value>) {
        let mine = self.mine.clone();
        let mut state = self.gateway.state.lock().unwrap();
        state.reviews.merge_standing.insert(mine, (running, refusal));
    }

    async fn press(&self) -> (StatusCode, String) {
        let mine = self.mine.clone();
        self.post(&mine, "merge", "head=abc").await
    }
}

fn has(shown: &str, texts: &[&str]) {
    for text in texts {
        assert!(shown.contains(text), "{text} missing: {shown}");
    }
}

fn refusal(reason: &str, paths: &[(&str, &str, &str)]) -> Value {
    let paths: Vec<Value> = paths
        .iter()
        .map(|(path, kind, owner)| json!({ "path": path, "kind": kind, "owner_handle": owner }))
        .collect();
    json!({
        "reason": reason, "text": "the reason", "paths_total": paths.len(), "paths": paths,
        "by_handle": BOB_HANDLE, "at": "2026-06-01T10:00:00Z",
    })
}

#[tokio::test]
async fn a_writer_is_offered_the_button_and_its_dialog_names_what_will_be_merged() {
    let f = fixture().await;
    f.writer();
    let body = f.mine_page("").await;
    let shown = merge_box(&body);
    has(shown, &["Ready to merge", BUTTON, "Or merge with the Lore client"]);
    assert!(!shown.contains("Squash"), "squash comes later: {shown}");
    has(
        &body,
        &[
            r#"<dialog class="modal" id="merge""#,
            FORM,
            "Merge into main</button>",
            "Merge feature&#x2f;mine: Mine open (!",
            "The source branch stays. You can delete it from this page afterwards.",
        ],
    );
    assert!(
        !body.contains(r#"data-opened="1""#),
        "the dialog is closed until asked: {body}"
    );
    let body = f.mine_page("?confirm=merge").await;
    has(&body, &[r#"open data-opened="1""#]);
    assert!(f.merges().is_empty(), "reading the page merges nothing");
}

#[tokio::test]
async fn without_write_there_is_no_button() {
    let f = fixture().await;
    let body = f.mine_page("").await;
    assert!(!body.contains(FORM) && !body.contains(BUTTON), "without write: {body}");
    has(merge_box(&body), &["Ready to merge", "Run with the Lore client"]);
}

#[tokio::test]
async fn a_merge_the_view_does_not_allow_has_no_button() {
    let f = fixture().await;
    f.writer();
    let mine = f.mine.clone();
    {
        let mut state = f.gateway.state.lock().unwrap();
        let theirs = state.reviews.reviewers.get_mut(&mine).unwrap();
        theirs[0]["state"] = json!("changes_requested");
    }
    let body = f.mine_page("").await;
    assert!(
        !body.contains(FORM) && !body.contains(BUTTON),
        "merging is not allowed: {body}"
    );
    // Nor does a refusal kept from before the review closed the gate offer it again.
    f.standing(None, Some(refusal("unreachable", &[])));
    let body = f.mine_page("").await;
    let shown = merge_box(&body);
    has(shown, &["Changes requested"]);
    assert!(!shown.contains("The last merge did not go through"), "{shown}");
    assert!(
        !body.contains(FORM) && !body.contains(BUTTON),
        "merging is not allowed: {body}"
    );
}

#[tokio::test]
async fn one_press_sends_one_merge_with_the_persons_repository_token_and_a_second_finds_it_done() {
    let f = fixture().await;
    f.writer();
    let mine = f.mine.clone();
    let location = f.redirect(&mine, "merge", "head=abc").await;
    assert_eq!(location, f.path(&mine));
    let sent = f.merges();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!((&sent[0]["head"], &sent[0]["kind"]), (&json!("abc"), &json!("merge")));
    let token = sent[0]["token"].as_str().unwrap().to_string();
    assert!(!token.is_empty());

    // A second press of a page drawn before: review takes no second merge and the page shows the first.
    assert_eq!(f.redirect(&mine, "merge", "head=abc").await, f.path(&mine));
    f.answer(Err((StatusCode::CONFLICT, "a merge is running")));
    assert_eq!(f.redirect(&mine, "merge", "head=abc").await, f.path(&mine));
    let body = f.mine_page("").await;
    assert!(!body.contains(&token), "the token never reaches a page: {body}");
}

#[tokio::test]
async fn a_merge_under_way_is_said_and_nothing_else_can_be_pressed() {
    let f = fixture().await;
    f.writer();
    f.standing(
        Some(json!({ "by_handle": HANDLE, "started_at": "2026-06-01T10:00:00Z" })),
        None,
    );
    let body = f.mine_page("").await;
    let shown = merge_box(&body);
    has(
        shown,
        &[
            "Still merging into ",
            "No answer yet. The result shows here once it is known.",
            ">Reload</a>",
            "data-live=",
        ],
    );
    assert!(!body.contains(FORM) && !shown.contains(BUTTON), "{body}");
    assert!(!body.contains("Close merge request"), "it cannot be closed: {body}");

    f.standing(
        Some(json!({ "by_handle": BOB_HANDLE, "started_at": "2026-06-01T10:00:00Z" })),
        None,
    );
    let body = f.mine_page("").await;
    has(
        merge_box(&body),
        &[
            "Bob#5678 is merging this request",
            "It cannot be merged again or closed while this runs.",
        ],
    );
    assert!(!body.contains(FORM), "{body}");

    f.answer(Ok(json!({ "state": "running" })));
    let mine = f.mine.clone();
    assert_eq!(f.redirect(&mine, "merge", "head=abc").await, f.path(&mine));
}

#[tokio::test]
async fn a_kept_refusal_shows_after_a_reload_with_its_files_and_who_holds_the_lock() {
    let f = fixture().await;
    f.writer();
    f.standing(
        None,
        Some(refusal("locked", &[("Content/A.umap", "locked", "diego.r")])),
    );
    let body = f.mine_page("").await;
    has(
        merge_box(&body),
        &[
            "The last merge did not go through",
            "Bob#5678 started it ",
            "diego.r holds a lock on a file it changes, so nothing was merged.",
            "Content&#x2f;A.umap",
            "Ask diego.r to release it, then merge again.",
            BUTTON,
        ],
    );
    f.standing(None, Some(refusal("unreachable", &[])));
    let body = f.mine_page("").await;
    has(
        merge_box(&body),
        &[
            "The Lore server was not reachable, so nothing was merged.",
            "Try again.",
            BUTTON,
        ],
    );
}

#[tokio::test]
async fn each_refusal_is_told_in_the_box() {
    let f = fixture().await;
    f.writer();
    for (reason, paths, texts, button) in [
        (
            "conflicts",
            &[("a.txt", "conflict", "")][..],
            &[
                "Not merged: conflicts with ",
                "These files changed on both sides.",
                "Solve it with the Lore client",
            ][..],
            false,
        ),
        (
            "conflicts",
            &[("a.png", "binary", "")],
            &["a binary file changed on both sides"],
            false,
        ),
        (
            "conflicts",
            &[("lib", "link", "")],
            &["Not merged: a link changed"],
            false,
        ),
        (
            "locked",
            &[("a.umap", "locked", "diego.r")],
            &["Not merged: a file is locked", r#"<span class="dim">diego.r</span>"#],
            false,
        ),
        (
            "target_moved",
            &[],
            &["got a new revision while merging. Nothing was merged."],
            true,
        ),
        ("source_moved", &[], &["Not merged: the source branch moved"], false),
        (
            "not_allowed",
            &[],
            &["Not merged: you cannot push to ", "Ask a lead or an admin"],
            false,
        ),
        (
            "unreachable",
            &[],
            &["the Lore server is not reachable", "Try again in a moment."],
            true,
        ),
        ("busy", &[], &["the server is busy", "Try again in a moment."], true),
        ("too_slow", &[], &["preparing the merge took too long"], true),
        ("no_common_history", &[], &["no common history found"], true),
        ("not_found", &[], &["the repository or a branch is gone"], false),
        ("target_gone", &[], &["was deleted"], false),
        ("token_refused", &[], &["Not merged: sign in again"], true),
        (
            "not_set_up",
            &[],
            &["merging from this page is not set up", "Solve it with the Lore client"],
            false,
        ),
        ("something_new", &[], &["Not merged", "The reason."], true),
    ] {
        let mut why = refusal(reason, paths);
        why["at"] = json!("");
        f.answer(Ok(json!({ "state": "refused", "refusal": why })));
        let (status, body) = f.press().await;
        assert_eq!(status, StatusCode::CONFLICT, "{reason}: {body}");
        let shown = merge_box(&body);
        has(shown, &[r#"role="alert""#]);
        for text in texts {
            assert!(shown.contains(text), "{reason}: {text} missing: {shown}");
        }
        assert_eq!(shown.contains(BUTTON), button, "{reason}: {shown}");
    }
}

#[tokio::test]
async fn a_conflict_or_a_refusal_of_the_caller_says_why_and_merges_nothing() {
    let f = fixture().await;
    f.writer();
    for (status, reason, answered, texts) in [
        (
            StatusCode::CONFLICT,
            "the merge request moved on; reload it before you merge",
            StatusCode::CONFLICT,
            &["Not merged: the source branch moved", ">Reload</a>"][..],
        ),
        (
            StatusCode::CONFLICT,
            "the merge request may not be merged: changes requested",
            StatusCode::CONFLICT,
            &[
                "this request may no longer be merged",
                "Something changed since you opened this page: changes requested.",
            ],
        ),
        (
            StatusCode::FORBIDDEN,
            "an agent may not merge in the portal",
            StatusCode::FORBIDDEN,
            &["An agent may not merge in the portal."],
        ),
        (
            StatusCode::FORBIDDEN,
            "only a user who may write to the repository may do this",
            StatusCode::FORBIDDEN,
            &["Only a user who may write to the repository may do this."],
        ),
    ] {
        f.answer(Err((status, reason)));
        let (got, body) = f.press().await;
        assert_eq!(got, answered, "{reason}: {body}");
        let shown = merge_box(&body);
        has(shown, texts);
        assert!(!shown.contains(BUTTON), "{reason}: {shown}");
    }
}

#[tokio::test]
async fn a_lost_answer_never_reads_as_nothing_was_merged_and_offers_no_second_press() {
    let f = fixture_with(Timeouts {
        connect: Duration::from_secs(5),
        request: Duration::from_millis(1500),
    })
    .await;
    f.writer();
    f.gateway.state.lock().unwrap().reviews.merge_delay = Some(Duration::from_secs(4));
    let (status, body) = f.press().await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    let shown = merge_box(&body);
    has(shown, &["No answer from the server", LOST, ">Reload</a>"]);
    assert!(
        !shown.contains("othing was merged") && !shown.contains(BUTTON),
        "{shown}"
    );
    assert_eq!(f.merges().len(), 1, "sent once, never retried");

    f.gateway.state.lock().unwrap().reviews.merge_delay = None;
    for status in [
        StatusCode::SERVICE_UNAVAILABLE,
        StatusCode::INTERNAL_SERVER_ERROR,
        StatusCode::BAD_GATEWAY,
    ] {
        f.answer(Err((status, "the merge stopped half way")));
        let (_, body) = f.press().await;
        let shown = merge_box(&body);
        has(shown, &[LOST]);
        assert!(
            !shown.contains("othing was merged") && !shown.contains(BUTTON),
            "{status}: {shown}"
        );
    }
}

#[tokio::test]
async fn an_older_gateway_leaves_the_page_working_and_says_merging_is_not_available() {
    let f = fixture().await;
    f.writer();
    f.gateway.state.lock().unwrap().reviews.without_merge = true;
    let body = f.mine_page("").await;
    has(merge_box(&body), &["Ready to merge", BUTTON]);
    let (status, body) = f.press().await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    let shown = merge_box(&body);
    has(shown, &["Merging from this page is not available", "lore branch merge"]);
    assert!(!shown.contains(BUTTON), "{shown}");
}

#[tokio::test]
async fn a_merge_without_the_csrf_token_or_a_session_is_never_sent() {
    let f = fixture().await;
    f.writer();
    let path = format!("{}/merge", f.path(&f.mine));
    let (status, _) = f.post_raw(&path, "head=abc").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = f.post_raw(&path, "csrf=wrong&head=abc").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = f.signed_out_post(&path, "head=abc").await;
    assert_ne!(status, StatusCode::OK);
    assert!(f.merges().is_empty(), "{:?}", f.merges());
}

/// The box of a request with a stored refusal, once `changed` made it unready: its own state, nothing of the refusal
/// and no button.
async fn kept_refusal_on(changed: impl FnOnce(&Fixture), state: &[&str]) {
    let f = fixture().await;
    f.writer();
    f.standing(None, Some(refusal("target_moved", &[])));
    let body = f.mine_page("").await;
    has(merge_box(&body), &["The last merge did not go through", BUTTON]);
    changed(&f);
    let body = f.mine_page("").await;
    let shown = merge_box(&body);
    has(shown, state);
    assert!(
        !shown.contains("The last merge did not go through") && !shown.contains("Try again"),
        "{shown}"
    );
    assert!(!body.contains(FORM) && !shown.contains(BUTTON), "{body}");
}

#[tokio::test]
async fn a_kept_refusal_gives_way_to_conflicts_with_their_files_and_commands() {
    kept_refusal_on(
        |f| f.lore.state.lock().unwrap().diff = vec![conflict("Content/A.umap")],
        &["Conflicts with ", "Content&#x2f;A.umap", "resolve the conflicts"],
    )
    .await;
}

#[tokio::test]
async fn a_kept_refusal_gives_way_to_files_others_locked() {
    kept_refusal_on(
        |f| {
            f.lore.state.lock().unwrap().diff = vec![change("Content/A.umap")];
            f.gateway.state.lock().unwrap().locks = vec![serde_json::from_value(json!({
                "branch": MINE, "path": "Content/A.umap", "owner_id": BOB, "owner_handle": BOB_HANDLE,
                "locked_at": NOW,
            }))
            .unwrap()];
        },
        &["Files are locked by others", "Content&#x2f;A.umap"],
    )
    .await;
}

#[tokio::test]
async fn a_kept_refusal_gives_way_to_a_deleted_source_branch_and_how_to_bring_it_back() {
    kept_refusal_on(
        |f| f.set(&f.mine, "source_deleted_at", json!(NOW)),
        &["The source branch was deleted", "lore branch create"],
    )
    .await;
}

#[tokio::test]
async fn a_kept_push_refusal_keeps_saying_who_can_merge() {
    let f = fixture().await;
    f.writer();
    f.standing(None, Some(refusal("not_allowed", &[])));
    let body = f.mine_page("").await;
    let shown = merge_box(&body);
    has(shown, &["Ask a lead or an admin of this repository to merge it."]);
    assert!(!shown.contains("Try again"), "{shown}");
}

#[tokio::test]
async fn a_running_merge_never_reloads_a_page_that_hands_typed_text_back() {
    let f = fixture().await;
    f.writer();
    f.standing(Some(json!({ "by_handle": BOB_HANDLE, "started_at": NOW })), None);
    let body = f.mine_page("?cursor=0").await;
    has(merge_box(&body), &[r#"?cursor=0" hidden></span>"#]);
    f.gateway.state.lock().unwrap().reviews.write_refusal = Some((StatusCode::SERVICE_UNAVAILABLE, "down"));
    let mine = f.mine.clone();
    let (_, body) = f.post(&mine, "comment", "body=Keep+me").await;
    assert!(body.contains("Keep me</textarea>"), "{body}");
    assert!(!body.contains("data-live="), "{body}");
}
