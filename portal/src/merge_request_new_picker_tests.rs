//! The form's reviewer list, Update button and change summary: what was entered survives every round, a handle is sent
//! once, a list or a summary that cannot be read leaves a form that still sends.

use std::time::Duration;

use axum::http::StatusCode;
use lore_wire::lore::model::v1::{Branch, BranchPoint};
use lore_wire::lore::thin_client::v1::revision_diff_response::Payload;
use lore_wire::lore::thin_client::v1::{Action, DiffChange, NodeType, RevisionDiffResponse};
use serde_json::{json, Value};
use tonic::Code;

use crate::browse_pages::tests::STALE;
use crate::browse_pages::COUNT_BUDGET;
use crate::change_summary::SUMMARY_TIME;
use crate::lore::fake_lore::diff_header;
use crate::lore::history::DIFF_CAP;
use crate::merge_request_pages::tests::{branch_id, encoded, fixture, sig, Fixture, BOB_HANDLE, REPO};

const CY: &str = "Cy#0003";

/// `head` at revision `at`, forked from `main` at revision 2.
fn forked(f: &Fixture, head: &str, at: u8) {
    f.lore.state.lock().unwrap().branches.push(Branch {
        id: branch_id(head),
        name: head.to_string(),
        latest: sig(at),
        stack: vec![BranchPoint {
            branch_id: branch_id("main"),
            revision_signature: sig(2),
        }],
        ..Default::default()
    });
}

fn file(path: &str) -> RevisionDiffResponse {
    let change = DiffChange {
        path: path.to_string(),
        action: Action::Keep as i32,
        node_type: NodeType::File as i32,
        ..Default::default()
    };
    RevisionDiffResponse {
        payload: Some(Payload::Change(change)),
    }
}

/// `topic` (3 revisions ahead) and `other` (6 ahead) over the chain 1..=8, the diff changing `src/a.txt`, and the
/// reviewer list naming `BOB_HANDLE` and [`CY`].
async fn setup() -> Fixture {
    let f = fixture().await;
    f.chain(1, 8);
    forked(&f, "topic", 5);
    forked(&f, "other", 8);
    f.lore.state.lock().unwrap().diff = vec![file("src/a.txt")];
    listed(&f, &[BOB_HANDLE, CY]);
    f.gateway
        .state
        .lock()
        .unwrap()
        .reviews
        .users
        .push(("0c".repeat(16), CY.to_string()));
    f
}

fn listed(f: &Fixture, handles: &[&str]) {
    f.gateway.state.lock().unwrap().reviewer_candidates = Some(json!({ "handles": handles, "more": false }));
}

fn unlisted(f: &Fixture, status: StatusCode) {
    f.gateway.state.lock().unwrap().reviewer_candidates_status = Some((status, "refused".to_string()));
}

/// The form's text fields with `reviewers` typed and `picked` ticked.
fn entered(head: &str, reviewers: &str, picked: &[&str]) -> String {
    let mut form = format!(
        "base=main&head={head}&title=Kept+title&description=Kept+text&labels=art&draft=1&reviewers={}",
        encoded(reviewers)
    );
    for handle in picked {
        form.push_str(&format!("&reviewer={}", encoded(handle)));
    }
    form
}

async fn post(f: &Fixture, form: &str) -> (StatusCode, Option<String>, String) {
    tokio::time::timeout(Duration::from_secs(60), f.create(form))
        .await
        .expect("the form answers in time")
}

