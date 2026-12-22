//! The Files pages on a branch named by `?branch=`: the tree read at that branch's head, every link keeping it, the
//! switcher (the default branch first, linking the same page without the parameter), the lock read on that branch, an
//! unknown name, an unpushed branch, and the default branch's name meaning no parameter.

use axum::http::StatusCode;
use lore_wire::lore::model::v1::{Branch, Fragment, RevisionIdentifier};
use lore_wire::lore::thin_client::v1::revision_tree_request::Query as TreeAt;
use lore_wire::lore::thin_client::v1::{NodeType, Revision};
use lore_wire::urc::model::Revision as ListedRevision;
use tonic::codegen::Bytes;

use super::tests::{forked, lore, node, page, portal, redirect, rooted, sig, signed_in_over, typed, REPO};
use crate::fake_gateway::FakeGateway;
use crate::fake_issuer::FakeIssuer;
use crate::lore::fake_lore::FakeLore;
use crate::lore::SCAN_BOUND;
use crate::pages_history::hex;

/// A branch name with a `/` and an `&`, and the query that names it.
const FEATURE: &str = "feat/a&b";
const ON: &str = "?branch=feat%2Fa%26b";

/// `lore` with `main` and FEATURE (listed first) at `feature-tip`: a root of `docs` and `a.txt`, and `docs` holding
/// `b.txt` and a README linking it.
fn branched() -> FakeLore {
    let docs = vec![node("docs/b.txt", 0), node("docs/README.md", 0)];
    let fake = rooted(
        lore(docs),
        vec![typed("docs", NodeType::Directory, 0), node("a.txt", 0)],
    );
    let mut state = fake.state.lock().unwrap();
    let feature = Branch {
        id: Bytes::from_static(b"feature-id"),
        name: FEATURE.to_string(),
        latest: sig("feature-tip"),
        ..Default::default()
    };
    state.branches.insert(0, feature);
    let readme = b"[setup](b.txt)".to_vec();
    let size = u32::try_from(readme.len()).unwrap();
    state.blobs.insert(
        vec![7; 32],
        (
            Fragment {
                flags: 0,
                size_payload: size,
                size_content: u64::from(size),
            },
            readme,
        ),
    );
    drop(state);
    fake
}

/// `body` with the escapes the templates write in an attribute undone.
pub(super) fn unescaped(body: &str) -> String {
    body.replace("&#x2f;", "/")
        .replace("&quot;", "\"")
        .replace("&#x27;", "'")
        .replace("&amp;", "&")
}

/// The branch switcher's menu of `body`: the last `branch-menu`, as the page's `<style>` names the class first.
fn menu(body: &str) -> &str {
    let start = body.rfind("branch-menu").expect("a branch switcher");
    &body[start..start + body[start..].find("</details>").unwrap()]
}

/// Whether `body`, its branch switcher left out, still links the repository root without the branch.
fn links_the_bare_root(body: &str, r: &str) -> bool {
    let menu = menu(body);
    body.replacen(menu, "", 1).contains(&format!("href=\"{r}\""))
}

fn trees(fake: &FakeLore) -> Vec<Option<TreeAt>> {
    fake.state
        .lock()
        .unwrap()
        .trees
        .iter()
        .map(|tree| tree.query.clone())
        .collect()
}

#[tokio::test]
async fn the_files_pages_of_a_named_branch_read_its_head_and_every_link_keeps_it() {
    let issuer = FakeIssuer::start().await;
    let fake = branched();
    let (app, session) = portal(&issuer, &fake).await;
    let r = format!("/r/{REPO}");
    let history = |path: &str| format!("{r}/history?path={path}&branch=feat%2Fa%26b");
    let pages = [
        (
            String::new(),
            vec![
                format!("{r}/tree/docs{ON}"),
                format!("{r}/blob/a.txt{ON}"),
                format!("{r}/history{ON}"),
            ],
        ),
        (
            "/tree/docs".to_string(),
            vec![
                format!("{r}/tree/docs{ON}"),
                format!("{r}{ON}"),
                format!("{r}/blob/docs/b.txt{ON}"),
                format!("{r}/blob/docs/README.md{ON}"),
                history("docs"),
            ],
        ),
        (
            "/blob/docs/b.txt".to_string(),
            vec![format!("{r}/tree/docs{ON}"), format!("{r}{ON}"), history("docs/b.txt")],
        ),
    ];
    for (route, links) in pages {
        let (status, body) = page(&app, &format!("{r}{route}{ON}"), &session).await;
        assert_eq!(status, StatusCode::OK, "{route}: {body}");
        let body = unescaped(&body);
        for href in links {
            assert!(body.contains(&format!("href=\"{href}\"")), "{route} {href}: {body}");
        }
        assert!(
            body.contains(&format!("<span class=\"k\">Branch</span>{FEATURE}")),
            "{route}: {body}"
        );
        let menu = menu(&body);
        let main = menu.find(&format!("href=\"{r}{route}\">main<span class=\"hint\">default</span>"));
        let feature = menu.find(&format!("href=\"{r}{route}{ON}\" aria-current=\"page\">{FEATURE}<"));
        assert!(
            main.zip(feature).is_some_and(|(main, feature)| main < feature),
            "{route}: {menu}"
        );
        assert!(!links_the_bare_root(&body, &r), "{route}: {body}");
    }
    let asked = trees(&fake);
    assert!(
        !asked.is_empty() && asked.iter().all(|q| *q == Some(TreeAt::Signature(sig("feature-tip")))),
        "{asked:?}"
    );

    assert_eq!(
        redirect(&app, &format!("{r}/blob/docs{ON}"), &session).await,
        format!("{r}/tree/docs{ON}")
    );
}

