//! The Files tab pinned by `?rev=`: the revision it reads, its links, and the History and Revision pages' links to it.

use axum::http::StatusCode;
use lore_wire::lore::thin_client::v1::revision_tree_request::Query as TreeAt;
use lore_wire::lore::thin_client::v1::Revision;
use tonic::codegen::Bytes;

use super::tests::{forked, hex, methods, page, pinnable, portal, sig, signed_in_over, REPO};
use crate::fake_gateway::FakeGateway;
use crate::fake_issuer::{FakeIssuer, USER_ID};
use crate::lore::fake_lore::FakeLore;
use crate::lore::SCAN_BOUND;

/// `lore` whose default branch `main` has nothing pushed beside `feat/x`, pushed to `feature-tip` (rev 3).
fn pushed_beside_an_unpushed_default() -> FakeLore {
    let fake = pinnable();
    {
        let mut state = fake.state.lock().unwrap();
        state.branches[0].latest = Bytes::from_static(&[0; 32]);
        let tip = Revision {
            signature: sig("feature-tip"),
            number: 3,
            ..Default::default()
        };
        state.revisions.insert(sig("feature-tip").to_vec(), tip);
    }
    fake
}

/// The `href`s of `body` that lead to the History tab.
fn history_hrefs(body: &str) -> Vec<String> {
    let hrefs = body.split("href=\"").skip(1).filter_map(|rest| rest.split_once('"'));
    hrefs
        .map(|(href, _)| href.to_string())
        .filter(|href| href.contains("/history"))
        .collect()
}

/// The paths of the gateway calls `gateway` took that are neither the shell's counts nor the bell's inbox read, which
/// every signed-in page, a Not found one too, makes.
fn page_gateway_calls(gateway: &FakeGateway) -> Vec<String> {
    let page = gateway
        .calls()
        .into_iter()
        .filter(|call| !call.is_shell_call(USER_ID) && call.path != "/notifications/list");
    page.map(|call| call.path).collect()
}

/// The revisions every tree request of `fake` named.
fn tree_revisions(fake: &FakeLore) -> Vec<Option<TreeAt>> {
    fake.state
        .lock()
        .unwrap()
        .trees
        .iter()
        .map(|tree| tree.query.clone())
        .collect()
}

/// The `lorehub.locks` reads of repository REPO `gateway` took.
fn repository_lock_reads(gateway: &FakeGateway) -> usize {
    let path = format!("/lorehub/repositories/{REPO}/locks/list");
    gateway.calls().iter().filter(|call| call.path == path).count()
}

