//! The new merge request form end to end over the fake gateway: the form prefilled from the query, an open that
//! redirects to the new merge request's page, a Conflict that links the open ones, an unknown reviewer's banner over
//! the values sent, branch names sent as ids (from the listing, or one read by name past a cut one), an unknown branch's
//! banner, a form without the CSRF token and a repository the user cannot read; the open merge request of the two
//! branches (a draft too, never one into another target) as a banner, left out when its read fails or runs late; the
//! Write / Preview switch as a POST that renders the description and sends nothing.

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use lore_wire::lore::model::v1::Branch;
use serde_json::{json, Value};

use crate::browse_pages::COUNT_BUDGET;
use crate::fake_issuer::{HANDLE, USER_ID};
use crate::gateway::LOCK_PAGE;
use crate::lore::history::DIFF_CAP;
use crate::lore::LISTING_CAP;
use crate::merge_request_pages::tests::{
    branch_hex, branch_id, change, conflict, encoded, escaped, fixture, Fixture, BOB, BOB_HANDLE, OTHER, REPO,
};

impl Fixture {
    /// Posts `form` with the session's CSRF token to the new merge request form of `REPO`.
    async fn create(&self, form: &str) -> (StatusCode, Option<String>, String) {
        let request = Request::post(format!("/r/{REPO}/mr/new"))
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        self.respond(request, Body::from(format!("csrf={}&{form}", self.session.csrf)))
            .await
    }

    /// Adds branch `name` to the fake loreserver.
    fn branch(&self, name: &str) {
        let branch = Branch {
            id: branch_id(name),
            name: name.to_string(),
            ..Default::default()
        };
        self.lore.state.lock().unwrap().branches.push(branch);
    }

    /// The fake loreserver's `BranchGet` calls.
    fn branch_gets(&self) -> usize {
        self.lore
            .seen()
            .iter()
            .filter(|seen| seen.method == "BranchGet")
            .count()
    }

    /// The bodies of the review.create calls.
    fn creates(&self) -> Vec<Value> {
        self.gateway
            .calls()
            .into_iter()
            .filter(|c| c.path == "/review/merge-requests")
            .map(|c| c.body)
            .collect()
    }
}

#[path = "merge_request_new_picker_tests.rs"]
mod picker_tests;

