//! Late replies, deleted source branches and their cleanup over the fake issuer, loreserver and gateway: the merge
//! request page, the Branches page, the lists and Settings. Each test has its own time limit, so a hang fails in
//! seconds.

use std::future::Future;
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use lore_wire::lore::model::v1::Branch;
use serde_json::{json, Value};
use tonic::codegen::Bytes;

use crate::fake_gateway::review::NOW;
use crate::merge_request_pages::tests::{
    branch_hex, branch_id, escaped, fixture, Fixture, BOB, BOB_HANDLE, MINE, REPO,
};

const LIMIT: Duration = Duration::from_secs(30);

async fn limited(test: impl Future<Output = ()>) {
    tokio::time::timeout(LIMIT, test)
        .await
        .expect("the test ran past its time limit");
}

const UNCONFIRMED: &str = "Could not confirm the delete: the server could not be reached. Try again.";
const BUTTON: &str = r#"data-open="delete-source">Delete source branch</a>"#;

/// The signature of `byte` repeated, as the pages write it.
fn head_of(byte: u8) -> String {
    format!("{byte:02x}").repeat(32)
}

impl Fixture {
    fn grant(&self, actions: &[&str]) {
        self.gateway.state.lock().unwrap().actions = Some(actions.iter().map(|a| a.to_string()).collect());
    }

    /// Makes `mine` merged at the head its source branch is at.
    fn merged(&self) -> String {
        let mine = self.mine.clone();
        self.set(&mine, "state", json!("merged"));
        self.set(&mine, "source_head", json!(head_of(2)));
        self.set(&mine, "merged_at", json!(NOW));
        mine
    }

    fn add_branch(&self, name: &str, latest: u8) {
        self.lore.state.lock().unwrap().branches.push(Branch {
            id: branch_id(name),
            name: name.to_string(),
            latest: Bytes::from(vec![latest; 32]),
            ..Default::default()
        });
    }

    /// Adds a merge request from branch `name` in `state`, merged at the head of `byte`.
    fn add(&self, name: &str, state: &str, byte: u8) -> String {
        let mut fake = self.gateway.state.lock().unwrap();
        let added = fake
            .reviews
            .add(REPO, &branch_hex(name), &branch_hex("main"), name, BOB, state);
        let id = added["id"].as_str().unwrap().to_string();
        let last = fake.reviews.merge_requests.last_mut().unwrap();
        last["source_head"] = json!(head_of(byte));
        id
    }

    fn answers(&self, mr: &str, answer: Value) {
        let mut state = self.gateway.state.lock().unwrap();
        state.reviews.deletions.insert(mr.to_string(), answer);
    }

    fn calls_to(&self, suffix: &str) -> Vec<Value> {
        self.gateway
            .calls()
            .into_iter()
            .filter(|c| c.path.ends_with(suffix))
            .map(|c| c.body)
            .collect()
    }

    fn command(&self, name: &str, id: &str) -> String {
        escaped(&format!("lore branch create {name} --id {}", branch_hex(id)))
    }

    /// Posts `form` to `path` of `REPO` with the session's CSRF token: the status and the body.
    async fn submit(&self, path: &str, form: &str) -> (StatusCode, String) {
        let request = Request::post(format!("/r/{REPO}/{path}"))
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        let form = format!("csrf={}&{form}", self.session.csrf);
        let (status, _, body) = self.respond(request, Body::from(form)).await;
        (status, body)
    }
}