#[tokio::test]
async fn a_files_page_pinned_by_rev_reads_that_revision_keeps_it_on_every_link_and_shows_no_lock() {
    let issuer = FakeIssuer::start().await;
    let fake = pinnable();
    let gateway = FakeGateway::over(&fake);
    let (app, cookie, _) = signed_in_over(&issuer, &fake, &gateway, SCAN_BOUND).await;
    let r = format!("/r/{REPO}");
    let on = format!("?rev={}", hex(b"old"));
    let pages = [
        (
            String::new(),
            vec![format!("{r}/tree/docs{on}"), format!("{r}/blob/hero.psd{on}")],
        ),
        (
            "/tree/docs".to_string(),
            vec![format!("{r}/blob/docs/b.txt{on}"), format!("{r}{on}")],
        ),
        ("/blob/hero.psd".to_string(), vec![format!("{r}{on}")]),
    ];
    for (route, links) in pages {
        let (status, body) = page(&app, &format!("{r}{route}{on}"), &cookie).await;
        assert_eq!(status, StatusCode::OK, "{route}: {body}");
        let body = super::branch_tests::unescaped(&body);
        assert!(
            body.contains(r#"<span class="k">Revision</span>rev:5"#),
            "{route}: {body}"
        );
        for href in links {
            assert!(body.contains(&format!("href=\"{href}\"")), "{route} {href}: {body}");
        }
        // The switcher links back to each branch's head of the same page, the pin dropped.
        assert!(
            body.contains(&format!("href=\"{r}{route}\" aria-current=\"page\">main<")),
            "{route}: {body}"
        );
        assert!(
            body.contains(&format!("href=\"{r}{route}?branch=feat%2Fx\">feat/x<")),
            "{route}: {body}"
        );
        // History reads a branch, not a revision: its links drop the pin.
        let history = history_hrefs(&body);
        assert!(
            history.contains(&format!("{r}/history")),
            "the History tab: {history:?}"
        );
        assert!(
            history.iter().all(|href| !href.contains("rev=")),
            "{route}: {history:?}"
        );
    }
    for (route, path) in [("/tree/docs", "docs"), ("/blob/hero.psd", "hero.psd")] {
        let (_, body) = page(&app, &format!("{r}{route}{on}"), &cookie).await;
        let history = history_hrefs(&super::branch_tests::unescaped(&body));
        assert!(
            history.contains(&format!("{r}/history?path={path}")),
            "{route}: {history:?}"
        );
    }
    let asked = tree_revisions(&fake);
    assert!(
        !asked.is_empty() && asked.iter().all(|q| *q == Some(TreeAt::Signature(sig("old")))),
        "{asked:?}"
    );

    let (_, pinned) = page(&app, &format!("{r}/blob/hero.psd{on}"), &cookie).await;
    assert!(
        !pinned.contains("lockbox") && pinned.contains("Photoshop image · binary, not diffable as text"),
        "{pinned}"
    );
    assert!(
        !pinned.contains("/locks/lock") && !pinned.contains("/locks/release"),
        "{pinned}"
    );
    let queries = || fake.seen().iter().filter(|seen| seen.method == "Query").count();
    assert_eq!(
        (repository_lock_reads(&gateway), queries()),
        (0, 0),
        "a pinned page reads no lock"
    );
    let (_, head) = page(&app, &format!("{r}/blob/hero.psd"), &cookie).await;
    assert!(
        head.contains("lockbox") && head.contains(r#"<span class="k">Branch</span>main"#),
        "{head}"
    );
    assert_eq!(
        (repository_lock_reads(&gateway), queries()),
        (0, 1),
        "the branch head's page reads its lock from Query"
    );
}

#[tokio::test]
async fn a_rev_reads_its_revision_even_where_the_default_branch_is_unpushed() {
    let issuer = FakeIssuer::start().await;
    let fake = pushed_beside_an_unpushed_default();
    let (app, session) = portal(&issuer, &fake).await;
    let r = format!("/r/{REPO}");
    let (status, body) = page(&app, &r, &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("Quick start") && tree_revisions(&fake).is_empty(),
        "the unpushed head is the quick start: {body}"
    );
    let on = format!("?rev={}", hex(b"feature-tip"));
    let (status, body) = page(&app, &format!("{r}{on}"), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body = super::branch_tests::unescaped(&body);
    assert!(
        !body.contains("Quick start"),
        "a pinned page is the revision's Files page: {body}"
    );
    assert!(body.contains(r#"<span class="k">Revision</span>rev:3"#), "{body}");
    assert!(body.contains(&format!("href=\"{r}/tree/docs{on}\"")), "{body}");
    let asked = tree_revisions(&fake);
    assert!(
        !asked.is_empty() && asked.iter().all(|q| *q == Some(TreeAt::Signature(sig("feature-tip")))),
        "{asked:?}"
    );
}

#[tokio::test]
async fn with_both_rev_and_branch_the_page_reads_the_revision_and_its_links_name_the_branch() {
    let issuer = FakeIssuer::start().await;
    let fake = pinnable();
    let (app, session) = portal(&issuer, &fake).await;
    let r = format!("/r/{REPO}");
    let rev = hex(b"old");
    let both = format!("?rev={rev}&branch=feat%2Fx");
    for query in [both.clone(), format!("?branch=feat%2Fx&rev={rev}")] {
        let (status, body) = page(&app, &format!("{r}/tree/docs{query}"), &session).await;
        assert_eq!(status, StatusCode::OK, "{query}: {body}");
        let body = super::branch_tests::unescaped(&body);
        assert!(
            body.contains(r#"<span class="k">Revision</span>rev:5"#),
            "{query}: {body}"
        );
        assert!(
            body.contains(&format!("href=\"{r}/blob/docs/b.txt{both}\"")),
            "{query}: {body}"
        );
        assert!(
            body.contains(&format!(
                "href=\"{r}/tree/docs?branch=feat%2Fx\" aria-current=\"page\">feat/x<"
            )),
            "{query}: {body}"
        );
        let history = history_hrefs(&body);
        let kept = [
            format!("{r}/history?branch=feat%2Fx"),
            format!("{r}/history?path=docs&branch=feat%2Fx"),
        ];
        assert!(
            kept.iter().all(|href| history.contains(href)),
            "History keeps the branch, not the pin: {history:?}"
        );
        assert!(
            history.iter().all(|href| !href.contains("rev=")),
            "{query}: {history:?}"
        );
    }
    let asked = tree_revisions(&fake);
    assert!(
        !asked.is_empty() && asked.iter().all(|q| *q == Some(TreeAt::Signature(sig("old")))),
        "{asked:?}"
    );
}

#[tokio::test]
async fn an_unknown_or_malformed_rev_is_not_found_before_any_tree_or_content_read() {
    let issuer = FakeIssuer::start().await;
    let fake = pinnable();
    let gateway = FakeGateway::over(&fake);
    let (app, session, _) = signed_in_over(&issuer, &fake, &gateway, SCAN_BOUND).await;
    let r = format!("/r/{REPO}");
    let unknown = format!("?rev={}", hex(b"gone"));
    for route in ["", "/tree/docs", "/blob/hero.psd"] {
        let (status, body) = page(&app, &format!("{r}{route}{unknown}"), &session).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{route}: {body}");
    }
    assert!(
        methods(&fake).contains(&"RevisionInfo"),
        "an unknown revision is asked for"
    );
    let asked = fake.seen().len();
    let gateway_asked = page_gateway_calls(&gateway);
    let zeroed = format!("?rev={}", "00".repeat(32));
    for query in ["?rev=zz", "?rev=abc", zeroed.as_str()] {
        let (status, body) = page(&app, &format!("{r}/blob/hero.psd{query}"), &session).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{query}: {body}");
    }
    let after: Vec<_> = methods(&fake).into_iter().skip(asked).collect();
    assert!(after.is_empty(), "a malformed rev asks Lore nothing: {after:?}");
    let gateway_after = page_gateway_calls(&gateway);
    assert_eq!(
        gateway_after[gateway_asked.len()..],
        [] as [String; 0],
        "a malformed rev asks the gateway nothing past the shell"
    );
    assert!(
        tree_revisions(&fake).is_empty(),
        "no tree is read for a rev that is not the repository's"
    );
}

#[tokio::test]
async fn history_rows_and_the_revision_page_link_the_files_tab_pinned_to_their_revision() {
    let issuer = FakeIssuer::start().await;
    let fake = forked();
    let (app, session) = portal(&issuer, &fake).await;
    let r = format!("/r/{REPO}");
    let m1 = hex(&sig("m1"));
    let (status, body) = page(&app, &format!("{r}/history"), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body = super::branch_tests::unescaped(&body);
    assert!(
        body.contains(&format!("href=\"{r}?rev={m1}\">Browse files</a>")),
        "{body}"
    );
    // A row of a named branch's history keeps that branch for the pinned page's links back.
    let (app, session) = portal(&issuer, &super::branch_tests::feature_history()).await;
    let (status, body) = page(&app, &format!("{r}/history?branch=feat%2Fa%26b"), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body = super::branch_tests::unescaped(&body);
    let f31 = hex(&sig("f31"));
    assert!(
        body.contains(&format!("href=\"{r}?rev={f31}&branch=feat%2Fa%26b\">Browse files</a>")),
        "{body}"
    );
    let (status, body) = page(&app, &format!("{r}/rev/{m1}"), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body = super::branch_tests::unescaped(&body);
    assert!(
        body.contains(&format!("href=\"{r}?rev={m1}\">Browse files at this revision</a>")),
        "{body}"
    );
}
