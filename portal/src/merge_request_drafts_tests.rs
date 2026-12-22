//! The draft comments on the merge request pages: where they show, what the review form sends, what a refusal keeps,
//! and what a gateway without them, or a read that fails, leaves of the page.

use axum::http::StatusCode;
use serde_json::{json, Value};

use crate::fake_issuer::USER_ID;
use crate::merge_request_files::tests::setup;
use crate::merge_request_pages::tests::{sig_hex, Fixture, BOB, REPO};

const GONE: &str = "Not sent: a pending comment on the list is gone.";
const MOVED: &str = "Not sent: the source branch has moved since this page was loaded.";

impl Fixture {
    /// Stores a draft of the caller's on `mine` and answers its id.
    fn draft(&self, body: &str, file: &str, line: i64, revision: &str, root: &str) -> String {
        let mut state = self.gateway.state.lock().unwrap();
        let caller = state.reviews.caller_id.clone();
        let held = state.reviews.drafts.entry((caller, self.mine.clone())).or_default();
        let id = format!("00000000-0000-4000-a000-{:012x}", held.len() + 1);
        let side = if line > 0 { "new" } else { "" };
        held.push(json!({
            "id": id, "body": body, "file": file, "line": line, "side": side, "revision": revision,
            "thread_root": root, "created_at": crate::fake_gateway::review::NOW,
        }));
        id
    }

    fn kept_drafts(&self) -> Vec<Value> {
        let state = self.gateway.state.lock().unwrap();
        let key = (state.reviews.caller_id.clone(), self.mine.clone());
        state.reviews.drafts.get(&key).cloned().unwrap_or_default()
    }

    /// `mine` as Bob's, so the caller may give a verdict on it.
    fn reviewing(&self) {
        self.set(&self.mine, "author_id", json!(BOB));
    }

    async fn conversation(&self) -> (StatusCode, String) {
        self.page(&self.path(&self.mine)).await
    }
}

