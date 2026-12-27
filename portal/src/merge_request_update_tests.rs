//! Update branch on the Conversation page, over the fakes: when the button is offered, that one press sends one
//! update with the head the page showed, what each answer says, and the CSRF guard.

use axum::http::{header, StatusCode};
use serde_json::{json, Value};
use tonic::Code;

use super::{fixture, merge_box, sig, sig_hex, Fixture, BOB_HANDLE};
use crate::browse_pages::COUNT_BUDGET;
use crate::fake_gateway::review::NOW;
use crate::lore::fake_lore::diff_header;

const BUTTON: &str = r#"data-open="update">Update branch</a>"#;
const FORM: &str = r#"data-merge="update">"#;
/// The heads the fake's `main` and source branch start at.
const MAIN: u8 = 1;
const SOURCE: u8 = 2;

impl Fixture {
    fn may_write(&self) {
        self.gateway.state.lock().unwrap().actions = Some(vec!["read".to_string(), "write".to_string()]);
    }

    /// Has the merge base of `main` at `target` and the source at `source` be `base`.
    fn based(&self, target: u8, source: u8, base: u8) {
        let header = diff_header((sig(target), 5), (sig(source), 5), Some(sig(base)));
        let pair = (sig(target).to_vec(), sig(source).to_vec());
        self.lore.state.lock().unwrap().diffs.insert(pair, vec![header]);
    }

    /// A writer's page of a request whose two branches both moved since their merge base.
    fn behind_main(&self) {
        self.may_write();
        self.set(&self.mine.clone(), "source_head", json!(sig_hex(SOURCE)));
        self.based(MAIN, SOURCE, 9);
    }

