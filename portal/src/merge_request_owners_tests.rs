//! Code owners in the merge box and the button that asks them.

use axum::http::StatusCode;
use serde_json::{json, Value};

use super::{escaped, fixture, merge_box, Fixture, REPO};

const ASK: &str = "Ask the owners for a review";
const MAPS: &str = "Content/Maps/";
const CPP: &str = "Source/**/*.cpp";

fn owner(handle: &str) -> Value {
    json!({ "handle": handle, "author": false, "reviewer": false, "approved": false, "may_review": true })
}

fn rule(pattern: &str, state: &str, owners: Vec<Value>) -> Value {
    json!({ "pattern": pattern, "state": state, "count": 1, "example": "a/b", "owners": owners })
}

fn gate(state: &str, lifted: &str, rules: Vec<Value>) -> Value {
    let awaited = lifted.is_empty() && (state != "known" || rules.iter().any(|r| r["state"] != "met"));
    json!({ "state": state, "awaited": awaited, "lifted": lifted, "rules": rules })
}

impl Fixture {
    /// `mr` with the code owners `view`; a gate that is awaited adds a blocker line of its own.
    fn owned(&self, mr: &str, view: Value) {
        let lines = match view["awaited"].as_bool() {
            Some(true) => vec!["waiting for a code owner of x to approve the current head: y".to_string()],
            _ => Vec::new(),
        };
        let mut state = self.gateway.state.lock().unwrap();
        state.reviews.code_owners.insert(mr.to_string(), (view, lines));
    }