async fn open(f: &Fixture, query: &str) -> String {
    let path = format!("/r/{REPO}/mr/new?{query}");
    let (status, body) = tokio::time::timeout(Duration::from_secs(60), f.page(&path))
        .await
        .expect("the page answers in time");
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

fn ticked(body: &str, handle: &str) -> bool {
    body.contains(&format!(r#"name="reviewer" value="{handle}" checked>"#))
}

fn typed(body: &str, value: &str) -> bool {
    body.contains(&format!(r#"placeholder="Name#1234, Other#5678" value="{value}">"#))
}

fn kept_values(body: &str) {
    for text in [
        r#"value="Kept title""#,
        "Kept text",
        r#"name="labels" aria-label="Labels, comma-separated" placeholder="Comma-separated" value="art""#,
        r#"name="draft" value="1" checked"#,
    ] {
        assert!(body.contains(text), "{text} missing: {body}");
    }
}

fn summary(body: &str) -> &str {
    let at = body
        .find(r#"aria-label="Change summary""#)
        .unwrap_or_else(|| panic!("no summary: {body}"));
    body[at..].split("</form>").next().unwrap()
}

fn sent(f: &Fixture) -> Vec<Value> {
    f.creates().into_iter().map(|body| body["reviewers"].clone()).collect()
}

#[tokio::test]
async fn update_shows_the_new_branches_keeps_every_value_and_the_side_and_sends_nothing() {
    let f = setup().await;
    for (head, ahead) in [("topic", "3 ahead"), ("other", "6 ahead")] {
        let form = entered(head, "Zed#0009", &[CY]);
        let (status, _, body) = post(&f, &format!("{form}&show=update&side=preview")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(summary(&body).contains(ahead), "{head}: {body}");
        assert!(
            body.contains(&format!("describe main ← {head}, the branches last shown"))
                && body.contains(&format!(r#"<option value="{head}" selected>"#)),
            "{body}"
        );
        kept_values(&body);
        assert!(ticked(&body, CY) && typed(&body, "Zed#0009"), "{body}");
        assert!(
            body.contains(r#"<input type="hidden" name="side" value="preview">"#)
                && body.contains(r#"value="preview" formnovalidate class="on""#),
            "Update keeps the side: {body}"
        );
    }
    let (_, _, body) = post(&f, &format!("{}&show=update&side=write", entered("topic", "", &[]))).await;
    assert!(body.contains(r#"<textarea id="mr-description""#), "{body}");
    assert!(f.creates().is_empty(), "no review.create");
}

#[tokio::test]
async fn picks_and_typed_handles_survive_a_preview_a_refusal_and_a_list_that_fails_in_between() {
    let f = setup().await;
    let form = entered("topic", "Nobody#0000", &[CY]);

    let (status, _, body) = post(&f, &format!("{form}&show=preview")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        ticked(&body, CY) && !ticked(&body, BOB_HANDLE) && typed(&body, "Nobody#0000"),
        "{body}"
    );
    kept_values(&body);

    let (status, _, body) = post(&f, &form).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains("One of the reviewers is unknown or may not review here. Nothing was created.")
            && body.contains("Check the ticked people and the typed handles."),
        "{body}"
    );
    assert!(ticked(&body, CY) && typed(&body, "Nobody#0000"), "{body}");
    kept_values(&body);

    unlisted(&f, StatusCode::SERVICE_UNAVAILABLE);
    let (_, _, body) = post(&f, &form).await;
    assert!(
        typed(&body, "Nobody#0000, Cy#0003"),
        "the pick moves into the field: {body}"
    );
    assert!(
        !body.contains(r#"name="reviewer""#) && !body.contains("no longer on the list"),
        "{body}"
    );
    kept_values(&body);

    f.gateway.state.lock().unwrap().reviewer_candidates_status = None;
    let (_, _, body) = post(
        &f,
        &format!("{}&show=update", entered("topic", "Nobody#0000, Cy#0003", &[])),
    )
    .await;
    assert!(typed(&body, "Nobody#0000, Cy#0003"), "{body}");

    // A conflict with an open request of the same branches keeps them too.
    let (status, _, body) = post(&f, &entered("feature%2Fmine", "", &[CY])).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(ticked(&body, CY), "{body}");
    kept_values(&body);
}

#[tokio::test]
async fn a_handle_both_ticked_and_typed_is_sent_once() {
    let f = setup().await;
    let (status, _, body) = post(
        &f,
        &entered("topic", &format!("cy#0003, {BOB_HANDLE}"), &[CY, BOB_HANDLE]),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    assert_eq!(sent(&f), [json!([CY, BOB_HANDLE])]);
}

#[tokio::test]
async fn more_than_sixteen_reviewers_are_refused_on_the_form_with_everything_kept() {
    let f = setup().await;
    let many: Vec<String> = (0..16).map(|n| format!("p{n}#1000")).collect();
    let (status, _, body) = post(&f, &entered("topic", &many.join(", "), &[CY])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains("At most 16 reviewers. 17 are named. Nothing was created.")
            && body.contains("Remove some handles or untick some people."),
        "{body}"
    );
    assert!(ticked(&body, CY) && typed(&body, &many.join(", ")), "{body}");
    kept_values(&body);
    assert!(f.creates().is_empty(), "no review.create");

    // Sixteen, one of them ticked and typed, is sent.
    let (status, _, body) = post(
        &f,
        &entered("topic", &format!("{}, {CY}", many[..15].join(", ")), &[CY]),
    )
    .await;
    assert_eq!(f.creates().len(), 1, "{status}: {body}");
}

#[tokio::test]
async fn a_list_that_cannot_be_read_leaves_the_text_field_alone_and_the_form_sends() {
    for (refusal, delay) in [
        (Some(StatusCode::NOT_FOUND), None),
        (Some(StatusCode::FORBIDDEN), None),
        (Some(StatusCode::SERVICE_UNAVAILABLE), None),
        (None, Some(COUNT_BUDGET * 3)),
    ] {
        let f = setup().await;
        if let Some(status) = refusal {
            unlisted(&f, status);
        }
        f.gateway.state.lock().unwrap().reviewer_candidates_delay = delay;
        let body = open(&f, "base=main&head=topic").await;
        assert!(
            body.contains("The list of reviewers could not be read. Type handles, separated by commas."),
            "{refusal:?}: {body}"
        );
        assert!(
            !body.contains(r#"name="reviewer""#) && !body.contains("<details"),
            "{body}"
        );
        assert!(!body.contains("banner err") && !body.contains(STALE), "{body}");
        let (status, _, body) = post(&f, &entered("topic", CY, &[])).await;
        assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    }
}

#[tokio::test]
async fn a_pick_the_list_no_longer_holds_moves_into_the_field_and_a_cut_list_says_so() {
    let f = setup().await;
    listed(&f, &[BOB_HANDLE]);
    let (_, _, body) = post(&f, &format!("{}&show=update", entered("topic", "", &[CY, BOB_HANDLE]))).await;
    assert!(ticked(&body, BOB_HANDLE) && typed(&body, CY), "{body}");
    assert!(
        body.contains("Cy#0003 is no longer on the list, so it is in the field above.")
            && body.contains("Reviewers: 1 picked"),
        "{body}"
    );
    assert!(!body.contains("The list is cut"), "{body}");
    f.gateway.state.lock().unwrap().reviewer_candidates = Some(json!({ "handles": [BOB_HANDLE], "more": true }));
    let body = open(&f, "base=main&head=topic").await;
    assert!(
        body.contains("The list is cut at 100 names.") && body.contains("Choose reviewers"),
        "{body}"
    );
}

#[tokio::test]
async fn a_summary_past_its_deadline_is_left_out_and_the_form_still_sends() {
    let f = setup().await;
    {
        let mut lore = f.lore.state.lock().unwrap();
        // The summary diffs from the merge base and lists the head's revisions; mergeability diffs from main.
        let main = lore.branches[0].latest.clone();
        let header = diff_header((main.clone(), 9), (sig(5), 5), Some(sig(2)));
        lore.diffs.insert((main.to_vec(), sig(5).to_vec()), vec![header]);
        lore.late_diff = Some((sig(2).to_vec(), SUMMARY_TIME * 3));
        lore.late_history = Some((sig(5).to_vec(), SUMMARY_TIME * 3));
    }
    let started = std::time::Instant::now();
    let body = open(&f, "base=main&head=topic").await;
    assert!(
        started.elapsed() < SUMMARY_TIME * 2,
        "one deadline, not one per read: {:?}",
        started.elapsed()
    );
    assert!(summary(&body).contains("The summary could not be read"), "{body}");
    assert!(body.contains("Can merge without conflicts"), "{body}");
    let (status, _, body) = post(&f, &entered("topic", "", &[CY])).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
}

#[tokio::test]
async fn a_late_history_keeps_the_files_and_a_failed_diff_keeps_the_revisions() {
    let f = setup().await;
    f.lore.state.lock().unwrap().late_history = Some((sig(5).to_vec(), SUMMARY_TIME * 3));
    let body = open(&f, "base=main&head=topic").await;
    let shown = summary(&body);
    assert!(shown.contains("1 file") && !shown.contains("ahead"), "{shown}");

    f.lore.state.lock().unwrap().late_history = None;
    f.lore.state.lock().unwrap().refuse_method = Some(("RevisionDiff", Code::Unavailable));
    let body = open(&f, "base=main&head=topic").await;
    let shown = summary(&body);
    assert!(shown.contains("3 ahead"), "{shown}");
    assert!(
        !shown.contains("<dt>Files</dt>") && !shown.contains("<dt>Lines</dt>"),
        "{shown}"
    );
    let (status, _, body) = post(&f, &entered("topic", "", &[])).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
}

#[tokio::test]
async fn a_cut_diff_marks_its_counts_and_shows_no_zero_lines() {
    let f = setup().await;
    f.lore.state.lock().unwrap().diff = (0..=DIFF_CAP).map(|i| file(&format!("f{i}"))).collect();
    let body = open(&f, "base=main&head=topic").await;
    let shown = summary(&body);
    assert!(shown.contains("<dd>1,000+ files</dd>"), "{shown}");
    assert!(
        !shown.contains("<dt>Lines</dt>") && !shown.contains("<dt>Binary</dt>"),
        "{shown}"
    );
    assert_eq!(
        shown.matches(r#"class="fl-row""#).count(),
        10,
        "the first files only: {shown}"
    );
    assert!(shown.contains("The first files only."), "{shown}");
}

#[tokio::test]
async fn hostile_handles_labels_and_paths_are_escaped() {
    let f = setup().await;
    let hostile = r#""><script>x</script>#1"#;
    listed(&f, &[hostile]);
    f.lore.state.lock().unwrap().diff = vec![file("<img src=x>.txt")];
    let form = format!(
        "base=main&head=topic&labels={}&reviewers={}&reviewer={}&show=update",
        encoded("<b>bold</b>"),
        encoded("<i>typed</i>"),
        encoded(hostile)
    );
    let (status, _, body) = post(&f, &form).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    for raw in ["<script>x</script>", "<b>bold</b>", "<i>typed</i>", "<img src=x>"] {
        assert!(!body.contains(raw), "{raw} unescaped: {body}");
    }
    for shown in [
        "&lt;script&gt;",
        "&lt;b&gt;bold",
        "&lt;i&gt;typed",
        "&lt;img src=x&gt;.txt",
    ] {
        assert!(body.contains(shown), "{shown} missing: {body}");
    }
}

#[tokio::test]
async fn update_without_the_csrf_token_is_refused() {
    let f = setup().await;
    let (status, _) = f
        .post_raw(&format!("/r/{REPO}/mr/new"), "base=main&head=topic&show=update")
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

fn approvals_line(body: &str) -> Option<&str> {
    let at = body.find("<div class=\"help\"><b>")?;
    body[at..].split("</div>").next()
}

fn ask(f: &Fixture, main: Option<i64>, review_required: bool) {
    let mut state = f.gateway.state.lock().unwrap();
    state.reviews.rules = Some(json!({
        "review_required": review_required, "round_limit": 3, "approvals_required": 1, "override_allowed": true,
        "revision": 1,
    }));
    let numbers = main.map(|n| vec![(crate::merge_request_pages::tests::branch_hex("main"), n)]);
    state.reviews.approvals = (numbers.unwrap_or_default(), 1);
}

#[tokio::test]
async fn the_line_under_reviewers_says_what_the_target_shown_asks_for() {
    let f = setup().await;
    ask(&f, Some(2), true);
    let body = open(&f, "base=main&head=topic").await;
    assert_eq!(
        approvals_line(&body),
        Some(
            "<div class=\"help\"><b>main needs 2 approvals.</b> After one reviewer has given 3 verdicts (the round limit), \
             the merge stops waiting for approvals; changes requested still block."
        ),
        "{body}"
    );
    assert!(
        body.contains("the locks and the approvals line describe main ← topic"),
        "{body}"
    );

    // Update to a target without a number of its own: the repository's one, for that target.
    let form = entered("topic", "Zed#0009", &[CY]).replace("base=main", "base=other");
    let (status, _, body) = post(&f, &format!("{form}&show=update")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        approvals_line(&body)
            .unwrap()
            .contains("<b>other needs 1 approval.</b>"),
        "{body}"
    );
    kept_values(&body);

    ask(&f, Some(0), true);
    let body = open(&f, "base=main&head=topic").await;
    assert_eq!(
        approvals_line(&body),
        Some("<div class=\"help\"><b>main needs no approvals.</b>")
    );
}

#[tokio::test]
async fn no_line_while_review_is_off_or_the_rules_are_not_read_and_the_form_still_sends() {
    let f = setup().await;
    ask(&f, Some(2), false);
    let body = open(&f, "base=main&head=topic").await;
    assert!(!body.contains("needs 2 approvals"), "{body}");

    ask(&f, Some(2), true);
    f.gateway.state.lock().unwrap().review_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    let body = open(&f, "base=main&head=topic").await;
    assert!(!body.contains("approvals.</b>"), "{body}");

    let f = setup().await;
    ask(&f, Some(2), true);
    f.gateway.state.lock().unwrap().reviews.without_approvals = true;
    let body = open(&f, "base=main&head=topic").await;
    assert!(
        approvals_line(&body).unwrap().contains("main needs 1 approval."),
        "{body}"
    );
    let (status, _, body) = post(&f, &entered("topic", "", &[])).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
}