#[tokio::test]
async fn a_merged_or_closed_request_takes_a_reply_and_a_resolve_and_no_new_thread() {
    limited(async {
        for state in ["merged", "closed"] {
            let f = fixture().await;
            let mine = f.mine.clone();
            f.set(&mine, "state", json!(state));
            let root = "00000000-0000-4000-9000-000000000001";
            f.gateway.state.lock().unwrap().reviews.comments.insert(
                mine.clone(),
                vec![json!({
                    "id": root, "author_id": BOB, "author_handle": BOB_HANDLE, "body": "fog pops", "file": "",
                    "line": 0, "side": "", "revision": "", "thread_root": "", "resolved": 0, "created_at": NOW,
                })],
            );
            let (status, body) = f.page(&f.path(&mine)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert!(body.contains(r#"aria-label="Reply""#), "{state}: {body}");
            assert!(body.contains("Resolve thread"), "{state}: {body}");
            assert!(!body.contains("Leave a comment"), "{state}: {body}");
            let reply = f
                .redirect(&mine, "comment", &format!("thread_root={root}&body=in+ASH-41"))
                .await;
            assert_eq!(reply, f.path(&mine), "{state}");
            f.redirect(&mine, "resolve", &format!("comment_id={root}")).await;
            let (_, body) = f.page(&f.path(&mine)).await;
            assert!(
                body.contains("in ASH-41") && body.contains("Resolved by"),
                "{state}: {body}"
            );
        }
    })
    .await;
}

#[tokio::test]
async fn delete_source_branch_is_offered_only_where_review_would_delete_it() {
    limited(async {
        let f = fixture().await;
        let mine = f.merged();
        let (_, body) = f.page(&f.path(&mine)).await;
        assert!(!body.contains(BUTTON), "without write: {body}");
        assert_eq!(
            body.matches("Merged into <span class=\"ref\">main</span>").count(),
            1,
            "said once: {body}"
        );

        f.grant(&["read", "write"]);
        let (_, body) = f.page(&f.path(&mine)).await;
        assert!(body.contains(BUTTON), "{body}");
        assert!(body.contains("is still at the merged revision."), "{body}");
        assert!(body.contains(&f.command(MINE, MINE)), "{body}");
        assert!(!body.contains("data-opened"), "{body}");
        let (_, body) = f.page(&format!("{}?confirm=delete-source", f.path(&mine))).await;
        assert!(body.contains(r#"open data-opened="1""#), "{body}");
        assert!(body.contains("rev:0202020, merged in !1"), "{body}");

        // Another open request uses the branch.
        let other = f.add(MINE, "open", 2);
        let (_, body) = f.page(&f.path(&mine)).await;
        assert!(!body.contains(BUTTON), "in use: {body}");
        f.set(&other, "state", json!("closed"));

        // The branch moved after the merge.
        f.set(&mine, "source_head", json!(head_of(9)));
        let (_, body) = f.page(&f.path(&mine)).await;
        assert!(!body.contains(BUTTON), "moved: {body}");
        f.set(&mine, "source_head", json!(head_of(2)));

        // A gateway without the ops: nothing is offered.
        f.gateway.state.lock().unwrap().reviews.without_cleanup = true;
        let (status, body) = f.page(&f.path(&mine)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(!body.contains(BUTTON), "an older gateway: {body}");
    })
    .await;
}

#[tokio::test]
async fn deleting_the_source_branch_sends_one_call_and_the_page_says_it_is_gone() {
    limited(async {
        let f = fixture().await;
        let mine = f.merged();
        f.grant(&["read", "write"]);
        let (status, _) = f
            .post_raw(&format!("{}/delete-source-branch", f.path(&mine)), "csrf=wrong")
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(f.calls_to("/source-branches/delete"), Vec::<Value>::new());

        assert_eq!(f.redirect(&mine, "delete-source-branch", "").await, f.path(&mine));
        assert_eq!(
            f.calls_to("/source-branches/delete"),
            [json!({ "merge_request_ids": [mine] })]
        );
        let (_, body) = f.page(&f.path(&mine)).await;
        assert!(body.contains("Source branch deleted. History stays"), "{body}");
        assert!(body.contains(&f.command(MINE, MINE)), "{body}");
        assert!(body.contains("deleted the source branch"), "{body}");
        assert!(!body.contains("but it had moved"), "{body}");
        assert!(!body.contains(BUTTON), "{body}");
    })
    .await;
}

#[tokio::test]
async fn each_refused_delete_shows_its_reason_and_a_lost_answer_never_says_nothing_was_deleted() {
    limited(async {
        let f = fixture().await;
        let mine = f.merged();
        f.grant(&["read", "write"]);
        let name = format!(r#"<span class="ref">{}</span>"#, escaped(MINE));
        let moved = head_of(9);
        for (answer, status, shown) in [
            (
                json!({ "result": "head_moved", "head": moved }),
                StatusCode::CONFLICT,
                format!(
                    "Not deleted: {name} has moved since the merge. It is at <span class=\"mono\" \
                     style=\"overflow-wrap: anywhere\">rev:0909090</span>, not the merged"
                ),
            ),
            (
                json!({ "result": "in_use", "in_use_by": 45 }),
                StatusCode::CONFLICT,
                format!("Not deleted: another open merge request, !45, uses {name}."),
            ),
            (
                json!({ "result": "locked" }),
                StatusCode::CONFLICT,
                format!("Not deleted: {name} holds locks. Release them first."),
            ),
            (
                json!({ "result": "protected" }),
                StatusCode::CONFLICT,
                format!("Not deleted: {name} is protected."),
            ),
            (
                json!({ "result": "default_branch" }),
                StatusCode::CONFLICT,
                format!("Not deleted: {name} is the default branch."),
            ),
            (
                json!({ "result": "not_set_up" }),
                StatusCode::CONFLICT,
                "Not deleted: this server is not set up to delete branches. Ask the server operator.".to_string(),
            ),
            (
                json!({ "result": "refused" }),
                StatusCode::CONFLICT,
                format!("Not deleted: the server refused to delete {name}."),
            ),
            (
                json!({ "result": "forbidden" }),
                StatusCode::FORBIDDEN,
                "Not deleted: deleting it needs write access to this repository.".to_string(),
            ),
            (
                json!({ "result": "a_new_result" }),
                StatusCode::CONFLICT,
                "Not deleted.".to_string(),
            ),
            (
                json!({ "result": "not_sent" }),
                StatusCode::SERVICE_UNAVAILABLE,
                "Nothing was deleted: the server could not be reached. Try again.".to_string(),
            ),
            (
                json!({ "result": "unknown" }),
                StatusCode::SERVICE_UNAVAILABLE,
                UNCONFIRMED.to_string(),
            ),
        ] {
            f.answers(&mine, answer.clone());
            let (got, body) = f.submit(&format!("mr/{mine}/delete-source-branch"), "").await;
            assert_eq!(got, status, "{answer}: {body}");
            assert!(body.contains(&shown), "{answer}: {body}");
        }
        // The whole call fails: review may have been reached.
        f.gateway.state.lock().unwrap().reviews.delete_refusal = Some((StatusCode::SERVICE_UNAVAILABLE, "down"));
        let (status, body) = f.submit(&format!("mr/{mine}/delete-source-branch"), "").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert!(body.contains(UNCONFIRMED), "{body}");
        assert!(!body.contains("Nothing was deleted"), "{body}");
    })
    .await;
}

#[tokio::test]
async fn a_deleted_source_is_marked_blocks_and_keeps_a_closed_request_closed() {
    limited(async {
        let f = fixture().await;
        let mine = f.mine.clone();
        // A branch of this name is gone from the listing; review kept the name.
        f.lore.state.lock().unwrap().branches.retain(|b| b.name != MINE);
        f.set(&mine, "source_deleted_at", json!(NOW));
        f.set(&mine, "source_branch_name", json!(MINE));
        let (status, body) = f.page(&f.path(&mine)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        for shown in [
            r#"<span class="badge err plain">source branch deleted</span>"#,
            "The source branch was deleted",
            "Bring the branch back (",
            "a merge found later still counts",
        ] {
            assert!(body.contains(shown), "{shown}: {body}");
        }
        assert!(body.contains(&f.command(MINE, MINE)), "{body}");
        assert!(!body.contains("unknown branch"), "{body}");
        assert!(!body.contains("Ready to merge"), "{body}");
        assert!(!body.contains("Run with the Lore client"), "{body}");

        // The lists name it too.
        let (_, list) = f.page(&format!("/r/{REPO}/merge-requests")).await;
        assert!(list.contains(&escaped(MINE)), "{list}");
        let (_, list) = f.page("/merge-requests?who=mine").await;
        assert!(list.contains(&escaped(MINE)), "{list}");

        f.set(&mine, "state", json!("closed"));
        let (_, body) = f.page(&f.path(&mine)).await;
        assert!(
            body.contains("It cannot be reopened without its source branch."),
            "{body}"
        );
        assert!(body.contains("was deleted."), "{body}");
        assert!(!body.contains("Reopen merge request"), "{body}");
        assert!(!body.contains("source branch deleted</span>"), "{body}");

        // A page opened before the delete: review refuses the reopen, and the page says how to bring it back.
        f.gateway.state.lock().unwrap().reviews.write_refusal = Some((
            StatusCode::CONFLICT,
            "the source branch was deleted; bring it back before you reopen",
        ));
        let (status, body) = f.submit(&format!("mr/{mine}/reopen"), "").await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(body.contains("Not reopened: the source branch"), "{body}");
        assert!(body.contains("Bring it back first:"), "{body}");
    })
    .await;
}

#[tokio::test]
async fn a_hostile_branch_name_is_escaped_and_left_out_of_the_command() {
    limited(async {
        let f = fixture().await;
        let mine = f.mine.clone();
        f.lore.state.lock().unwrap().branches.retain(|b| b.name != MINE);
        f.set(&mine, "source_deleted_at", json!(NOW));
        f.set(&mine, "source_branch_name", json!("x\"; rm -rf <script>"));
        let (status, body) = f.page(&f.path(&mine)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(!body.contains("<script>"), "{body}");
        assert!(body.contains("rm -rf &lt;script&gt;"), "{body}");
        assert!(body.contains("lore branch create &lt;name&gt; --id "), "{body}");
    })
    .await;
}

#[tokio::test]
async fn the_timeline_words_each_source_branch_event_and_never_shows_a_kind_it_does_not_know() {
    limited(async {
        let f = fixture().await;
        let mine = f.merged();
        {
            let mut state = f.gateway.state.lock().unwrap();
            state.reviews.timeline_events.clear();
            for (kind, actor, detail) in [
                ("source_deleted", "", ""),
                ("source_restored", "", &head_of(3)),
                ("branch_deleted", "Ann#1234", &head_of(9)),
                ("branch_deleted_by_rule", "", &head_of(2)),
                ("branch_deletion_asked", "Bob#5678", &head_of(2)),
                ("branch_deletion_asked_by_rule", "", &head_of(2)),
                ("branch_kept", "", "locked"),
                ("branch_kept", "", "in_use 45"),
                ("branch_kept", "", "nothing_merged"),
                ("branch_kept", "", "history_unread"),
                ("branch_kept", "", "unavailable"),
                ("some_new_kind", "", "secret detail"),
            ] {
                state.reviews.push_timeline(&mine, kind, "", actor, detail);
            }
        }
        let (_, body) = f.page(&f.path(&mine)).await;
        let name = format!(r#"<span class="ref">{}</span>"#, escaped(MINE));
        let mono = |text: &str| format!(r#"<span class="mono" style="overflow-wrap: anywhere">{text}</span>"#);
        for shown in [
            format!("The source branch {name} was deleted"),
            format!("The source branch {name} was restored at {}", mono("rev:0303030")),
            format!(
                "deleted the source branch {name}, but it had moved: {}",
                mono("rev:0909090")
            ),
            "by the repository rule".to_string(),
            "asked for by <b>Bob#5678</b>".to_string(),
            "asked for by the repository rule".to_string(),
            format!("The repository rule did not delete {name}: the branch holds locks"),
            "the open merge request !45 uses it".to_string(),
            "the merge request brought nothing into the target".to_string(),
            "whether the merge request brought anything could not be read".to_string(),
            "the server could not be reached for 7 days".to_string(),
            "Updated the merge request".to_string(),
        ] {
            assert!(body.contains(&shown), "{shown}: {body}");
        }
        assert!(!body.contains("some_new_kind"), "{body}");
        assert!(!body.contains("Bob#5678</b> deleted"), "{body}");
    })
    .await;
}

/// Branches `gone` (merged at its head), `moved` (merged, then pushed), `used` (merged, in an open request).
fn merged_branches(f: &Fixture) -> [String; 3] {
    for name in ["gone", "moved", "used"] {
        f.add_branch(name, 4);
    }
    let gone = f.add("gone", "merged", 4);
    let moved = f.add("moved", "merged", 5);
    let used = f.add("used", "merged", 4);
    f.add("used", "open", 4);
    [gone, moved, used]
}

#[tokio::test]
async fn the_branches_page_shows_merged_requests_and_lists_only_what_may_be_deleted() {
    limited(async {
        let f = fixture().await;
        let [gone, moved, used] = merged_branches(&f);
        let path = format!("/r/{REPO}/branches");
        let (status, body) = f.page(&path).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.contains(r#"<span class="badge accent">merged</span>"#), "{body}");
        assert!(body.contains("moved since"), "{body}");
        assert!(!body.contains("Delete merged branches"), "without write: {body}");

        f.grant(&["read", "write"]);
        let (_, body) = f.page(&format!("{path}?confirm=delete-merged")).await;
        assert!(body.contains("Delete merged branches"), "{body}");
        assert!(body.contains("Delete 1 merged branch?"), "{body}");
        let listed = |mr: &str| body.contains(&format!(r#"name="mr" value="{mr}""#));
        assert!(listed(&gone), "{body}");
        assert!(!listed(&moved) && !listed(&used), "{body}");
        assert_eq!(f.calls_to("/merged-sources").len(), 2, "one read a page");

        // The merged read fails: the branches are still listed.
        f.gateway.state.lock().unwrap().reviews.without_cleanup = true;
        let (status, body) = f.page(&path).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.contains("gone") && body.contains("moved"), "{body}");
        assert!(!body.contains("Delete merged branches"), "{body}");
        assert!(!body.contains(r#"badge accent">merged"#), "{body}");
    })
    .await;
}

#[tokio::test]
async fn a_bulk_delete_shows_a_result_for_each_branch() {
    limited(async {
        let f = fixture().await;
        let [gone, moved, used] = merged_branches(&f);
        f.grant(&["read", "write"]);
        f.answers(&moved, json!({ "result": "locked" }));
        f.answers(&used, json!({ "result": "unknown" }));
        let row = |mr: &str, name: &str| format!("mr={mr}&branch={name}&id={}", branch_hex(name));
        let form = [row(&gone, "gone"), row(&moved, "moved"), row(&used, "used")].join("&");

        let (status, _) = f
            .post_raw(&format!("/r/{REPO}/branches/delete-merged"), &format!("csrf=no&{form}"))
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let many = (0..51)
            .map(|n| row(&format!("m{n}"), "gone"))
            .collect::<Vec<_>>()
            .join("&");
        let (status, _) = f.submit("branches/delete-merged", &many).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(f.calls_to("/source-branches/delete"), Vec::<Value>::new());

        let (status, body) = f.submit("branches/delete-merged", &form).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            f.calls_to("/source-branches/delete"),
            [json!({ "merge_request_ids": [gone, moved, used] })]
        );
        for shown in [
            "1 of 3 deleted",
            r#"<span class="badge ok plain">Deleted</span>"#,
            "It holds locks.",
            UNCONFIRMED,
            "To bring the deleted one back: ",
        ] {
            assert!(body.contains(shown), "{shown}: {body}");
        }
        assert!(body.contains(&f.command("gone", "gone")), "{body}");
        assert!(!body.contains(&f.command("moved", "moved")), "{body}");

        f.gateway.state.lock().unwrap().reviews.delete_refusal = Some((StatusCode::SERVICE_UNAVAILABLE, "down"));
        let (_, body) = f.submit("branches/delete-merged", &form).await;
        assert!(body.contains(UNCONFIRMED), "{body}");
        assert!(!body.contains("Nothing was deleted"), "{body}");
    })
    .await;
}

#[tokio::test]
async fn settings_saves_the_branch_cleanup_rule_at_the_revision_it_showed() {
    limited(async {
        let f = fixture().await;
        f.grant(&["read", "write", "admin"]);
        let settings = format!("/r/{REPO}/settings");
        let revision = |n: i64| format!(r#"<input type="hidden" name="shown_revision" value="{n}">"#);
        let ticked = r#"<input type="checkbox" name="enabled" value="on" checked>"#;
        let unticked = r#"<input type="checkbox" name="enabled" value="on">"#;
        let (status, body) = f.page(&settings).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(
            body.contains(r#"Branch cleanup</div><div class="panel-meta">off</div>"#),
            "{body}"
        );
        assert!(body.contains(unticked), "{body}");

        let (status, _) = f
            .post_raw(
                &format!("/r/{REPO}/branch-cleanup"),
                "csrf=no&enabled=on&shown_revision=0",
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(f.calls_to("/branch-cleanup"), Vec::<Value>::new());

        let (status, _) = f.submit("branch-cleanup", "enabled=on&shown_revision=0").await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert_eq!(
            f.calls_to("/branch-cleanup"),
            [json!({ "enabled": true, "revision": 0 })]
        );

        // A conflict: the form holds the stored rule.
        let (status, body) = f.submit("branch-cleanup", "shown_revision=0").await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(
            body.contains("Someone changed this rule since you opened this page."),
            "{body}"
        );
        assert!(body.contains(ticked) && body.contains(&revision(1)), "{body}");

        // Any other refusal keeps what was sent and its revision.
        f.gateway.state.lock().unwrap().reviews.cleanup_refusal = Some((StatusCode::FORBIDDEN, "no"));
        let (status, body) = f.submit("branch-cleanup", "shown_revision=0").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert!(
            body.contains("Only a lore admin or owner may change this rule."),
            "{body}"
        );
        assert!(body.contains(unticked) && body.contains(&revision(0)), "{body}");

        {
            let mut state = f.gateway.state.lock().unwrap();
            state.reviews.without_cleanup = true;
        }
        let (status, body) = f.page(&settings).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(!body.contains("Branch cleanup"), "an older gateway: {body}");

        f.gateway.state.lock().unwrap().review_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
        let (status, body) = f.page(&settings).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(
            body.contains("Branch cleanup is unavailable right now. Try again later."),
            "{body}"
        );
        assert!(!body.contains("/branch-cleanup\""), "{body}");
    })
    .await;
}