    async fn shown(&self, query: &str) -> String {
        let (status, body) = self.page(&format!("{}{query}", self.path(&self.mine))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }

    fn offered(body: &str) -> bool {
        assert_eq!(body.contains(BUTTON), body.contains(FORM), "button and dialog: {body}");
        body.contains(BUTTON)
    }

    fn updates(&self) -> Vec<Value> {
        let calls = self.gateway.calls().into_iter();
        calls.filter(|c| c.path.ends_with("/update")).map(|c| c.body).collect()
    }

    fn update_answers(&self, answer: Result<Value, (StatusCode, &'static str)>) {
        self.gateway.state.lock().unwrap().reviews.update_answer = Some(answer);
    }

    async fn update(&self) -> (StatusCode, String) {
        let mine = self.mine.clone();
        self.post(&mine, "update", &format!("head={}", sig_hex(SOURCE))).await
    }
}

fn has(shown: &str, texts: &[&str]) {
    for text in texts {
        assert!(shown.contains(text), "{text} missing: {shown}");
    }
}

#[tokio::test]
async fn a_writer_is_offered_the_update_when_both_branches_moved_also_when_the_merge_is_blocked() {
    let f = fixture().await;
    f.behind_main();
    let body = f.shown("").await;
    assert!(Fixture::offered(&body), "{body}");
    has(
        &body,
        &[
            "main has new revisions this branch does not have.",
            "Approvals and check results of this revision lapse, as after any push.",
            "Merge main into feature&#x2f;mine",
        ],
    );
    assert!(!body.contains(r#"data-opened="1""#), "{body}");
    has(&f.shown("?confirm=update").await, &[r#"open data-opened="1""#]);
    assert!(f.updates().is_empty(), "reading the page updates nothing");

    let mine = f.mine.clone();
    f.gateway
        .state
        .lock()
        .unwrap()
        .reviews
        .reviewers
        .get_mut(&mine)
        .unwrap()[0]["state"] = json!("changes_requested");
    let body = f.shown("").await;
    has(merge_box(&body), &["Changes requested", BUTTON]);
    assert!(
        !body.contains(r#"data-open="merge""#),
        "the merge stays blocked: {body}"
    );
}

#[tokio::test]
async fn the_hint_counts_the_targets_revisions_the_source_lacks() {
    let f = fixture().await;
    f.may_write();
    f.chain(1, 5);
    f.source(12, Some(("main", 2)));
    {
        let mut lore = f.lore.state.lock().unwrap();
        let mut own = lore.graph[sig(3).as_ref()].clone();
        own.id = sig(12);
        lore.graph.insert(sig(12).to_vec(), own);
        lore.branches[0].latest = sig(5);
    }
    f.based(5, 12, 2);
    let body = f.shown("").await;
    has(&body, &["main has 3 revisions this branch does not have."]);
}

#[tokio::test]
async fn the_update_is_offered_only_where_it_could_do_something() {
    let f = fixture().await;
    f.behind_main();

    f.gateway.state.lock().unwrap().actions = Some(vec!["read".to_string()]);
    assert!(!Fixture::offered(&f.shown("").await), "without write");
    f.may_write();

    f.based(MAIN, SOURCE, MAIN);
    assert!(!Fixture::offered(&f.shown("").await), "the target has nothing new");
    f.based(MAIN, SOURCE, SOURCE);
    assert!(
        !Fixture::offered(&f.shown("").await),
        "the source has nothing of its own: it was merged and is not yet seen as merged"
    );
    f.based(MAIN, SOURCE, 9);

    let mine = f.mine.clone();
    let running = json!({ "by_handle": BOB_HANDLE, "started_at": NOW });
    f.gateway
        .state
        .lock()
        .unwrap()
        .reviews
        .merge_standing
        .insert(mine.clone(), (Some(running), None));
    assert!(!Fixture::offered(&f.shown("").await), "a merge runs");
    f.gateway.state.lock().unwrap().reviews.merge_standing.clear();

    f.set(&mine, "source_head", json!(sig_hex(7)));
    assert!(
        !Fixture::offered(&f.shown("").await),
        "review has another head than the branch"
    );
    f.set(&mine, "source_head", json!(sig_hex(SOURCE)));

    for state in ["merged", "closed"] {
        f.set(&mine, "state", json!(state));
        assert!(!Fixture::offered(&f.shown("").await), "{state}");
    }
    f.set(&mine, "state", json!("open"));
    f.set(&mine, "source_deleted_at", json!(NOW));
    assert!(!Fixture::offered(&f.shown("").await), "the source was deleted");
    f.set(&mine, "source_deleted_at", json!(""));

    assert!(Fixture::offered(&f.shown("").await), "offered again");
    f.lore.state.lock().unwrap().refuse_method = Some(("RevisionDiff", Code::Unavailable));
    let body = f.shown("").await;
    assert!(!Fixture::offered(&body), "a failed read offers nothing: {body}");
    has(&body, &["Mine open", r#"aria-label="Merge status""#]);
}

#[tokio::test]
async fn one_press_sends_the_head_the_page_showed_once_and_goes_to_the_page_that_says_so() {
    let f = fixture().await;
    f.behind_main();
    f.update_answers(Ok(json!({ "state": "updated", "head": sig_hex(7) })));
    let mine = f.mine.clone();

    let (status, _) = f
        .post_raw(&format!("{}/update", f.path(&mine)), "csrf=wrong&head=x")
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(f.updates().is_empty(), "no update without the form's token");

    let request = axum::http::Request::post(format!("{}/update", f.path(&mine)))
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    let form = format!("csrf={}&head={}", f.session.csrf, sig_hex(SOURCE));
    let (status, location, body) = f.respond(request, form.into()).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    assert_eq!(location, Some(format!("{}?updated={}", f.path(&mine), sig_hex(7))));
    let sent = f.updates();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0]["head"], json!(sig_hex(SOURCE)));
    assert!(
        sent[0]["token"].as_str().is_some_and(|token| !token.is_empty()),
        "{sent:?}"
    );

    // The branch moved and holds the target, and review has not taken the new head yet.
    f.lore.state.lock().unwrap().branches[1].latest = sig(7);
    f.based(MAIN, 7, MAIN);
    let body = f.shown(&format!("?updated={}", sig_hex(7))).await;
    has(&body, &["Updated: ", "data-live="]);
    assert!(!Fixture::offered(&body), "{body}");
    // An address alone claims nothing the branches do not show.
    let body = f.shown(&format!("?updated={}", sig_hex(8))).await;
    assert!(!body.contains("Updated: "), "{body}");
}

#[tokio::test]
async fn each_answer_is_told_and_a_refused_push_is_not_said_to_be_lost_for_good() {
    let f = fixture().await;
    f.behind_main();
    let refused = |reason: &str, kind: &str| {
        let paths = match kind {
            "" => json!([]),
            kind => json!([{ "path": "Maps/a.umap", "kind": kind, "owner_handle": BOB_HANDLE }]),
        };
        Ok(json!({ "state": "refused", "refusal": { "reason": reason, "text": "the reason", "paths": paths } }))
    };
    let cases = [
        (refused("conflicts", "conflict"), "Not updated: conflicts with ", false),
        (
            refused("conflicts", "binary"),
            "both sides changed a binary file",
            false,
        ),
        (refused("conflicts", "link"), "a link changed on both sides", false),
        (
            refused("locked", "locked"),
            "holds a lock on a path this update changes",
            false,
        ),
        (refused("source_moved", ""), "got a new revision", false),
        (refused("not_allowed", ""), "Your rights may have changed.", false),
        (refused("unreachable", ""), "the Lore server is not reachable", true),
        (refused("token_refused", ""), "Sign in again, then update.", true),
        (refused("busy", ""), "the server is busy", true),
        (Ok(json!({ "state": "nothing_new" })), "Nothing to update", false),
        (Ok(json!({ "state": "unknown" })), "The update may have landed.", false),
        (
            Err((StatusCode::CONFLICT, "a merge is running")),
            "a merge of this request is running",
            false,
        ),
        (Err((StatusCode::FORBIDDEN, "you may not")), "You may not.", false),
    ];
    for (answer, said, retried) in cases {
        f.update_answers(answer);
        let (_, body) = f.update().await;
        let shown = merge_box(&body);
        has(shown, &[said]);
        assert_eq!(shown.contains(BUTTON), retried, "{said}: {shown}");
        assert!(!shown.contains(r#"data-open="merge""#), "{said}: {shown}");
    }
    f.update_answers(refused("source_moved", ""));
    let (_, body) = f.update().await;
    assert!(
        !merge_box(&body).contains("Nothing was written"),
        "the update may lie below the new head: {body}"
    );
    f.update_answers(Ok(json!({ "state": "unknown" })));
    let (status, body) = f.update().await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    has(&body, &[&format!("is now at rev:{}.", &sig_hex(SOURCE)[..7])]);
}

#[tokio::test]
async fn a_refused_and_a_kept_merge_keep_their_advice_while_the_update_is_offered() {
    let f = fixture().await;
    f.behind_main();
    f.gateway.state.lock().unwrap().reviews.merge_answer = Some(Ok(json!({
        "state": "refused", "refusal": { "reason": "target_moved", "text": "the reason", "paths": [] }
    })));
    let mine = f.mine.clone();
    let (_, body) = f.post(&mine, "merge", "head=abc").await;
    has(merge_box(&body), &["Try again.", "main has new revisions", BUTTON]);

    let kept = json!({
        "reason": "locked", "text": "the reason", "by_handle": BOB_HANDLE, "at": NOW, "paths_total": 1,
        "paths": [{ "path": "a.umap", "kind": "locked", "owner_handle": BOB_HANDLE }],
    });
    f.gateway
        .state
        .lock()
        .unwrap()
        .reviews
        .merge_standing
        .insert(mine, (None, Some(kept)));
    let body = f.shown("").await;
    let advice = format!("Ask {BOB_HANDLE} to release it");
    has(
        merge_box(&body),
        &["The last merge did not go through", &advice, BUTTON],
    );
}

#[tokio::test]
async fn an_answer_that_nothing_was_changed_is_not_told_as_a_lost_one() {
    let f = fixture().await;
    f.behind_main();
    let reason = "preparing the update took too long and nothing was changed; try again";
    f.update_answers(Err((StatusCode::SERVICE_UNAVAILABLE, reason)));
    let (_, body) = f.update().await;
    let shown = merge_box(&body);
    has(shown, &["Nothing was changed.", BUTTON]);
    assert!(!shown.contains("may have landed"), "{shown}");

    f.update_answers(Err((StatusCode::SERVICE_UNAVAILABLE, "upstream gone")));
    let (_, body) = f.update().await;
    has(merge_box(&body), &["may have landed"]);
}

#[tokio::test]
async fn the_wait_for_the_new_head_ends() {
    let f = fixture().await;
    f.behind_main();
    f.lore.state.lock().unwrap().branches[1].latest = sig(7);
    f.based(MAIN, 7, MAIN);
    let updated = sig_hex(7);
    let body = f.shown(&format!("?updated={updated}&reads=7")).await;
    has(&body, &["data-live=", "reads=8"]);
    let body = f.shown(&format!("?updated={updated}&reads=8")).await;
    assert!(!body.contains("data-live="), "{body}");
    f.set(&f.mine.clone(), "state", json!("closed"));
    let body = f.shown(&format!("?updated={updated}")).await;
    assert!(!body.contains("data-live="), "{body}");
}

/// The merge base itself is the merge box's own read too, so the slow one here is the history behind the hint.
#[tokio::test]
async fn a_slow_history_holds_the_page_for_one_budget_and_the_update_stays() {
    let f = fixture().await;
    f.may_write();
    f.chain(1, 5);
    f.source(5, Some(("main", 2)));
    f.lore.state.lock().unwrap().branches[0].latest = sig(MAIN);
    f.based(MAIN, 5, 9);
    f.lore.state.lock().unwrap().late_history = Some((sig(5).to_vec(), COUNT_BUDGET * 8));
    let started = std::time::Instant::now();
    let body = f.shown("").await;
    assert!(started.elapsed() < COUNT_BUDGET * 2, "{:?}", started.elapsed());
    assert!(Fixture::offered(&body), "{body}");
    has(&body, &["main has new revisions this branch does not have."]);
}

#[tokio::test]
async fn a_gateway_without_the_route_says_updating_is_not_available() {
    let f = fixture().await;
    f.behind_main();
    let (status, body) = f.update().await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    has(&body, &["Updating from this page is not available"]);
}