#[tokio::test]
async fn the_default_branchs_name_or_an_empty_one_is_the_page_without_the_parameter() {
    let issuer = FakeIssuer::start().await;
    let fake = branched();
    let (app, session) = portal(&issuer, &fake).await;
    let r = format!("/r/{REPO}");
    for query in ["?branch=main", "?branch=", ""] {
        let (status, body) = page(&app, &format!("{r}/tree/docs{query}"), &session).await;
        assert_eq!(status, StatusCode::OK, "{query}: {body}");
        let body = unescaped(&body);
        assert!(
            body.contains(&format!("href=\"{r}/blob/docs/b.txt\"")),
            "{query}: {body}"
        );
        assert!(
            body.contains(&format!("href=\"{r}/tree/docs{ON}\">{FEATURE}<")),
            "{query}: {body}"
        );
        assert!(
            body.contains(&format!("href=\"{r}/tree/docs\" aria-current=\"page\">main<")),
            "{query}: {body}"
        );
        assert_eq!(
            body.matches("branch=").count(),
            1,
            "only the switcher's other branch names one: {query}: {body}"
        );
    }
    let asked = trees(&fake);
    assert!(
        asked
            .iter()
            .all(|q| *q == Some(TreeAt::Signature(Bytes::from_static(&[1; 32])))),
        "{asked:?}"
    );
}

#[tokio::test]
async fn an_unknown_branch_is_not_found_with_a_link_to_the_default_branch() {
    let issuer = FakeIssuer::start().await;
    let fake = branched();
    let (app, session) = portal(&issuer, &fake).await;
    let r = format!("/r/{REPO}");
    for route in ["", "/tree/docs", "/blob/a.txt"] {
        let (status, body) = page(&app, &format!("{r}{route}?branch=gone%2Fx"), &session).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{route}: {body}");
        let body = unescaped(&body);
        assert!(body.contains("Branch not found"), "{route}: {body}");
        assert!(
            body.contains(&format!("href=\"{r}\">Open <span class=\"mono\">main</span>")),
            "{route}: {body}"
        );
    }
    assert!(trees(&fake).is_empty(), "no tree is read for an unknown branch");
}

#[tokio::test]
async fn a_branch_nothing_was_pushed_to_is_not_found_and_reads_no_tree() {
    let issuer = FakeIssuer::start().await;
    let fake = branched();
    fake.state.lock().unwrap().branches[0].latest = Bytes::from_static(&[0; 32]);
    let (app, session) = portal(&issuer, &fake).await;
    let (status, body) = page(&app, &format!("/r/{REPO}{ON}"), &session).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(
        body.contains("Not found") && !body.contains("This repository is empty"),
        "{body}"
    );
    assert!(trees(&fake).is_empty());
}

#[tokio::test]
async fn the_file_page_reads_the_lock_on_the_branch_it_shows() {
    let issuer = FakeIssuer::start().await;
    let fake = branched();
    {
        let mut state = fake.state.lock().unwrap();
        state.levels.insert(String::new(), vec![node("hero.psd", 0)]);
        state.blobs.insert(
            vec![7; 32],
            (
                Fragment {
                    flags: 0,
                    size_payload: 3,
                    size_content: 3,
                },
                vec![0xff, 0xfe, 0x00],
            ),
        );
    }
    let gateway = FakeGateway::over(&fake);
    let (app, cookie, _) = signed_in_over(&issuer, &fake, &gateway, SCAN_BOUND).await;
    let (status, body) = page(&app, &format!("/r/{REPO}/blob/hero.psd{ON}"), &cookie).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    {
        let state = fake.state.lock().unwrap();
        let feature = state
            .branches
            .iter()
            .find(|branch| branch.name == FEATURE)
            .map(|branch| branch.id.clone());
        let asked: Vec<_> = state.lock_queries.iter().map(|query| query.branch.clone()).collect();
        assert!(
            feature.is_some() && !asked.is_empty() && asked.iter().all(|branch| *branch == feature),
            "{asked:?}"
        );
    }
    // Without Query, the lorehub.locks walk reads the same branch.
    fake.state.lock().unwrap().refuse_method = Some(("Query", tonic::Code::Unavailable));
    let (status, body) = page(&app, &format!("/r/{REPO}/blob/hero.psd{ON}"), &cookie).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let asked: Vec<_> = gateway
        .calls()
        .into_iter()
        .filter(|c| c.path.ends_with("/locks/list"))
        .collect();
    assert!(
        !asked.is_empty() && asked.iter().all(|call| call.body["branch"] == FEATURE),
        "{asked:?}"
    );
}

