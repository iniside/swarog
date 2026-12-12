//! The page deadline of [`gather`]: past it the page keeps what was read and drops the rest; and the history
//! pager over the route, Newer walking back one page at a time through the trail the URL carries.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use lore_wire::lore::model::v1::RevisionIdentifier;
use lore_wire::lore::thin_client::v1::Revision;
use lore_wire::urc::model::Revision as ListedRevision;

use crate::browse_pages::tests::{lore, page as get_page, portal, sig, REPO};
use crate::fake_issuer::FakeIssuer;
use crate::lore::fake_lore::FakeLore;
use crate::pages_history::hex;

use super::*;

/// Sets its flag when dropped: the read holding it was abandoned.
struct Dropped(Arc<AtomicBool>);

impl Drop for Dropped {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Answers `n` at once, or never while it holds `stall`.
async fn answer(n: u32, stall: Option<Dropped>) -> u32 {
    if let Some(_held) = stall {
        std::future::pending::<()>().await;
    }
    n
}

#[tokio::test(start_paused = true)]
async fn the_page_deadline_keeps_what_was_read_and_drops_a_read_that_never_answers() {
    let dropped = Arc::new(AtomicBool::new(false));
    let reads = vec![answer(1, None), answer(2, Some(Dropped(dropped.clone()))), answer(3, None)];
    let deadline = tokio::time::Instant::now() + READS_TIME;
    // Without the deadline the stalled read would hold the page forever: this bound fails the test instead.
    let gathered = tokio::time::timeout(READS_TIME * 4, gather(reads, deadline)).await;
    assert_eq!(gathered.expect("gather must give up at its deadline"), (vec![1], true));
    assert!(dropped.load(Ordering::SeqCst), "the stalled read must be dropped, not left running");
    assert!(tokio::time::Instant::now() >= deadline);
}

#[tokio::test(start_paused = true)]
async fn reads_that_all_answer_are_kept_in_order_and_not_late() {
    let reads = (1..=READS_AT_ONCE as u32 + 2).map(|n| answer(n, None)).collect();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    assert_eq!(gather(reads, deadline).await, ((1..=READS_AT_ONCE as u32 + 2).collect(), false));
}

// ---------------------------------------------------------------- the pager over the route

/// `lore` whose `main` holds r1..r70, r70 its head: three history pages of 30, 30 and 10.
fn long_main() -> FakeLore {
    let fake = lore(Vec::new());
    let mut state = fake.state.lock().unwrap();
    let main_id = state.branches[0].id.clone();
    state.branches[0].latest = sig("r70");
    for number in 1..=70u64 {
        let name = format!("r{number}");
        let parent = (number > 1).then(|| sig(&format!("r{}", number - 1)));
        let listed =
            ListedRevision { id: sig(&name), commit_message: format!("commit {name}"), parent_self: parent, number, ..Default::default() };
        state.graph.insert(sig(&name).to_vec(), listed);
        let revision = Revision {
            signature: sig(&name),
            identifier: Some(RevisionIdentifier { branch_id: main_id.clone(), number }),
            commit_message: format!("commit {name}"),
            number,
            ..Default::default()
        };
        state.revisions.insert(sig(&name).to_vec(), revision);
    }
    drop(state);
    fake
}

/// The href of the pager button `label`, `None` when it is drawn disabled.
fn pager(body: &str, label: &str) -> Option<String> {
    let body = body.replace("&#x2f;", "/").replace("&amp;", "&");
    let end = body.find(&format!("\">{label}</a>"))?;
    let start = body[..end].rfind("href=\"")? + "href=\"".len();
    Some(body[start..end].to_string())
}

#[tokio::test]
async fn newer_walks_back_one_page_at_a_time_through_the_trail_the_url_carries() {
    let issuer = FakeIssuer::start().await;
    let fake = long_main();
    let (app, session) = portal(&issuer, &fake).await;
    let r = format!("/r/{REPO}");
    let shows = |body: &str, newest: u64, oldest: u64| {
        body.contains(&format!("commit r{newest}<")) && body.contains(&format!("commit r{oldest}<"))
            && !body.contains(&format!("commit r{}<", newest + 1))
            && (oldest == 1 || !body.contains(&format!("commit r{}<", oldest - 1)))
    };

    let (status, first) = get_page(&app, &format!("{r}/history"), &session).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert!(shows(&first, 70, 41), "{first}");
    assert_eq!(pager(&first, "Newer"), None, "{first}");
    let second_href = pager(&first, "Older").expect("an Older link");
    assert_eq!(second_href, format!("{r}/history?older={}", hex(&sig("r40"))));

    let (status, second) = get_page(&app, &second_href, &session).await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert!(shows(&second, 40, 11), "{second}");
    assert_eq!(pager(&second, "Newer").as_deref(), Some(format!("{r}/history").as_str()), "{second}");
    let third_href = pager(&second, "Older").expect("an Older link");
    assert_eq!(third_href, format!("{r}/history?older={}&trail={}", hex(&sig("r10")), hex(&sig("r40"))));

    let (status, third) = get_page(&app, &third_href, &session).await;
    assert_eq!(status, StatusCode::OK, "{third}");
    assert!(shows(&third, 10, 1), "{third}");
    assert_eq!(pager(&third, "Older"), None, "the last page: {third}");
    let back = pager(&third, "Newer").expect("a Newer link");
    assert_eq!(back, second_href, "Newer goes back one page, not to the first: {third}");
    let (status, again) = get_page(&app, &back, &session).await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert!(shows(&again, 40, 11), "{again}");
}

#[tokio::test]
async fn a_trail_that_is_not_hex_is_not_found_and_a_trail_without_older_is_the_first_page() {
    let issuer = FakeIssuer::start().await;
    let fake = long_main();
    let (app, session) = portal(&issuer, &fake).await;
    let r = format!("/r/{REPO}");
    let (status, body) = get_page(&app, &format!("{r}/history?older={}&trail=zz", hex(&sig("r10"))), &session).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(fake.state.lock().unwrap().histories.is_empty(), "no revision list is read");

    let (status, body) = get_page(&app, &format!("{r}/history?trail={}", hex(&sig("r40"))), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("commit r70<") && body.contains("head of main"), "{body}");
    assert_eq!(pager(&body, "Newer"), None, "{body}");
    let older = pager(&body, "Older").expect("an Older link");
    assert_eq!(older, format!("{r}/history?older={}", hex(&sig("r40"))), "the ignored trail is not carried on: {body}");
}