#[tokio::test]
async fn the_form_is_prefilled_from_the_query_and_defaults_base_to_the_default_branch() {
    let f = fixture().await;
    let (status, body) = f.page(&format!("/r/{REPO}/mr/new?head={}", encoded("feature/x"))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(&format!(
            r#"<option value="{0}" selected>{0}</option>"#,
            escaped("feature/x")
        )),
        "an unlisted head stays chosen: {body}"
    );
    assert!(body.contains(r#"<select class="select mono" name="base" aria-label="Target branch" required><option value="main" selected>main</option>"#), "{body}");
    assert!(body.contains(&format!(r#"value="{}""#, f.session.csrf)), "{body}");
    let (status, body) = f.page(&format!("/r/{REPO}/mr/new?base=dev&head=topic")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(r#"<option value="dev" selected>dev</option>"#)
            && body.contains(r#"<option value="topic" selected>topic</option>"#),
        "{body}"
    );
    let compare = escaped(&format!("/r/{REPO}/compare?base=dev&head=topic").replace('&', "&amp;"));
    assert!(
        body.contains(&format!(
            r#"<a class="btn sm ghost" href="{compare}">Open full compare</a>"#
        )),
        "{body}"
    );
}

#[tokio::test]
async fn the_form_follows_the_mockup_crumbs_into_line_labels_help_chips_and_cancel() {
    let f = fixture().await;
    let (status, body) = f.page(&format!("/r/{REPO}/mr/new?head=topic")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(
            r#"<a href="/merge-requests">Merge requests</a><span class="sep">/</span><span class="cur">New</span>"#
        ),
        "{body}"
    );
    assert!(
        body.contains(r#"<div class="sub">Into <a class="mono" href=""#),
        "{body}"
    );
    let into = body
        .find(r#"<span class="k">Into</span>"#)
        .unwrap_or_else(|| panic!("no Into: {body}"));
    let from = body
        .find(r#"<span class="k">From</span>"#)
        .unwrap_or_else(|| panic!("no From: {body}"));
    assert!(into < from, "Into comes before From: {body}");
    for label in ["Title", "Description", "Reviewers", "Labels", "Draft"] {
        assert!(body.contains(&format!(r#"">{label}</label>"#)), "{label}: {body}");
    }
    assert!(
        body.contains(r#"<div class="form">"#) && body.contains(r#"<div class="help">Markdown supported.</div>"#),
        "{body}"
    );
    assert!(
        body.contains("Mark as draft</label><div class=\"help\">Drafts are listed apart"),
        "{body}"
    );
    assert!(
        body.contains(&format!(
            r#"<a class="btn" href="{}">Cancel</a>"#,
            escaped(&format!("/r/{REPO}")) + "/merge-requests"
        )),
        "{body}"
    );
    assert!(!body.contains("<datalist"), "the selects replace the datalist: {body}");
}

#[tokio::test]
async fn a_cut_listing_keeps_the_branches_free_text_inputs() {
    let f = fixture().await;
    for i in 0..LISTING_CAP {
        f.branch(&format!("filler/{i}"));
    }
    let (status, body) = f.page(&format!("/r/{REPO}/mr/new?head=topic")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(r#"<input class="input mono" name="base" aria-label="Target branch" value="main">"#),
        "{body}"
    );
    assert!(
        body.contains(r#"<input class="input mono" name="head" aria-label="Source branch" value="topic">"#),
        "{body}"
    );
    assert!(!body.contains("<select"), "{body}");
}

#[tokio::test]
async fn the_branch_selects_offer_every_listed_branch_name_the_default_first() {
    let f = fixture().await;
    f.branch("feature/<fog>");
    let (status, body) = f.page(&format!("/r/{REPO}/mr/new")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let select = |name: &str| {
        let open = format!(r#"name="{name}""#);
        let rest = body
            .split(open.as_str())
            .nth(1)
            .unwrap_or_else(|| panic!("no {name} select: {body}"));
        rest.split("</select>").next().unwrap().to_string()
    };
    let (into, from) = (select("base"), select("head"));
    assert!(
        into.contains(r#"required><option value="main" selected>main</option>"#),
        "{into}"
    );
    assert!(into.contains(r#"<option value="feature&#x2f;&lt;fog&gt;">"#), "{into}");
    assert_eq!(into.matches(r#"<option value="main""#).count(), 1, "{into}");
    assert!(
        from.contains(
            r#"required><option value="" selected>Choose a branch</option><option value="main">main</option>"#
        ),
        "no head is no choice yet: {from}"
    );
}

#[tokio::test]
async fn a_repository_the_user_cannot_read_is_not_found() {
    let f = fixture().await;
    let (status, _) = f.page(&format!("/r/{OTHER}/mr/new?head=topic")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn an_open_sends_the_branch_ids_and_redirects_to_the_new_merge_request() {
    let f = fixture().await;
    f.branch("feature/new");
    let form = format!(
        "base=main&head={}&title=New+work&description=Why&draft=1&labels={}&reviewers={}",
        encoded("feature/new"),
        encoded("art, ui  code"),
        encoded(" Bob#5678 ,"),
    );
    let (status, location, body) = f.create(&form).await;
    assert_eq!((status, body.as_str()), (StatusCode::SEE_OTHER, ""));
    let creates = f.creates();
    assert_eq!(creates.len(), 1, "one review.create");
    assert_eq!(creates[0]["source_branch"], branch_hex("feature/new"));
    assert_eq!(creates[0]["target_branch"], branch_hex("main"));
    assert_eq!(creates[0]["repository"], REPO);
    assert_eq!(creates[0]["draft"], 1);
    assert_eq!(
        creates[0]["labels"],
        json!(["art", "ui  code"]),
        "only a comma separates"
    );
    assert_eq!(creates[0]["reviewers"], json!(["Bob#5678"]));
    let state = f.gateway.state.lock().unwrap();
    let created = state
        .reviews
        .merge_requests
        .iter()
        .find(|m| m["source_branch"] == branch_hex("feature/new").as_str())
        .unwrap();
    assert_eq!(
        location.as_deref(),
        Some(format!("/r/{REPO}/mr/{}", created["id"].as_str().unwrap()).as_str())
    );
    drop(state);
    assert_eq!(
        f.branch_gets(),
        1,
        "the default branch only: both names come from the listing"
    );
}

#[tokio::test]
async fn a_name_past_a_cut_listing_is_read_by_name_once() {
    let f = fixture().await;
    for i in 0..LISTING_CAP {
        f.branch(&format!("filler/{i}"));
    }
    f.branch("feature/late");
    let (status, _, body) = f
        .create(&format!("base=main&head={}&title=Late", encoded("feature/late")))
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    assert_eq!(f.creates()[0]["source_branch"], branch_hex("feature/late"));
    assert_eq!(
        f.branch_gets(),
        2,
        "the default branch, then the one name the cut listing lacks"
    );
}

#[tokio::test]
async fn an_unknown_branch_is_a_banner_over_the_values_sent_with_no_call() {
    let f = fixture().await;
    let (status, location, body) = f
        .create(&format!("base=main&head={}&title=Kept+title", encoded("feature/gone")))
        .await;
    assert_eq!((status, location), (StatusCode::BAD_REQUEST, None), "{body}");
    assert!(
        body.contains(&format!(
            "There is no branch named &quot;{}&quot;.",
            escaped("feature/gone")
        )),
        "{body}"
    );
    assert!(body.contains(r#"value="Kept title""#), "{body}");
    assert!(f.creates().is_empty(), "no review.create");
}

#[tokio::test]
async fn a_post_to_a_repository_the_user_cannot_read_is_not_found_with_no_call() {
    let f = fixture().await;
    let request =
        Request::post(format!("/r/{OTHER}/mr/new")).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    let form = format!("csrf={}&base=main&head=main&title=T", f.session.csrf);
    let (status, _, _) = f.respond(request, Body::from(form)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(f.creates().is_empty(), "no review.create");
}

#[tokio::test]
async fn a_conflict_links_the_open_merge_requests_over_the_values_sent() {
    let f = fixture().await;
    let form = format!("base=main&head={}&title=Again&labels=art", encoded("feature/mine"));
    let (status, location, body) = f.create(&form).await;
    assert_eq!((status, location), (StatusCode::CONFLICT, None), "{body}");
    assert!(body.contains("An open merge request already exists"), "{body}");
    let number = f.number_of(&f.mine);
    let href = escaped(&format!("/r/{REPO}/mr/{}", f.mine));
    assert!(
        body.contains(&format!(r#"See <a href="{href}">!{number} Mine open</a>."#)),
        "the conflict links the one it found: {body}"
    );
    assert!(
        !body.contains("See the open merge requests") && !body.contains("banner warn"),
        "one banner: {body}"
    );
    assert!(
        body.contains(r#"value="Again""#) && body.contains(r#"value="art""#),
        "{body}"
    );
    assert!(
        body.contains(r#"<span class="lbl-chip">art</span> </div>"#),
        "the labels sent are chips: {body}"
    );
    assert_eq!(f.creates().len(), 1, "a refusal is never sent again");
}

#[tokio::test]
async fn an_unknown_reviewer_is_a_banner_over_the_values_sent() {
    let f = fixture().await;
    f.branch("feature/new");
    let form = format!(
        "base=main&head={}&title=Kept+title&description=Kept+text&draft=1&reviewers={}",
        encoded("feature/new"),
        encoded("Nobody#0000")
    );
    let (status, location, body) = f.create(&form).await;
    assert_eq!((status, location), (StatusCode::BAD_REQUEST, None), "{body}");
    assert!(
        body.contains("One of the reviewers is unknown or may not review here. Nothing was created.")
            && body.contains("Check the ticked people and the typed handles."),
        "{body}"
    );
    assert!(!body.contains("See the open merge requests"), "{body}");
    assert!(
        body.contains(r#"value="Kept title""#) && body.contains(">Kept text</textarea>"),
        "{body}"
    );
    assert!(
        body.contains(r#"value="Nobody#0000""#) && body.contains(r#"value="1" checked"#),
        "{body}"
    );
    assert!(
        body.contains(&format!(r#"value="{}""#, escaped("feature/new"))),
        "{body}"
    );
}

#[tokio::test]
async fn a_form_without_the_csrf_token_is_refused_with_no_call() {
    let f = fixture().await;
    let (status, _) = f
        .post_raw(&format!("/r/{REPO}/mr/new"), "base=main&head=topic&title=T")
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(f.creates().is_empty(), "no review.create");
}

/// A lock on `path` of `feature/mine` held by `owner` (id, handle), with no time.
fn lock(path: &str, owner: (&str, &str), stale: bool) -> Value {
    json!({ "branch": "feature/mine", "path": path, "owner_id": owner.0, "owner_handle": owner.1, "locked_at": null, "stale": stale })
}

const MERGING: &str = "base=main&head=feature%2Fmine";

impl Fixture {
    /// The form merging `feature/mine` into `main`.
    async fn merging(&self) -> (StatusCode, String) {
        self.page(&format!("/r/{REPO}/mr/new?{MERGING}")).await
    }
}

/// The bodies of the `lorehub.locks` calls `f`'s gateway took.
fn lock_reads(f: &Fixture) -> Vec<Value> {
    f.gateway
        .calls()
        .into_iter()
        .filter(|c| c.path.ends_with("/locks/list"))
        .map(|c| c.body)
        .collect()
}

#[tokio::test]
async fn a_clean_merge_is_an_ok_badge_and_locks_that_are_the_viewers_or_off_the_changed_files_are_no_panel() {
    let f = fixture().await;
    f.lore.state.lock().unwrap().diff = vec![change("Content/A.umap")];
    f.gateway.state.lock().unwrap().locks = vec![
        lock("Content/A.umap", (USER_ID, HANDLE), false),
        lock("Content/Other.umap", (BOB, BOB_HANDLE), false),
    ];
    let (status, body) = f.merging().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(r#"<span class="badge ok">Can merge without conflicts</span>"#),
        "{body}"
    );
    assert!(!body.contains(r#"aria-label="Locked files""#), "{body}");
    let calls = lock_reads(&f);
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0]["branch"], "feature/mine", "{calls:?}");
}

#[tokio::test]
async fn a_conflicting_merge_is_an_err_badge() {
    let f = fixture().await;
    f.lore.state.lock().unwrap().diff = vec![conflict("Content/A.umap")];
    let (status, body) = f.merging().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        f.read_from_the_base(),
        "conflicts come with a base, so the source's side is read"
    );
    assert!(
        body.contains(r#"<span class="badge err">1 file has conflicts</span>"#),
        "{body}"
    );
}

#[tokio::test]
async fn another_users_stale_lock_on_a_changed_file_is_the_locked_panel() {
    let f = fixture().await;
    f.lore.state.lock().unwrap().diff = vec![change("Content/A.umap")];
    f.gateway.state.lock().unwrap().locks = vec![lock("/Content/A.umap", (BOB, BOB_HANDLE), true)];
    let (status, body) = f.merging().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let panel = &body[body
        .find(r#"aria-label="Locked files""#)
        .unwrap_or_else(|| panic!("no locked panel: {body}"))..];
    assert!(panel.contains("1 file is locked by someone else"), "{panel}");
    let row = format!(
        r#"<span class="mono">{}</span> is locked by Bob#5678 (—) <span class="badge warn">stale</span>."#,
        escaped("/Content/A.umap")
    );
    assert!(panel.contains(&row), "{row} missing: {panel}");
    assert!(panel.contains("Ask them to release it before you merge."), "{panel}");
    assert!(!body.contains(BOB), "the holder is named, never by id: {body}");
}

#[tokio::test]
async fn no_head_is_no_badge_no_panel_and_no_locks_read() {
    let f = fixture().await;
    f.gateway.state.lock().unwrap().locks = vec![lock("Content/A.umap", (BOB, BOB_HANDLE), false)];
    let (status, body) = f.page(&format!("/r/{REPO}/mr/new")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains("Can merge without conflicts"), "{body}");
    assert!(!body.contains(r#"aria-label="Locked files""#), "{body}");
    assert!(lock_reads(&f).is_empty(), "no head, no locks read");
}

#[tokio::test]
async fn locks_that_could_not_be_read_keep_the_badge_and_leave_the_panel_out() {
    let f = fixture().await;
    f.lore.state.lock().unwrap().diff = vec![change("Content/A.umap")];
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.locks = vec![lock("Content/A.umap", (BOB, BOB_HANDLE), false)];
        state.locks_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    }
    let (status, body) = f.merging().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(r#"<span class="badge ok">Can merge without conflicts</span>"#),
        "{body}"
    );
    assert!(!body.contains(r#"aria-label="Locked files""#), "{body}");
}

/// The locked panel of `body`, up to its end.
fn panel(body: &str) -> &str {
    let panel = &body[body
        .find(r#"aria-label="Locked files""#)
        .unwrap_or_else(|| panic!("no locked panel: {body}"))..];
    panel.split("</form>").next().unwrap()
}

/// `n` locks Bob holds on paths no merge here changes.
fn elsewhere(n: u32) -> Vec<Value> {
    (0..n)
        .map(|i| lock(&format!("Elsewhere/{i}.umap"), (BOB, BOB_HANDLE), false))
        .collect()
}

#[tokio::test]
async fn locks_read_past_the_budget_keep_the_badge_and_leave_the_panel_out() {
    let f = fixture().await;
    f.lore.state.lock().unwrap().diff = vec![change("Content/A.umap")];
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.locks = vec![lock("Content/A.umap", (BOB, BOB_HANDLE), false)];
        state.locks_delay = Some(COUNT_BUDGET * 5);
    }
    let (status, body) = f.merging().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(r#"<span class="badge ok">Can merge without conflicts</span>"#),
        "{body}"
    );
    assert!(
        !body.contains(r#"aria-label="Locked files""#),
        "late locks are left out, never shown as none: {body}"
    );
    assert_eq!(lock_reads(&f).len(), 1, "the locks were asked for");
}

#[tokio::test]
async fn locks_on_two_changed_files_are_them_in_the_panel() {
    let f = fixture().await;
    f.lore.state.lock().unwrap().diff = vec![change("Content/A.umap"), change("Content/B.umap")];
    f.gateway.state.lock().unwrap().locks = vec![
        lock("Content/A.umap", (BOB, BOB_HANDLE), false),
        lock("Content/B.umap", (BOB, BOB_HANDLE), false),
    ];
    let (status, body) = f.merging().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let panel = panel(&body);
    assert!(panel.contains("2 files are locked by others"), "{panel}");
    assert_eq!(panel.matches("is locked by Bob#5678").count(), 2, "{panel}");
    assert!(panel.contains("Ask them to release them before you merge."), "{panel}");
    assert!(!panel.contains("anywhere on the branch"), "{panel}");
}

#[tokio::test]
async fn locks_past_the_page_with_none_on_the_changed_files_say_files_past_them_may_be_locked() {
    let f = fixture().await;
    f.lore.state.lock().unwrap().diff = vec![change("Content/A.umap")];
    f.gateway.state.lock().unwrap().locks = elsewhere(LOCK_PAGE + 1);
    let (status, body) = f.merging().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let panel = panel(&body);
    assert!(
        panel.contains("Files past the first 100 locks may be locked by others"),
        "{panel}"
    );
    assert!(
        !panel.contains("is locked by"),
        "no lock read is on a changed file: {panel}"
    );
    assert!(panel.contains("You can open the merge request."), "{panel}");
    assert!(!panel.contains("Ask them"), "no holder is named to ask: {panel}");
}

#[tokio::test]
async fn a_lock_on_a_changed_file_and_locks_past_the_page_are_n_plus_files() {
    let f = fixture().await;
    f.lore.state.lock().unwrap().diff = vec![change("Content/A.umap")];
    let mut locks = vec![lock("Content/A.umap", (BOB, BOB_HANDLE), false)];
    locks.extend(elsewhere(LOCK_PAGE));
    f.gateway.state.lock().unwrap().locks = locks;
    let (status, body) = f.merging().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let panel = panel(&body);
    assert!(panel.contains("1+ files are locked by others"), "{panel}");
    assert_eq!(panel.matches("is locked by Bob#5678").count(), 1, "{panel}");
    assert!(panel.contains("Ask them to release it before you merge."), "{panel}");
}

#[tokio::test]
async fn a_cut_diff_lists_the_locks_anywhere_on_the_branch_and_says_so() {
    let f = fixture().await;
    f.lore.state.lock().unwrap().diff = (0..=DIFF_CAP).map(|i| change(&format!("f{i}"))).collect();
    f.gateway.state.lock().unwrap().locks = elsewhere(1);
    let (status, body) = f.merging().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let panel = panel(&body);
    assert!(panel.contains("1 file is locked by someone else"), "{panel}");
    assert!(
        panel.contains("The changed files could not be read: these are the locks others hold anywhere on the branch."),
        "{panel}"
    );
}

#[tokio::test]
async fn a_diff_that_cannot_be_read_lists_the_locks_anywhere_on_the_branch_and_says_so() {
    let f = fixture().await;
    f.lore.state.lock().unwrap().refuse_method = Some(("RevisionDiff", tonic::Code::Internal));
    f.gateway.state.lock().unwrap().locks = elsewhere(1);
    let (status, body) = f.merging().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        !body.contains("Can merge without conflicts"),
        "an unread diff is never clean: {body}"
    );
    assert!(
        body.contains(crate::browse_pages::tests::STALE),
        "an unread diff is partial: {body}"
    );
    let panel = panel(&body);
    assert!(
        panel.contains("The changed files could not be read: these are the locks others hold anywhere on the branch."),
        "{panel}"
    );
}

#[tokio::test]
async fn a_refused_open_keeps_the_mergeable_badge_and_the_locked_panel() {
    let f = fixture().await;
    f.lore.state.lock().unwrap().diff = vec![change("Content/A.umap")];
    f.gateway.state.lock().unwrap().locks = vec![lock("Content/A.umap", (BOB, BOB_HANDLE), false)];
    let (status, location, body) = f.create(&format!("{MERGING}&title=Again")).await;
    assert_eq!((status, location), (StatusCode::CONFLICT, None), "{body}");
    assert!(
        body.contains(r#"<span class="badge ok">Can merge without conflicts</span>"#),
        "{body}"
    );
    assert!(panel(&body).contains("1 file is locked by someone else"), "{body}");
    assert!(
        !body.contains(crate::browse_pages::tests::STALE),
        "a full read is not partial: {body}"
    );
    assert_eq!(lock_reads(&f).len(), 1, "the refused open reads the locks once");
}

/// The `review.list` calls of the open merge request lookup: the 100-row pages of one repository.
fn lookups(f: &Fixture) -> Vec<Value> {
    f.gateway
        .calls()
        .into_iter()
        .filter(|c| c.path.ends_with("/merge-requests/list") && c.body["limit"] == 100)
        .map(|c| c.body)
        .collect()
}

/// The already-open banner linking `f`'s merge request `mine`.
fn mine_banner(f: &Fixture) -> String {
    let href = escaped(&format!("/r/{REPO}/mr/{}", f.mine));
    format!(
        r#"<div class="banner warn" style="margin-bottom: 12px"><div class="grow">An open merge request already exists: <a href="{href}">!{} Mine open</a>.</div></div>"#,
        f.number_of(&f.mine)
    )
}

#[tokio::test]
async fn an_open_merge_request_of_the_two_branches_is_a_banner_linking_it() {
    let f = fixture().await;
    let (status, body) = f.merging().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(&mine_banner(&f)), "{body}");
    let mut states: Vec<String> = lookups(&f)
        .iter()
        .map(|c| c["state"].as_str().unwrap().to_string())
        .collect();
    states.sort();
    assert_eq!(states, ["draft", "open"], "one page of each open state");
    for call in lookups(&f) {
        assert_eq!(
            (call["repository"].as_str(), call["cursor"].as_str()),
            (Some(REPO), Some("")),
            "{call}"
        );
    }
}

#[tokio::test]
async fn an_open_draft_of_the_two_branches_is_the_banner_too() {
    let f = fixture().await;
    f.set(&f.mine, "draft", json!(1));
    let (status, body) = f.merging().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(&mine_banner(&f)), "{body}");
}

#[tokio::test]
async fn a_merge_request_into_another_target_or_a_closed_one_is_no_banner() {
    let f = fixture().await;
    f.branch("dev");
    let (status, body) = f
        .page(&format!("/r/{REPO}/mr/new?base=dev&head={}", encoded("feature/mine")))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains("already exists"), "another target: {body}");
    f.set(&f.mine, "state", json!("closed"));
    let (_, body) = f.merging().await;
    assert!(!body.contains("already exists"), "closed: {body}");
}

#[tokio::test]
async fn no_head_reads_no_open_merge_request() {
    let f = fixture().await;
    let (status, body) = f.page(&format!("/r/{REPO}/mr/new")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(lookups(&f).is_empty(), "{:?}", lookups(&f));
    assert!(!body.contains("already exists"), "{body}");
}

#[tokio::test]
async fn the_lookup_reads_a_second_page_and_stops_after_it() {
    let f = fixture().await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        for i in 0..250 {
            state.reviews.add(
                REPO,
                &branch_hex(&format!("filler/{i}")),
                &branch_hex("main"),
                "Filler",
                BOB,
                "open",
            );
        }
    }
    let (status, body) = f.merging().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let open: Vec<Value> = lookups(&f).into_iter().filter(|c| c["state"] == "open").collect();
    assert_eq!(
        open.iter().map(|c| c["cursor"].as_str().unwrap()).collect::<Vec<_>>(),
        ["", "100"],
        "two pages, then it gives up"
    );
    assert!(
        !body.contains("already exists"),
        "the oldest merge request is past the pages read: {body}"
    );
}

#[tokio::test]
async fn a_lookup_that_fails_leaves_the_banner_out_and_a_conflict_links_the_list() {
    let f = fixture().await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.review_status = Some((StatusCode::SERVICE_UNAVAILABLE, "review down".to_string()));
        state.review_status_when = Some(|body| body["limit"] == 100);
    }
    let (status, body) = f.merging().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains("already exists"), "{body}");
    assert!(
        body.contains(crate::browse_pages::tests::STALE),
        "a failed lookup is partial: {body}"
    );
    let (status, _, body) = f.create(&format!("{MERGING}&title=Again")).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body.contains(&format!(
            r#"<a href="{}">See the open merge requests</a>"#,
            escaped(&format!("/r/{REPO}/merge-requests"))
        )),
        "{body}"
    );
}

#[tokio::test]
async fn a_lookup_past_the_budget_leaves_the_banner_out() {
    let f = fixture().await;
    f.gateway.state.lock().unwrap().review_delay = Some(COUNT_BUDGET * 5);
    let started = std::time::Instant::now();
    let (status, body) = f.merging().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        started.elapsed() < COUNT_BUDGET * 4,
        "the page waits for the budget, not the read"
    );
    assert!(!body.contains("already exists"), "{body}");
    assert!(
        body.contains(crate::browse_pages::tests::STALE),
        "a lookup past the budget is partial: {body}"
    );
}

#[tokio::test]
async fn enter_presses_create_not_the_write_preview_switch() {
    let f = fixture().await;
    let (_, body) = f.merging().await;
    let form = &body[body.find(r#"/mr/new">"#).unwrap()..];
    let first = &form[form.find("<button").unwrap()..];
    assert!(
        first.starts_with(r#"<button type="submit" tabindex="-1" aria-hidden="true""#),
        "{first}"
    );
    assert!(
        !first[..first.find('>').unwrap()].contains("name="),
        "it sends no show: {first}"
    );
    assert!(body.contains(r#"<div class="seg" style="margin-bottom: 6px"><button type="submit" name="show" value="write" formnovalidate class="on">Write</button><button type="submit" name="show" value="preview" formnovalidate>Preview</button></div>"#), "{body}");
}

#[tokio::test]
async fn preview_renders_the_description_keeps_the_values_and_sends_nothing() {
    let f = fixture().await;
    let form = format!(
        "{MERGING}&title=Kept+title&labels=art&show=preview&description={}",
        encoded("# What changed\n\n- one <b>two</b>")
    );
    let (status, location, body) = f.create(&form).await;
    assert_eq!((status, location), (StatusCode::OK, None), "{body}");
    assert!(f.creates().is_empty(), "no review.create");
    assert!(body.contains(r#"<button type="submit" name="show" value="write" formnovalidate>Write</button><button type="submit" name="show" value="preview" formnovalidate class="on">Preview</button>"#), "{body}");
    let preview = &body[body
        .find(r#"aria-label="Description preview""#)
        .unwrap_or_else(|| panic!("no preview: {body}"))..];
    assert!(
        preview.contains("<h1>What changed</h1>") && preview.contains("<li>one &lt;b&gt;two&lt;/b&gt;</li>"),
        "markdown, raw HTML escaped: {preview}"
    );
    assert!(
        body.contains(r##"<input type="hidden" name="description" value="# What changed"##),
        "the text rides along: {body}"
    );
    assert!(!body.contains("<textarea"), "{body}");
    assert!(
        body.contains(r#"value="Kept title""#) && body.contains(r#"<span class="lbl-chip">art</span>"#),
        "{body}"
    );
    assert!(
        body.contains(r#"<span class="badge ok">Can merge without conflicts</span>"#),
        "{body}"
    );
    let (status, _, body) = f.create(&format!("{MERGING}&show=write&description=Back")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(r#"name="description" style="width: 100%; min-height: 120px; font-family: var(--font-sans)">Back</textarea>"#), "{body}");
    assert!(!body.contains("Description preview"), "{body}");
    assert!(f.creates().is_empty(), "no review.create");
}

#[tokio::test]
async fn an_empty_preview_says_so_and_a_preview_without_the_csrf_token_is_refused() {
    let f = fixture().await;
    let (status, _, body) = f.create(&format!("{MERGING}&show=preview")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(r#"<span class="dim">Nothing to preview.</span>"#),
        "{body}"
    );
    let (status, _) = f
        .post_raw(&format!("/r/{REPO}/mr/new"), &format!("{MERGING}&show=preview"))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}
