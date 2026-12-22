//! The Approvals per branch panel of the Settings tab: the stored list by branch name, saving it, the refusals that
//! keep what was typed, a list changed since it was shown, and a deleted or unread branch.

use std::time::Duration;

use axum::http::StatusCode;
use lore_wire::lore::model::v1::Branch;
use tonic::codegen::Bytes;

use super::{body, fixture_over, location, Fixture, REPO};

const MAIN: u8 = 0x11;
const RELEASE: u8 = 0x22;
const OLD: u8 = 0x33;
const GONE: u8 = 0x44;

/// The branch id of byte `n` as review keeps it.
fn id(n: u8) -> String {
    format!("{n:02x}").repeat(16)
}

fn branch(n: u8, name: &str, deleted: bool) -> Branch {
    Branch {
        id: Bytes::from(vec![n; 16]),
        name: name.to_string(),
        latest: Bytes::from_static(&[1; 32]),
        deleted,
        ..Default::default()
    }
}

/// The fixture with branches `main` and `release/0.9` listed; `GONE` is in no listing and no read.
async fn admin() -> Fixture {
    fixture_over(&["read", "admin"], None, |lore, _, _| {
        lore.state.lock().unwrap().branches = vec![branch(MAIN, "main", false), branch(RELEASE, "release/0.9", false)];
    })
    .await
}

/// [`admin`] with `OLD` read by id as deleted, the listing cut of it.
async fn with_deleted() -> Fixture {
    fixture_over(&["read", "admin"], None, |lore, _, _| {
        let mut state = lore.state.lock().unwrap();
        state.branches = vec![branch(MAIN, "main", false), branch(RELEASE, "release/0.9", false)];
        state.branches.push(branch(OLD, "old", true));
    })
    .await
}

impl Fixture {
    fn numbers(&self, stored: &[(u8, i64)], revision: i64) {
        let list = stored.iter().map(|&(n, approvals)| (id(n), approvals)).collect();
        self.gateway.state.lock().unwrap().reviews.approvals = (list, revision);
    }

    fn stored_numbers(&self) -> (Vec<(String, i64)>, i64) {
        self.gateway.state.lock().unwrap().reviews.approvals.clone()
    }

    async fn save_numbers(
        &self,
        rows: &[(u8, &str)],
        removed: &[u8],
        add: (&str, &str),
        shown_revision: i64,
    ) -> axum::response::Response {
        let mut form = url::form_urlencoded::Serializer::new(String::new());
        form.append_pair("shown_revision", &shown_revision.to_string());
        for &(n, value) in rows {
            form.append_pair(&format!("approvals-{}", id(n)), value);
        }
        for &n in removed {
            form.append_pair("remove", &id(n));
        }
        form.append_pair("add_branch", add.0)
            .append_pair("add_approvals", add.1);
        let form = self.signed(&form.finish());
        let path = format!("/r/{REPO}/branch-approvals");
        tokio::time::timeout(Duration::from_secs(60), self.post(&path, &form))
            .await
            .expect("the form answers in time")
    }

    fn number_saves(&self) -> usize {
        let path = format!("/review/repositories/{REPO}/branch-approvals");
        self.gateway.calls().iter().filter(|c| c.path == path).count()
    }
}

/// The panel of `page`, up to the next one.
fn panel(page: &str) -> String {
    let page = page.replace("&#x2f;", "/");
    let start = page
        .find(r#"<div class="panel-title">Approvals per branch</div>"#)
        .unwrap_or_else(|| panic!("no panel: {page}"));
    let rest = &page[start..];
    rest[..rest.find("Required checks").unwrap_or(rest.len())].to_string()
}

fn number_input(n: u8, value: &str, what: &str) -> String {
    format!(
        r#"name="approvals-{}" value="{value}" aria-label="Approvals for {what}""#,
        id(n)
    )
}

#[tokio::test]
async fn the_panel_names_each_listed_branch_and_a_save_sends_the_list_the_form_holds() {
    let f = admin().await;
    let empty = panel(&f.settings_page().await);
    assert!(
        empty.contains("No branch has its own number") && empty.contains("0 of 50"),
        "{empty}"
    );
    assert!(
        empty.contains(r#"<option value="main">main</option><option value="release/0.9">"#),
        "{empty}"
    );

    f.numbers(&[(MAIN, 2)], 3);
    let shown = panel(&f.settings_page().await);
    for text in [
        "1 of 50",
        r#"name="shown_revision" value="3""#,
        number_input(MAIN, "2", "main").as_str(),
    ] {
        assert!(shown.contains(text), "{text} missing: {shown}");
    }
    assert!(
        !shown.contains(r#"<option value="main">"#),
        "a listed branch is not offered again: {shown}"
    );

    let response = f.save_numbers(&[(MAIN, "4")], &[], ("release/0.9", "1"), 3).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), format!("/r/{REPO}/settings"));
    assert_eq!(f.stored_numbers(), (vec![(id(MAIN), 4), (id(RELEASE), 1)], 4));

    let response = f
        .save_numbers(&[(MAIN, "4"), (RELEASE, "1")], &[MAIN], ("", ""), 4)
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(f.stored_numbers(), (vec![(id(RELEASE), 1)], 5));
}

#[tokio::test]
async fn a_deleted_branch_is_marked_and_can_be_removed_and_an_unread_one_is_not_called_deleted() {
    let f = with_deleted().await;
    f.numbers(&[(OLD, 1), (GONE, 2)], 1);
    let shown = panel(&f.settings_page().await);
    for text in [
        number_input(OLD, "1", &format!("the deleted branch {}", id(OLD))),
        number_input(GONE, "2", &format!("the unread branch {}", id(GONE))),
        format!(
            r#"<span class="mono small">{}</span> <span class="badge warn plain">deleted</span>"#,
            id(OLD)
        ),
        format!(
            r#"<span class="mono small">{}</span> <span class="badge plain">unknown</span>"#,
            id(GONE)
        ),
    ] {
        assert!(shown.contains(&text), "{text} missing: {shown}");
    }

    let response = f.save_numbers(&[(OLD, "1"), (GONE, "2")], &[OLD], ("", ""), 1).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(f.stored_numbers(), (vec![(id(GONE), 2)], 2));
}

#[tokio::test]
async fn a_list_changed_since_it_was_shown_keeps_what_was_typed_and_shows_the_stored_one() {
    let f = admin().await;
    f.numbers(&[(MAIN, 3), (RELEASE, 1)], 7);
    let response = f.save_numbers(&[(MAIN, "2")], &[], ("", ""), 6).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let shown = panel(&body(response).await);
    for text in [
        "Someone changed these numbers since you opened this page. Nothing was saved. Stored now: main 3, \
         release/0.9 1.",
        number_input(MAIN, "2", "main").as_str(),
        r#"name="shown_revision" value="7""#,
    ] {
        assert!(shown.contains(text), "{text} missing: {shown}");
    }
    assert_eq!(f.stored_numbers().1, 7, "nothing is written");

    let response = f.save_numbers(&[(MAIN, "2")], &[], ("", ""), 7).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER, "saving again writes the form");
    assert_eq!(f.stored_numbers(), (vec![(id(MAIN), 2)], 8));
}