/// [`forked`] with its feature branch named FEATURE and holding f1..f31 on top of the fork at m1, one more than a
/// history page lists.
pub(super) fn feature_history() -> FakeLore {
    let fake = forked();
    let mut state = fake.state.lock().unwrap();
    let feature_id = Bytes::from_static(b"feature-id");
    let feature = state.branches.iter_mut().find(|b| b.id == feature_id).unwrap();
    feature.name = FEATURE.to_string();
    feature.latest = sig("f31");
    for number in 1..=31u64 {
        let name = format!("f{number}");
        let parent = if number == 1 {
            "m1".to_string()
        } else {
            format!("f{}", number - 1)
        };
        let listed = ListedRevision {
            id: sig(&name),
            commit_message: format!("commit {name}"),
            parent_self: Some(sig(&parent)),
            number,
            ..Default::default()
        };
        state.graph.insert(sig(&name).to_vec(), listed);
        let revision = Revision {
            signature: sig(&name),
            identifier: Some(RevisionIdentifier {
                branch_id: feature_id.clone(),
                number,
            }),
            commit_message: format!("commit {name}"),
            created_by: "marta.k".to_string(),
            number,
            ..Default::default()
        };
        state.revisions.insert(sig(&name).to_vec(), revision);
    }
    drop(state);
    fake
}

#[tokio::test]
async fn the_history_of_a_named_branch_lists_that_branch_and_its_pager_keeps_it() {
    let issuer = FakeIssuer::start().await;
    let fake = feature_history();
    let (app, session) = portal(&issuer, &fake).await;
    let r = format!("/r/{REPO}");
    let (status, body) = page(&app, &format!("{r}/history{ON}"), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body = unescaped(&body);
    assert!(body.contains("commit f31") && !body.contains("commit m1"), "{body}");
    let older = format!("{r}/history?older={}&branch=feat%2Fa%26b", hex(&sig("f1")));
    assert!(body.contains(&format!("href=\"{older}\"")), "{body}");
    let menu = menu(&body);
    assert!(
        menu.contains(&format!("href=\"{r}/history\">main<span class=\"hint\">default</span>")),
        "{menu}"
    );
    assert!(
        menu.contains(&format!("href=\"{r}/history{ON}\" aria-current=\"page\">{FEATURE}<")),
        "{menu}"
    );
    assert!(!links_the_bare_root(&body, &r), "{body}");

    let (status, body) = page(&app, &older, &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body = unescaped(&body);
    assert!(body.contains("commit f1") && !body.contains("commit f2<"), "{body}");
    assert!(body.contains(&format!("href=\"{r}/history{ON}\">Newer")), "{body}");

    let (status, body) = page(&app, &format!("{r}/history?path=docs&branch=feat%2Fa%26b"), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body = unescaped(&body);
    assert!(
        body.contains(&format!("href=\"{r}/history?path=docs\">main<")),
        "{body}"
    );

    let histories = fake.state.lock().unwrap().histories.clone();
    assert_eq!(histories.len(), 3, "{histories:?}");
    assert!(
        histories
            .iter()
            .all(|h| h.branch.as_deref() == Some(&b"feature-id"[..])),
        "{histories:?}"
    );
}

#[tokio::test]
async fn a_history_of_an_unknown_branch_or_from_another_branchs_revision_is_not_found() {
    let issuer = FakeIssuer::start().await;
    let fake = feature_history();
    let (app, session) = portal(&issuer, &fake).await;
    let r = format!("/r/{REPO}");
    let (status, body) = page(&app, &format!("{r}/history?branch=gone%2Fx"), &session).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let body = unescaped(&body);
    assert!(
        body.contains(&format!("href=\"{r}/history\">Open <span class=\"mono\">main</span>")),
        "{body}"
    );

    let (status, body) = page(
        &app,
        &format!("{r}/history?older={}&branch=feat%2Fa%26b", hex(&sig("m0"))),
        &session,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(body.contains("Not found"), "{body}");
    assert!(
        fake.state.lock().unwrap().histories.is_empty(),
        "no revision list is read"
    );
}