    async fn box_of(&self, mr: &str) -> String {
        let (status, body) = self.page(&self.path(mr)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        merge_box(&body).to_string()
    }
}

fn has(shown: &str, texts: &[&str]) {
    for text in texts {
        assert!(shown.contains(text), "{text} missing: {shown}");
    }
}

fn lacks(shown: &str, texts: &[&str]) {
    for text in texts {
        assert!(!shown.contains(text), "{text} present: {shown}");
    }
}

/// `text` in the head's sentence, which draws mono text so that a long pattern wraps.
fn named(text: &str) -> String {
    format!(
        r#"<span class="mono" style="overflow-wrap: anywhere">{}</span>"#,
        text.replace('/', "&#x2f;")
    )
}

fn mono(text: &str) -> String {
    format!(r#"<span class="mono">{}</span>"#, text.replace('/', "&#x2f;"))
}

#[tokio::test]
async fn two_waiting_rules_show_their_owners_and_offer_the_author_the_button() {
    let f = fixture().await;
    let mut lost = owner("diego.r");
    lost["may_review"] = json!(false);
    let mut unread = owner("ula");
    unread.as_object_mut().unwrap().remove("may_review");
    unread["right_unread"] = json!(true);
    f.owned(
        &f.mine,
        gate(
            "known",
            "",
            vec![
                rule(MAPS, "waiting", vec![owner("elena.r"), lost]),
                rule(CPP, "waiting", vec![unread]),
            ],
        ),
    );
    let shown = f.box_of(&f.mine).await;
    has(
        &shown,
        &[
            "Not ready to merge",
            "Waiting for the code owners of 2 rules.",
            &format!("Waiting for an owner of {}", mono(MAPS)),
            &format!("Waiting for an owner of {}", mono(CPP)),
            "may no longer review",
            "elena.r",
            "ula",
            "An owner&#x27;s approval at this revision meets a rule.",
            ASK,
            &format!("action=\"{}/ask-owners\"", escaped(&f.path(&f.mine))),
            r#"name="csrf""#,
        ],
    );
    assert_eq!(
        shown.matches("may no longer review").count(),
        1,
        "an unread right is not a lost one: {shown}"
    );
    lacks(
        &shown,
        &[
            "Ask a reviewer to review this revision",
            "waiting for a code owner of x",
        ],
    );
}

#[tokio::test]
async fn a_single_waiting_rule_is_named_and_others_see_no_button() {
    let f = fixture().await;
    let mut met = rule(MAPS, "met", vec![owner("elena.r")]);
    met["owners"][0]["approved"] = json!(true);
    let mut own = rule("Docs/", "met", vec![owner("Ann#1234")]);
    own["owners"][0]["author"] = json!(true);
    let approval =
        json!({ "user_id": "bob-id", "handle": "Bob#5678", "state": "approved", "current": true, "rounds": 1 });
    f.gateway
        .state
        .lock()
        .unwrap()
        .reviews
        .reviewers
        .insert(f.theirs.clone(), vec![approval]);
    f.owned(
        &f.theirs,
        gate(
            "known",
            "",
            vec![met, own, rule(CPP, "waiting", vec![owner("jonas.l")])],
        ),
    );
    let shown = f.box_of(&f.theirs).await;
    has(
        &shown,
        &[
            &format!("Waiting for an owner of {}.", named(CPP)),
            &format!("{}: approved by elena.r", mono(MAPS)),
            &format!("{}: the author is an owner", mono("Docs/")),
            "An owner&#x27;s approval at this revision meets a rule.",
        ],
    );
    lacks(&shown, &[ASK, "ask-owners"]);
}

#[tokio::test]
async fn nobody_left_to_ask_means_no_button() {
    let mut asked = owner("elena.r");
    asked["reviewer"] = json!(true);
    let mut lost = owner("diego.r");
    lost["may_review"] = json!(false);
    let f = fixture().await;
    f.owned(
        &f.mine,
        gate("known", "", vec![rule(MAPS, "waiting", vec![asked, lost])]),
    );
    let shown = f.box_of(&f.mine).await;
    has(&shown, &["elena.r, asked", "may no longer review"]);
    lacks(&shown, &[ASK]);
}

#[tokio::test]
async fn files_not_read_and_a_failed_read_say_so() {
    for (state, detail, line, foot) in [
        (
            "reading",
            "The changed files are still being read.",
            "Code owners: the changed files are still being read",
            "Reload in a moment.",
        ),
        (
            "unreadable",
            "The changed files could not be read, so the code owners are not known.",
            "Code owners: reading the changed files failed",
            "It is tried again with a growing pause.",
        ),
    ] {
        let f = fixture().await;
        f.owned(&f.mine, gate(state, "", Vec::new()));
        let shown = f.box_of(&f.mine).await;
        has(&shown, &["Not ready to merge", detail, line, foot]);
        let head = &shown[..shown.find("mbox-title").unwrap()];
        assert_eq!(head.contains("<circle"), state == "reading", "{head}");
        lacks(&shown, &[ASK]);
    }
}

#[tokio::test]
async fn a_rule_nobody_can_meet_says_an_admin_has_to_change_the_list() {
    let f = fixture().await;
    let mut lost = owner("diego.r");
    lost["may_review"] = json!(false);
    f.owned(
        &f.mine,
        gate(
            "known",
            "",
            vec![
                rule("Config/", "unmeetable", vec![lost]),
                rule("Tools/", "unmeetable", Vec::new()),
            ],
        ),
    );
    let shown = f.box_of(&f.mine).await;
    has(
        &shown,
        &[
            &format!(
                "Nobody can meet the rules for {} and {}.",
                named("Config/"),
                named("Tools/")
            ),
            "An admin has to change the code owners list in Settings.",
            &format!("{}: none of its owners may review this repository", mono("Config/")),
            &format!("{}: no owner is left", mono("Tools/")),
            "Asking for a review cannot help.",
            r#"mbox-ico err"#,
        ],
    );
    lacks(&shown, &[ASK]);
}

#[tokio::test]
async fn lifted_code_owners_are_said_on_a_ready_box() {
    for (lifted, override_head, detail, line) in [
        (
            "override",
            true,
            "The author&#x27;s override lifts the review, code owners included: verified by hand.",
            format!("Code owners of {} not awaited: overridden", mono(MAPS)),
        ),
        (
            "round_limit",
            false,
            "The round limit is reached, so the merge no longer waits for code owners.",
            format!("Code owners of {}: round limit reached", mono(MAPS)),
        ),
    ] {
        let f = fixture().await;
        if override_head {
            let head = {
                let state = f.gateway.state.lock().unwrap();
                state
                    .reviews
                    .merge_requests
                    .iter()
                    .find(|mr| mr["id"] == f.mine.as_str())
                    .unwrap()["source_head"]
                    .clone()
            };
            f.gateway
                .state
                .lock()
                .unwrap()
                .reviews
                .overrides
                .insert(f.mine.clone(), head);
        }
        f.owned(
            &f.mine,
            gate("known", lifted, vec![rule(MAPS, "waiting", vec![owner("elena.r")])]),
        );
        let shown = f.box_of(&f.mine).await;
        has(
            &shown,
            &[
                "Ready to merge",
                detail,
                &line,
                "No changes requested",
                "Merge it with the Lore client.",
            ],
        );
        lacks(&shown, &[ASK, "Waiting for an owner", "are overridden"]);
    }
}

#[tokio::test]
async fn an_older_gateway_draws_the_box_as_before() {
    let f = fixture().await;
    let shown = f.box_of(&f.mine).await;
    has(&shown, &["Ready to merge"]);
    lacks(&shown, &["Code owners", "code owner", ASK]);
}

#[tokio::test]
async fn the_button_asks_once_and_the_page_names_who_was_not_asked() {
    let f = fixture().await;
    f.owned(
        &f.mine,
        gate("known", "", vec![rule(MAPS, "waiting", vec![owner("elena.r")])]),
    );
    f.gateway.state.lock().unwrap().reviews.owners_asked = Some(Ok(json!({
        "asked": ["elena.r", "jonas.l"],
        "not_asked": [
            { "handle": "diego.r", "reason": "no_right" },
            { "handle": "priya.s", "reason": "full" },
            { "handle": "ula<b>", "reason": "right_unread" },
        ],
    })));
    let (status, body) = f.post(&f.mine, "ask-owners", "").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    has(
        &body,
        &[
            "Asked elena.r and jonas.l for a review. Not asked: diego.r, who may no longer review this repository; \
         ula&lt;b&gt;, whose right to review could not be read just now; priya.s, because a merge request holds at \
         most 16 reviewers.",
        ],
    );
    let asks = |f: &Fixture| f.review_calls().iter().filter(|p| p.ends_with("/ask-owners")).count();
    assert_eq!(asks(&f), 1);
}

#[tokio::test]
async fn two_empty_lists_take_the_words_from_the_gate() {
    for (waits, text) in [
        (
            true,
            "Nobody was asked: there is no owner to ask, and the merge still waits for the code owners.",
        ),
        (false, "Nobody was asked: the merge no longer waits for code owners."),
    ] {
        let f = fixture().await;
        let rules = if waits {
            vec![rule("Tools/", "unmeetable", Vec::new())]
        } else {
            Vec::new()
        };
        f.owned(&f.mine, gate("known", "", rules));
        f.gateway.state.lock().unwrap().reviews.owners_asked = Some(Ok(json!({ "asked": [], "not_asked": [] })));
        let (status, body) = f.post(&f.mine, "ask-owners", "").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        has(&body, &[text]);
    }
}

#[tokio::test]
async fn a_refused_ask_shows_reviews_reason_and_a_form_without_the_token_asks_nothing() {
    let f = fixture().await;
    f.gateway.state.lock().unwrap().reviews.owners_asked =
        Some(Err((StatusCode::CONFLICT, "the changed files are not known yet")));
    let (status, body) = f.post(&f.mine, "ask-owners", "").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    has(&body, &["The changed files are not known yet."]);
    let before = f.review_calls().len();
    let (status, _) = f
        .post_raw(&format!("/r/{REPO}/mr/{}/ask-owners", f.mine), "csrf=wrong")
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(f.review_calls().len(), before);
}