#[tokio::test]
async fn an_entry_that_cannot_be_saved_is_refused_on_the_form_and_nothing_is_written() {
    let f = admin().await;
    f.numbers(&[(MAIN, 2)], 2);
    for (value, add, reason) in [
        ("12", ("", ""), "Approvals are 0 to 10. Nothing was saved."),
        ("x", ("", ""), "Approvals are 0 to 10. Nothing was saved."),
        ("2", ("release/0.9", ""), "Approvals are 0 to 10. Nothing was saved."),
        ("2", ("", "1"), "Choose the branch the number is for."),
        (
            "2",
            ("release/0.8", "1"),
            r#"<span class="ref">release/0.8</span> does not exist. Nothing was saved."#,
        ),
        ("2", ("main", "1"), "main already has a number. Nothing was saved."),
    ] {
        let response = f.save_numbers(&[(MAIN, value)], &[], add, 1).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{value} {add:?}");
        let shown = panel(&body(response).await);
        assert!(shown.contains(reason), "{reason} missing: {shown}");
        assert!(shown.contains(&number_input(MAIN, value, "main")), "{shown}");
        assert!(shown.contains(r#"name="shown_revision" value="1""#), "{shown}");
        assert!(
            shown.contains(&format!(
                r#"name="add_approvals" aria-label="Approvals for the added branch" value="{}""#,
                add.1
            )),
            "{shown}"
        );
        if !add.0.is_empty() {
            assert!(
                shown.contains(&format!(r#"<option value="{}" selected>"#, add.0)),
                "{shown}"
            );
        }
    }
    assert_eq!(f.number_saves(), 0);
}

#[tokio::test]
async fn a_fifty_first_branch_is_refused_before_it_is_looked_up() {
    let f = admin().await;
    let ids: Vec<u8> = (100..150).collect();
    let rows: Vec<(u8, &str)> = ids.iter().map(|&n| (n, "1")).collect();
    let response = f.save_numbers(&rows, &[], ("release/0.9", "1"), 0).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let shown = panel(&body(response).await);
    assert!(
        shown.contains("At most 50 branches can have their own number."),
        "{shown}"
    );
    assert_eq!(f.number_saves(), 0);
}

#[tokio::test]
async fn a_refusal_of_review_is_a_banner_over_what_was_typed() {
    for (status, banner) in [
        (
            StatusCode::FORBIDDEN,
            "Only a lore admin or owner may change the approvals per branch.",
        ),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "Approvals per branch are unavailable right now. Try again later.",
        ),
    ] {
        let f = admin().await;
        f.gateway.state.lock().unwrap().reviews.approvals_refusal = Some((status, "refused"));
        let response = f.save_numbers(&[], &[], ("main", "3"), 0).await;
        assert_eq!(response.status(), status);
        let shown = panel(&body(response).await);
        assert!(shown.contains(banner), "{shown}");
        assert!(shown.contains(r#"<option value="main" selected>"#), "{shown}");
        assert!(shown.contains(r#"value="3""#), "{shown}");
    }
}

#[tokio::test]
async fn rules_that_cannot_be_read_draw_no_form() {
    let f = admin().await;
    f.gateway.state.lock().unwrap().review_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    let shown = panel(&f.settings_page().await);
    assert!(
        shown.contains("Approvals per branch are unavailable right now."),
        "{shown}"
    );
    assert!(!shown.contains("Save branch approvals"), "{shown}");
}

#[tokio::test]
async fn a_post_without_the_csrf_token_reads_and_writes_nothing() {
    let f = admin().await;
    let response = f
        .post(
            &format!("/r/{REPO}/branch-approvals"),
            "shown_revision=0&add_branch=main&add_approvals=1",
        )
        .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(f.gateway.calls().is_empty(), "{:?}", f.number_saves());
}

#[tokio::test]
async fn a_gateway_without_the_numbers_draws_no_panel() {
    let f = admin().await;
    f.gateway.state.lock().unwrap().reviews.without_approvals = true;
    let page = f.settings_page().await;
    assert!(!page.contains("Approvals per branch"), "{page}");
    assert!(page.contains("Merge rules"), "{page}");
}