/// The listed draft ids of the first popover of `body`.
fn listed(body: &str) -> Vec<String> {
    let popover = &body[body.find(r#"aria-label="Finish your review""#).expect("a popover")..];
    let popover = &popover[..popover.find("</form>").unwrap()];
    popover
        .split(r#"name="draft_ids" value=""#)
        .skip(1)
        .map(|rest| rest[..rest.find('"').unwrap()].to_string())
        .collect()
}

fn checked(body: &str, verdict: &str) -> bool {
    body.contains(&format!(r#"name="verdict" value="{verdict}" checked"#))
}

/// The card of draft `id` and what follows it, up to the next row of the diff.
fn card<'a>(body: &'a str, id: &str) -> &'a str {
    let start = body
        .find(&format!(r#"id="d-{id}""#))
        .unwrap_or_else(|| panic!("no card {id}: {body}"));
    let rest = &body[start..];
    &rest[..rest.find("</tr>").unwrap_or(rest.len())]
}

#[tokio::test]
async fn drafts_sit_in_place_and_the_popovers_list_exactly_them() {
    let f = setup().await;
    f.line_comment("Root of a thread", "src/a.txt", 10, "new", &sig_hex(5));
    let root = "00000000-0000-4000-9000-000000000001";
    let on_row = f.draft("On the added line", "src/a.txt", 10, &sig_hex(5), "");
    let on_file = f.draft("On the whole file", "src/a.txt", 0, &sig_hex(5), "");
    let older = f.draft("From before the push", "src/a.txt", 10, &sig_hex(4), "");
    let reply = f.draft("A pending reply", "", 0, "", root);
    let elsewhere = f.draft("No diff of this one", "gone.txt", 3, &sig_hex(5), "");
    let general = f.draft("About the whole request", "", 0, "", "");
    let (status, body) = f.files().await;
    assert_eq!(status, StatusCode::OK, "{body}");

    assert!(card(&body, &on_row).contains("On the added line"), "{body}");
    assert!(card(&body, &on_row).contains("Pending, only you see it"), "{body}");
    assert!(
        card(&body, &older).contains("on line 10 at"),
        "the older revision is named: {body}"
    );
    assert!(
        body.find(&format!(r#"id="d-{on_file}""#)) < body.find(r#"<table class="dv">"#),
        "{body}"
    );
    assert!(
        body.find(&format!(r#"id="d-{reply}""#)) > body.find("Root of a thread"),
        "{body}"
    );
    assert!(card(&body, &elsewhere).contains("No diff of this one"), "{body}");
    assert!(
        !body.contains(&format!(r#"id="d-{general}""#)),
        "no place on this page: {body}"
    );

    let all = [&on_row, &on_file, &older, &reply, &elsewhere, &general].map(String::clone);
    assert_eq!(listed(&body), all, "the list is the drafts, oldest first");
    assert_eq!(body.matches(r#"aria-label="Finish your review""#).count(), 2, "{body}");
    assert_eq!(
        body.matches(&format!(r#"name="draft_ids" value="{on_row}""#)).count(),
        2,
        "{body}"
    );
    assert!(body.contains("6 comments go out with this review"), "{body}");
    assert!(body.contains("a.txt line 10, older revision"), "{body}");
    assert!(body.contains("Reply on a.txt line 10"), "{body}");
    assert!(body.contains("On the merge request"), "{body}");
}

#[tokio::test]
async fn a_review_sends_the_ids_listed_and_the_head_shown() {
    let f = setup().await;
    f.reviewing();
    let first = f.draft("One", "src/a.txt", 10, &sig_hex(5), "");
    let second = f.draft("Two", "", 0, "", "");
    let (_, body) = f.conversation().await;
    assert_eq!(listed(&body), [first.clone(), second.clone()]);
    assert!(checked(&body, "approve"), "a fresh popover offers Approve: {body}");

    let head = sig_hex(5);
    let form = format!("from=review&verdict=comment&body=&head={head}&draft_ids={first}&draft_ids={second}");
    let location = f.redirect(&f.mine, "review", &form).await;
    assert_eq!(location, f.path(&f.mine));
    let sent = f.sent("review");
    assert_eq!(sent[0]["draft_ids"], json!([first, second]));
    assert_eq!(
        (&sent[0]["head"], &sent[0]["verdict"]),
        (&json!(head), &json!("comment"))
    );
    assert!(f.kept_drafts().is_empty());
    let (_, body) = f.conversation().await;
    assert!(body.contains("No pending comments."), "{body}");
    let reviewers = f.gateway.state.lock().unwrap().reviews.reviewers[&f.mine].len();
    assert_eq!(reviewers, 1, "a comment records no reviewer");
}

#[tokio::test]
async fn a_refused_review_keeps_the_body_the_verdict_and_the_drafts_and_never_turns_into_approve() {
    let f = setup().await;
    f.reviewing();
    let id = f.draft("Kept", "src/a.txt", 10, &sig_hex(5), "");
    for (form, banner, verdict) in [
        (
            format!("head={}&draft_ids={id}&draft_ids=missing", sig_hex(5)),
            GONE,
            "comment",
        ),
        (format!("head={}&draft_ids={id}", sig_hex(4)), MOVED, "comment"),
        (format!("head={}&draft_ids={id}", sig_hex(4)), MOVED, "request_changes"),
    ] {
        for from in ["review", "head", "bar"] {
            let form = format!("from={from}&verdict={verdict}&body=Typed+summary&{form}");
            let (status, body) = f.post(&f.mine, "review", &form).await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert!(body.contains(banner), "{body}");
            assert!(body.contains(">Typed summary</textarea>"), "{body}");
            assert!(checked(&body, verdict), "{from}: {body}");
            assert!(!checked(&body, "approve"), "{from}: {body}");
            assert_eq!(
                body.matches(r#"<details class="pop-anchor" open>"#).count(),
                1,
                "{from}: {body}"
            );
            assert_eq!(
                body.contains("Files changed ·"),
                from != "review",
                "{from} draws its own page"
            );
        }
    }
    assert_eq!(f.kept_drafts().len(), 1);
}

#[tokio::test]
async fn a_review_of_a_closed_request_shows_the_text_it_did_not_send() {
    let f = setup().await;
    f.reviewing();
    let id = f.draft("Kept", "src/a.txt", 10, &sig_hex(5), "");
    f.set(&f.mine, "state", json!("closed"));
    let form = format!("from=review&verdict=comment&body=Typed+summary&draft_ids={id}");
    let (status, body) = f.post(&f.mine, "review", &form).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body.contains("Not sent: the merge request is no longer open."),
        "{body}"
    );
    assert!(body.contains("readonly>Typed summary</textarea>"), "{body}");
    assert!(!body.contains("Finish your review"), "no popover when closed: {body}");
    assert!(body.contains("Your pending comments"), "{body}");
    assert!(
        body.contains("/drafts/delete") && !body.contains("/drafts/edit"),
        "delete only: {body}"
    );

    let form = format!("from=conversation&draft={id}");
    let location = f.redirect(&f.mine, "drafts/delete", &form).await;
    assert_eq!(location, format!("{}?done=deleted", f.path(&f.mine)));
    let (_, body) = f.page(&location).await;
    assert!(body.contains("Pending comment deleted."), "{body}");
    assert!(!body.contains("Your pending comments"), "{body}");
}

#[tokio::test]
async fn the_author_is_offered_comment_alone() {
    let f = setup().await;
    let (_, body) = f.conversation().await;
    assert!(checked(&body, "comment"), "{body}");
    assert!(
        !body.contains(r#"value="approve""#) && !body.contains(r#"value="request_changes""#),
        "{body}"
    );
}

#[tokio::test]
async fn a_visitor_is_shown_and_asked_nothing_of_a_draft() {
    let f = setup().await;
    f.draft("Secret draft", "src/a.txt", 10, &sig_hex(5), "");
    for path in [f.path(&f.mine), format!("{}/files", f.path(&f.mine))] {
        let (_, body) = f.signed_out_page(&path).await;
        assert!(!body.contains("Secret draft") && !body.contains("drafts"), "{body}");
    }
    assert!(f.sent("drafts/list").is_empty());
}

#[tokio::test]
async fn another_reviewer_is_shown_nothing_of_a_draft() {
    let f = setup().await;
    f.draft("Secret draft", "src/a.txt", 10, &sig_hex(5), "");
    f.gateway.state.lock().unwrap().reviews.caller_id = BOB.to_string();
    for (status, body) in [f.files().await, f.conversation().await] {
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(
            !body.contains("Secret draft") && body.contains("No pending comments."),
            "{body}"
        );
    }
    assert_ne!(BOB, USER_ID);
}

#[tokio::test]
async fn drafts_unreadable_or_late_leave_the_page_and_send_none() {
    for late in [false, true] {
        let f = setup().await;
        f.reviewing();
        f.draft("Unseen", "src/a.txt", 10, &sig_hex(5), "");
        {
            let mut state = f.gateway.state.lock().unwrap();
            if late {
                state.reviews.drafts_delay = Some(crate::merge_request_drafts::DRAFTS_BUDGET * 3);
            } else {
                state.reviews.drafts_status = Some(StatusCode::SERVICE_UNAVAILABLE);
            }
        }
        for (status, body) in [f.files().await, f.conversation().await] {
            assert_eq!(status, StatusCode::OK, "{body}");
            assert!(
                body.contains("Your pending comments could not be read right now."),
                "{body}"
            );
            assert!(body.contains("This review sends none of them."), "{body}");
            assert!(
                !body.contains("Unseen") && !body.contains("name=\"draft_ids\""),
                "{body}"
            );
            assert!(body.contains(crate::browse_pages::tests::STALE), "partial: {body}");
        }
    }
}

#[tokio::test]
async fn a_gateway_without_drafts_shows_the_page_as_before() {
    let f = setup().await;
    // Revisions back to a fork point: the page's other reads are whole.
    f.chain(2, 5);
    f.gateway.state.lock().unwrap().reviews.without_drafts = true;
    let (_, body) = f.files_at("line=10&side=new").await;
    assert!(!body.contains("Finish your review"), "the author has none: {body}");
    assert!(
        !body.contains("Add to review") && !body.contains("pending comments"),
        "{body}"
    );
    f.reviewing();
    for (status, body) in [f.files().await, f.conversation().await] {
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(checked(&body, "approve"), "{body}");
        assert!(!body.contains(r#"value="comment""#), "{body}");
        assert!(
            !body.contains("pending comments") && !body.contains("Add to review"),
            "{body}"
        );
        assert!(!body.contains(crate::browse_pages::tests::STALE), "{body}");
    }
}

#[tokio::test]
async fn add_to_review_saves_a_draft_from_a_line_form_and_from_a_reply() {
    let f = setup().await;
    f.line_comment("Root of a thread", "src/a.txt", 10, "new", &sig_hex(5));
    let root = "00000000-0000-4000-9000-000000000001";
    let (_, body) = f.files_at("line=10&side=new").await;
    let form = &body[body.find(r#"id="c""#).unwrap()..];
    let (add, now) = (form.find("Add to review").unwrap(), form.find("Comment now").unwrap());
    assert!(add < now, "Enter presses the first button: {form}");
    let (_, body) = f.conversation().await;
    let form = &body[body.find(&format!(r#"name="thread_root" value="{root}""#)).unwrap()..];
    let (add, now) = (form.find("Add to review").unwrap(), form.find("Comment now").unwrap());
    assert!(add < now, "{form}");

    let form = format!(
        "from=files&file=src%2Fa.txt&line=10&side=new&revision={}&body=Off+by+one",
        sig_hex(5)
    );
    let location = f.redirect(&f.mine, "drafts", &form).await;
    let id = f.kept_drafts()[0]["id"].as_str().unwrap().to_string();
    assert_eq!(location, format!("{}/files?done=added#d-{id}", f.path(&f.mine)));
    let (_, body) = f.page(&location).await;
    assert!(body.contains("Added to your review."), "{body}");

    let form = format!("from=conversation&thread_root={root}&comment_id={root}&body=Agreed");
    let location = f.redirect(&f.mine, "drafts", &form).await;
    assert_eq!(location, format!("{}?done=added", f.path(&f.mine)));
    assert_eq!(f.kept_drafts()[1]["thread_root"], json!(root));
    assert!(f.sent("comments").is_empty(), "nothing was posted at once");
}

#[tokio::test]
async fn a_refused_draft_keeps_the_text_in_its_form() {
    let f = setup().await;
    f.line_comment("Root of a thread", "src/a.txt", 10, "new", &sig_hex(5));
    let root = "00000000-0000-4000-9000-000000000001";
    f.set(&f.mine, "state", json!("closed"));
    let (status, body) = f
        .post(
            &f.mine,
            "drafts",
            &format!("from=conversation&thread_root={root}&body=Late+reply"),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body.contains("Not added: the merge request is no longer open."),
        "{body}"
    );
    assert!(body.contains(r#"value="Late reply""#), "{body}");

    let form = format!(
        "from=files&file=src%2Fa.txt&line=10&side=new&revision={}&body=Late+line",
        sig_hex(5)
    );
    let (status, body) = f.post(&f.mine, "drafts", &form).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.contains(">Late line</textarea>"), "{body}");
}

#[tokio::test]
async fn saving_or_deleting_in_the_popover_keeps_the_summary_and_the_choice() {
    let f = setup().await;
    f.reviewing();
    let first = f.draft("First", "src/a.txt", 10, &sig_hex(5), "");
    let second = f.draft("Second", "src/a.txt", 0, &sig_hex(5), "");
    for from in ["review", "head", "bar"] {
        let form = format!(
            "from={from}&verdict=comment&body=Typed+summary&draft={first}&edit_{first}=Changed+{from}&edit_{second}=Second"
        );
        let (status, body) = f.post(&f.mine, "drafts/edit", &form).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.contains("Pending comment saved."), "{body}");
        assert!(
            body.contains(">Typed summary</textarea>") && checked(&body, "comment"),
            "{body}"
        );
        assert_eq!(f.kept_drafts()[0]["body"], json!(format!("Changed {from}")));
        assert!(!body.contains("<details open"), "no edit box is left open: {body}");
    }
    // An edit typed in another box, not saved, stays in its box.
    let form = format!(
        "from=review&verdict=request_changes&body=Typed+summary&draft={second}&edit_{first}=Unsaved&edit_{second}=Second"
    );
    let (status, body) = f.post(&f.mine, "drafts/delete", &form).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("Pending comment deleted."), "{body}");
    assert!(
        body.contains(">Typed summary</textarea>") && checked(&body, "request_changes"),
        "{body}"
    );
    assert!(
        body.contains(">Unsaved</textarea>") && body.contains("<details open>"),
        "{body}"
    );
    assert_eq!(listed(&body), std::slice::from_ref(&first));

    let (status, body) = f
        .post(&f.mine, "drafts/delete", &format!("from=review&draft={second}"))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.contains("That pending comment is gone."), "{body}");

    let location = f
        .redirect(
            &f.mine,
            "drafts/edit",
            &format!("from=files&draft={first}&body=In+place"),
        )
        .await;
    assert_eq!(location, format!("{}/files?done=saved#d-{first}", f.path(&f.mine)));
    assert_eq!(f.kept_drafts()[0]["body"], json!("In place"));
}

/// The `head` each popover of `body` posts.
fn heads(body: &str) -> Vec<&str> {
    body.split(r#"name="head" value=""#)
        .skip(1)
        .map(|rest| &rest[..rest.find('"').unwrap()])
        .collect()
}

#[tokio::test]
async fn a_push_between_showing_the_popover_and_a_form_in_it_never_moves_the_review_to_the_new_head() {
    const NOTE: &str = "The source branch has moved since this page was loaded.";
    for from in ["review", "head", "bar"] {
        let popovers = if from == "review" { 1 } else { 2 };
        for case in [
            "save",
            "delete",
            "empty edit",
            "edit gone",
            "delete gone",
            "delete unavailable",
            "review gone",
        ] {
            let f = setup().await;
            f.reviewing();
            let id = f.draft("First", "src/a.txt", 10, &sig_hex(5), "");
            let kept = f.draft("Second", "src/a.txt", 0, &sig_hex(5), "");
            let (_, shown) = if from == "review" {
                f.conversation().await
            } else {
                f.files().await
            };
            let (old, new) = (sig_hex(5), sig_hex(6));
            assert_eq!(heads(&shown), vec![old.as_str(); popovers], "{shown}");
            assert!(!shown.contains(NOTE), "{shown}");

            f.source(6, Some(("main", 2)));
            let typed = format!("from={from}&verdict=approve&body=Typed+summary&head={old}");
            let (op, form, status) = match case {
                "save" => ("drafts/edit", format!("draft={id}&edit_{id}=Changed"), StatusCode::OK),
                "delete" => ("drafts/delete", format!("draft={id}"), StatusCode::OK),
                "empty edit" => ("drafts/edit", format!("draft={id}&edit_{id}="), StatusCode::BAD_REQUEST),
                "edit gone" => (
                    "drafts/edit",
                    "draft=gone&edit_gone=x".to_string(),
                    StatusCode::CONFLICT,
                ),
                "delete gone" => ("drafts/delete", "draft=gone".to_string(), StatusCode::CONFLICT),
                "delete unavailable" => {
                    let refusal = (StatusCode::SERVICE_UNAVAILABLE, "down");
                    f.gateway.state.lock().unwrap().reviews.write_refusal = Some(refusal);
                    ("drafts/delete", format!("draft={id}"), StatusCode::SERVICE_UNAVAILABLE)
                }
                _ => ("review", "draft_ids=gone".to_string(), StatusCode::CONFLICT),
            };
            let (answered, body) = f.post(&f.mine, op, &format!("{typed}&{form}")).await;
            f.gateway.state.lock().unwrap().reviews.write_refusal = None;
            assert_eq!(answered, status, "{from} {case}: {body}");
            assert_eq!(heads(&body), vec![old.as_str(); popovers], "{from} {case}: {body}");
            assert!(body.contains(NOTE), "{from} {case}: {body}");
            assert!(
                body.contains(">Typed summary</textarea>") && checked(&body, "approve"),
                "{from} {case}: {body}"
            );

            let submit =
                |head: &str| format!("from={from}&verdict=approve&body=Typed+summary&head={head}&draft_ids={kept}");
            let (status, body) = f.post(&f.mine, "review", &submit(heads(&body)[0])).await;
            assert_eq!(status, StatusCode::CONFLICT, "{from} {case}: {body}");
            assert!(body.contains(MOVED) && !body.contains(NOTE), "{from} {case}: {body}");
            assert!(checked(&body, "approve"), "{from} {case}: {body}");
            assert_eq!(heads(&body), vec![new.as_str(); popovers], "{from} {case}: {body}");

            // Told of the push and shown the new head, the reviewer may approve it.
            f.redirect(&f.mine, "review", &submit(heads(&body)[0])).await;
            assert_eq!(f.sent("review").last().unwrap()["head"], json!(new));
        }
    }
}

#[tokio::test]
async fn a_hostile_body_or_path_is_text() {
    let f = setup().await;
    f.reviewing();
    let hostile = r#"</textarea><script>alert(1)</script>"#;
    f.draft(hostile, "src/a.txt", 0, &sig_hex(5), "");
    f.draft("x", r#""><img src=x>/<b>"#, 1, &sig_hex(5), "");
    for (status, body) in [f.files().await, f.conversation().await] {
        assert_eq!(status, StatusCode::OK, "{body}");
        for raw in ["<script>alert", "<img src=x>", "<b>"].iter().take(2) {
            assert!(!body.contains(raw), "{raw}: {body}");
        }
    }
    f.set(&f.mine, "state", json!("merged"));
    let (_, body) = f.conversation().await;
    assert!(
        !body.contains("<script>alert") && !body.contains("<img src=x>"),
        "{body}"
    );
}

#[tokio::test]
async fn every_draft_form_needs_the_sessions_token_and_a_session() {
    let f = setup().await;
    let id = f.draft("Untouched", "", 0, "", "");
    for op in ["drafts", "drafts/edit", "drafts/delete", "review"] {
        let path = format!("/r/{REPO}/mr/{}/{op}", f.mine);
        let form = format!("csrf=wrong&draft={id}&body=x&verdict=comment");
        let (status, body) = f.post_raw(&path, &form).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{op}: {body}");

        let (status, location) = f.signed_out_post(&path, &form).await;
        assert_eq!(status, StatusCode::SEE_OTHER, "{op}");
        let location = location.expect("a Location");
        assert!(
            location.starts_with("/login?next=") && location.ends_with(REPO),
            "{op}: {location}"
        );
    }
    assert_eq!(f.kept_drafts().len(), 1);
    for op in ["drafts", "drafts/delete", "review"] {
        assert!(f.sent(op).is_empty(), "{op}");
    }
}
