//! A save of the approvals per branch refused because the list changed: the form answered holds both changes and is
//! posted again as it is drawn.

use axum::http::StatusCode;

use super::*;

const TOPIC: u8 = 0x55;

/// The fields a browser without script posts from the panel.
struct Drawn(Vec<(String, String)>);

fn attribute(tag: &str, name: &str) -> String {
    let start = format!(r#" {name}=""#);
    let value = tag.split_once(&start).map(|(_, rest)| rest.split('"').next().unwrap());
    value.unwrap_or_default().to_string()
}

impl Drawn {
    fn of(page: &str) -> Drawn {
        let panel = panel(page);
        let mut fields = Vec::new();
        for tag in panel
            .split("<input")
            .skip(1)
            .map(|rest| rest.split('>').next().unwrap())
        {
            let unticked = tag.contains(r#"type="checkbox""#) && !tag.contains(" checked");
            if !unticked && attribute(tag, "name") != "csrf" {
                fields.push((attribute(tag, "name"), attribute(tag, "value")));
            }
        }
        let picked = panel.split("<option").find(|rest| rest.contains(" selected>"));
        fields.push((
            "add_branch".to_string(),
            picked.map(|tag| attribute(tag, "value")).unwrap_or_default(),
        ));
        Drawn(fields)
    }

    fn set(mut self, name: &str, value: &str) -> Drawn {
        let field = self.0.iter_mut().find(|(key, _)| key == name);
        field.unwrap_or_else(|| panic!("no field {name}")).1 = value.to_string();
        self
    }

    fn number(self, n: u8, value: &str) -> Drawn {
        self.set(&format!("approvals-{}", id(n)), value)
    }

    fn remove(mut self, n: u8) -> Drawn {
        self.0.push(("remove".to_string(), id(n)));
        self
    }

    fn add(self, name: &str, value: &str) -> Drawn {
        self.set("add_branch", name).set("add_approvals", value)
    }

    fn value(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// The rows as branch, typed number, shown number and whether Remove is ticked.
    fn rows(&self) -> Vec<(String, String, String, bool)> {
        let rows = self
            .0
            .iter()
            .filter_map(|(key, value)| Some((key.strip_prefix("approvals-")?, value)));
        rows.map(|(branch, value)| {
            let shown = self
                .value(&format!("shown-{branch}"))
                .expect("a shown number")
                .to_string();
            let removed = self.0.iter().any(|(key, value)| key == "remove" && value == branch);
            (branch.to_string(), value.clone(), shown, removed)
        })
        .collect()
    }
}

fn kept(n: u8, value: &str, shown: &str) -> (String, String, String, bool) {
    (id(n), value.to_string(), shown.to_string(), false)
}

impl Fixture {
    /// The form over `stored` at revision 1.
    async fn opened(&self, stored: &[(u8, i64)]) -> Drawn {
        self.numbers(stored, 1);
        Drawn::of(&self.settings_page().await)
    }

    async fn post_drawn(&self, form: &Drawn) -> axum::response::Response {
        let fields = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(&form.0)
            .finish();
        self.post(&format!("/r/{REPO}/branch-approvals"), &self.signed(&fields))
            .await
    }

    /// Posts `form` over a list that changed: the panel answered and its form.
    async fn conflicts(&self, form: &Drawn) -> (String, Drawn) {
        let before = self.stored_numbers();
        let response = self.post_drawn(form).await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(self.stored_numbers(), before, "nothing is written");
        let page = body(response).await;
        let drawn = Drawn::of(&page);
        assert_eq!(drawn.value("shown_revision"), Some(before.1.to_string().as_str()));
        (panel(&page), drawn)
    }

    /// Posts `form` and answers the list it stored.
    async fn stores(&self, form: &Drawn) -> Vec<(String, i64)> {
        let response = self.post_drawn(form).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        self.stored_numbers().0
    }
}

async fn branches() -> Fixture {
    fixture_over(&["read", "admin"], None, |lore, _, _| {
        lore.state.lock().unwrap().branches = vec![
            branch(MAIN, "main", false),
            branch(RELEASE, "release/0.9", false),
            branch(TOPIC, "topic", false),
            branch(OLD, "old", true),
        ];
    })
    .await
}

#[tokio::test]
async fn a_list_changed_since_it_was_shown_is_merged_with_what_was_typed_and_a_second_save_writes_both() {
    let f = branches().await;
    let form = f.opened(&[(MAIN, 1), (TOPIC, 2), (GONE, 5)]).await;
    // The user changes main; somebody else changes topic, removes one branch and adds release/0.9.
    f.numbers(&[(MAIN, 1), (TOPIC, 4), (RELEASE, 3)], 7);
    let (shown, merged) = f.conflicts(&form.number(MAIN, "2")).await;
    assert!(
        shown.contains(&format!(
            "Someone changed these numbers since you opened this page. Nothing was saved. Changed meanwhile: topic \
             from 2 to 4, the unread branch {} removed, release/0.9 added with 3. The form now holds their changes \
             and yours: check it and save again.",
            id(GONE)
        )),
        "{shown}"
    );
    assert_eq!(
        merged.rows(),
        [kept(MAIN, "2", "1"), kept(TOPIC, "4", "4"), kept(RELEASE, "3", "3")]
    );
    assert!(!shown.contains("note-"), "no row was changed by both: {shown}");
    assert_eq!(
        f.stores(&merged).await,
        [(id(MAIN), 2), (id(TOPIC), 4), (id(RELEASE), 3)]
    );
}

#[tokio::test]
async fn a_row_both_changed_keeps_what_the_user_did_and_names_the_stored_number() {
    let f = branches().await;
    let form = f.opened(&[(MAIN, 1), (RELEASE, 1), (TOPIC, 1)]).await;
    f.numbers(&[(MAIN, 3), (RELEASE, 4)], 2);
    let form = form.number(MAIN, "2").remove(RELEASE).number(TOPIC, "6");
    let (shown, merged) = f.conflicts(&form).await;
    for (n, note) in [
        (MAIN, "Someone else set this to 3. Saving writes your number."),
        (RELEASE, "Someone else set this to 4. Saving removes it."),
        (TOPIC, "Someone else removed this number. Saving adds yours."),
    ] {
        let line = format!(
            r#"id="note-{}" style="display: block; color: var(--warn)">{note}<"#,
            id(n)
        );
        assert!(shown.contains(&line), "{line} missing: {shown}");
        assert!(
            shown.contains(&format!(r#"aria-describedby="note-{}""#, id(n))),
            "{shown}"
        );
    }
    let removed = (id(RELEASE), "4".to_string(), "4".to_string(), true);
    assert_eq!(merged.rows(), [kept(MAIN, "2", "3"), removed, kept(TOPIC, "6", "")]);
    assert_eq!(f.stores(&merged).await, [(id(MAIN), 2), (id(TOPIC), 6)]);
}

#[tokio::test]
async fn the_same_change_by_both_is_no_clash() {
    let f = branches().await;
    let form = f.opened(&[(MAIN, 1), (RELEASE, 1)]).await;
    f.numbers(&[(MAIN, 2)], 2);
    let (shown, merged) = f.conflicts(&form.number(MAIN, "2").remove(RELEASE)).await;
    assert!(!shown.contains("note-"), "{shown}");
    assert_eq!(merged.rows(), [kept(MAIN, "2", "2")]);
}

#[tokio::test]
async fn an_added_branch_stays_to_be_added_unless_somebody_else_added_it() {
    let f = branches().await;
    let form = f.opened(&[(MAIN, 1)]).await.add("topic", "5");
    f.numbers(&[(MAIN, 3)], 2);
    let (_, merged) = f.conflicts(&form).await;
    assert_eq!(merged.rows(), [kept(MAIN, "3", "3")]);
    assert_eq!(
        (merged.value("add_branch"), merged.value("add_approvals")),
        (Some("topic"), Some("5"))
    );

    f.numbers(&[(MAIN, 3), (TOPIC, 1)], 3);
    let (shown, merged) = f.conflicts(&merged).await;
    assert!(shown.contains("Changed meanwhile: topic added with 1."), "{shown}");
    assert!(
        shown.contains("Someone else set this to 1. Saving writes your number."),
        "{shown}"
    );
    assert_eq!(merged.rows(), [kept(MAIN, "3", "3"), kept(TOPIC, "5", "1")]);
    assert_eq!(merged.value("add_branch"), Some(""));
    assert_eq!(f.stores(&merged).await, [(id(MAIN), 3), (id(TOPIC), 5)]);
}

#[tokio::test]
async fn a_branch_removed_and_added_again_in_one_save_is_its_row_changed() {
    let f = branches().await;
    let form = f.opened(&[(MAIN, 1)]).await.remove(MAIN).add("main", "4");
    f.numbers(&[(MAIN, 1), (RELEASE, 2)], 2);
    let (_, merged) = f.conflicts(&form).await;
    assert_eq!(merged.rows(), [kept(MAIN, "4", "1"), kept(RELEASE, "2", "2")]);
    assert_eq!(merged.value("add_branch"), Some(""));
}

#[tokio::test]
async fn a_second_conflict_merges_onto_the_first() {
    let f = branches().await;
    let form = f.opened(&[(MAIN, 1), (TOPIC, 1)]).await;
    f.numbers(&[(MAIN, 1), (TOPIC, 2)], 2);
    let (_, merged) = f.conflicts(&form.number(MAIN, "5")).await;
    f.numbers(&[(TOPIC, 3), (RELEASE, 1)], 3);
    let (shown, merged) = f.conflicts(&merged).await;
    assert!(
        shown.contains("Changed meanwhile: main removed, topic from 2 to 3, release/0.9 added with 1."),
        "{shown}"
    );
    assert_eq!(
        merged.rows(),
        [kept(MAIN, "5", ""), kept(TOPIC, "3", "3"), kept(RELEASE, "1", "1")]
    );
    // A row the stored list lacks is still the user's after a third.
    f.numbers(&[(TOPIC, 3)], 4);
    let (shown, merged) = f.conflicts(&merged).await;
    assert!(
        shown.contains("This branch has no stored number. Saving adds yours."),
        "{shown}"
    );
    assert_eq!(f.stores(&merged).await, [(id(MAIN), 5), (id(TOPIC), 3)]);
}

#[tokio::test]
async fn a_branch_deleted_meanwhile_is_marked_and_cannot_be_added_again() {
    let f = branches().await;
    let form = f.opened(&[(MAIN, 1), (OLD, 1)]).await;
    f.numbers(&[(MAIN, 2)], 2);
    let (shown, merged) = f.conflicts(&form.number(OLD, "3")).await;
    assert!(
        shown.contains(r#"<span class="badge warn plain">deleted</span>"#),
        "{shown}"
    );
    assert!(
        shown.contains(
            "Someone else removed this number. The branch is deleted, so it cannot be added again: tick Remove."
        ),
        "{shown}"
    );
    assert_eq!(merged.rows(), [kept(MAIN, "2", "2"), kept(OLD, "3", "")]);
    assert_eq!(f.stores(&merged.remove(OLD)).await, [(id(MAIN), 2)]);
}

#[tokio::test]
async fn a_merge_past_the_most_branches_says_so_and_is_refused_until_one_is_removed() {
    let f = branches().await;
    let mut stored: Vec<(u8, i64)> = (100..149).map(|n| (n, 1)).collect();
    let form = f.opened(&stored).await.add("main", "2");
    stored.push((RELEASE, 1));
    f.numbers(&stored, 2);
    let (shown, merged) = f.conflicts(&form).await;
    let over = "That makes 51 branches, at most 50 are allowed: remove some first.";
    assert!(shown.contains(over), "{shown}");

    let response = f.post_drawn(&merged).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let page = body(response).await;
    assert!(
        panel(&page).contains("At most 50 branches can have their own number."),
        "{page}"
    );
    let saved = f.stores(&Drawn::of(&page).remove(100)).await;
    assert_eq!(saved.len(), 50);
    assert!(saved.contains(&(id(RELEASE), 1)) && saved.contains(&(id(MAIN), 2)));

    // Without an added branch: a changed row somebody else removed, over a list that is full again.
    let stored: Vec<(u8, i64)> = (100..150).map(|n| (n, 1)).collect();
    let form = f.opened(&stored).await.number(100, "3");
    let stored: Vec<(u8, i64)> = (101..151).map(|n| (n, 1)).collect();
    f.numbers(&stored, 2);
    let (shown, merged) = f.conflicts(&form).await;
    assert!(shown.contains(over), "{shown}");
    let saves = f.number_saves();
    assert_eq!(f.post_drawn(&merged).await.status(), StatusCode::BAD_REQUEST);
    assert_eq!(f.number_saves(), saves, "refused before review is asked");
}

#[tokio::test]
async fn shown_numbers_that_were_tampered_with_never_lose_an_entry_or_reach_the_page() {
    for shown in ["<b>9</b>", "11", "-1", "", "99999999999999999999"] {
        let f = branches().await;
        let form = f.opened(&[(MAIN, 1), (TOPIC, 2)]).await;
        f.numbers(&[(MAIN, 3), (TOPIC, 2), (RELEASE, 1)], 2);
        let mut form = form.set(&format!("shown-{}", id(MAIN)), shown);
        form.0.push((format!("shown-{}", id(OLD)), "4".to_string()));
        form.0.push(("shown-x".to_string(), "4".to_string()));
        let (page, merged) = f.conflicts(&form).await;
        assert_eq!(
            merged.rows(),
            [kept(MAIN, "1", "3"), kept(TOPIC, "2", "2"), kept(RELEASE, "1", "1")],
            "{shown}: an entry whose shown number is unknown counts as typed"
        );
        assert!(
            page.contains("Someone else set this to 3. Saving writes your number."),
            "{page}"
        );
        assert!(!page.contains("9</b>") && !page.contains("&lt;b"), "{page}");
    }
}

#[tokio::test]
async fn any_other_refusal_keeps_the_shown_numbers_so_a_later_conflict_still_merges() {
    let f = branches().await;
    let form = f.opened(&[(MAIN, 1), (TOPIC, 2)]).await;
    f.numbers(&[(MAIN, 1), (TOPIC, 4), (RELEASE, 1)], 2);
    let response = f.post_drawn(&form.number(MAIN, "12")).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let form = Drawn::of(&body(response).await);
    assert_eq!(form.rows(), [kept(MAIN, "12", "1"), kept(TOPIC, "2", "2")]);

    f.gateway.state.lock().unwrap().reviews.approvals_refusal = Some((StatusCode::SERVICE_UNAVAILABLE, "down"));
    let response = f.post_drawn(&form.number(MAIN, "3")).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let form = Drawn::of(&body(response).await);
    f.gateway.state.lock().unwrap().reviews.approvals_refusal = None;

    // The stored list cannot be read for the merge: the form keeps the revision it was drawn with.
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.review_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
        state.reviews.approvals_refusal = Some((StatusCode::CONFLICT, "changed"));
    }
    let response = f.post_drawn(&form).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let page = body(response).await;
    assert!(
        panel(&page).contains("The stored numbers cannot be read right now"),
        "{page}"
    );
    let form = Drawn::of(&page);
    assert_eq!(form.value("shown_revision"), Some("1"));
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.review_status = None;
        state.reviews.approvals_refusal = None;
    }

    let (_, merged) = f.conflicts(&form).await;
    assert_eq!(
        merged.rows(),
        [kept(MAIN, "3", "1"), kept(TOPIC, "4", "4"), kept(RELEASE, "1", "1")]
    );
}
