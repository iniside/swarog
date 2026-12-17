//! The document reads (`document_reads.rs`) and the commit read's `plan` filter against the local Postgres: a
//! private project's document refused to a non-member, a document's commits joined by subject slug and by
//! `Task:` each listed once, the list filters and paging, and the revision paging.

use std::sync::Arc;

use bus::{AnyTx, Delivery};
use lorehubevents::PushedRevision;
use opsapi::{Error, Status};
use sqlx::PgPool;
use trackerapi::{
    CommitPage, DocumentDetail, DocumentPage, DocumentSynced, Items, RevisionPage, MAX_DOC_COMMITS, MAX_REVISION_PAGE,
};

use crate::commit_links::on_branch_pushed;
use crate::commits::MALFORMED_PLAN_FILTER;
use crate::document_reads::UNKNOWN_DOCUMENT;
use crate::documents::MALFORMED_SLUG;
use crate::query::{encode_cursor, FOREIGN_CURSOR};
use crate::service::{MALFORMED_CURSOR, UNKNOWN_PROJECT};
use crate::test_support::{assert_refused, fixture, new_item, plan_body, who, FakeAuthz, Fixture, ALICE, BOB};

const REPO: &str = "abcdef0123456789abcdef0123456789";
const BRANCH: &str = "22222222222222222222222222222222";

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

fn rev(signature: char, message: &str) -> PushedRevision {
    PushedRevision {
        signature: signature.to_string().repeat(64),
        message: message.into(),
        committed_at: Some(1_700_000_000_000_000),
        committed_by: None,
        created_by: None,
        metadata_read: true,
    }
}

/// Delivers one push of ALICE to `REPO` carrying `revisions`, the head first, as the bus does.
async fn push(revisions: Vec<PushedRevision>) {
    let pool = pool().await;
    let event = lorehubevents::BranchPushed {
        repository: REPO.into(),
        branch: BRANCH.into(),
        branch_name: "main".into(),
        previous_head: "9".repeat(64),
        head: revisions[0].signature.clone(),
        pushed_by: Some(ALICE.into()),
        revision_number: None,
        first_push: false,
        revisions,
        revisions_truncated: false,
        on_default_branch: true,
    };
    let mut tx = pool.begin().await.unwrap();
    on_branch_pushed(
        Arc::new(FakeAuthz::default()),
        Delivery {
            event_id: "tracker-doc-read-test",
            tx: AnyTx::new(&mut *tx),
        },
        event,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

/// A plan's `Steps` intro and per step id its key ("" for none).
type Spec = (String, Vec<(String, String)>);

/// The plan of `ids` (keyed by `keys` in order), each step titled `Step <id>` with the text `do it`.
fn plan(ids: &[&str], keys: &[&str]) -> Spec {
    let steps = ids
        .iter()
        .enumerate()
        .map(|(n, id)| (id.to_string(), keys.get(n).copied().unwrap_or_default().to_string()));
    ("A marmot plan.".into(), steps.collect())
}

async fn sync(
    f: &Fixture,
    project: &str,
    slug: &str,
    doc_type: &str,
    title: &str,
    version: i64,
    spec: Spec,
) -> DocumentSynced {
    let items: &dyn Items = &f.projects;
    let titles: Vec<String> = spec.1.iter().map(|(id, _)| format!("Step {id}")).collect();
    let steps: Vec<(&str, &str, &str, &str)> = spec
        .1
        .iter()
        .zip(&titles)
        .map(|((id, key), title)| (id.as_str(), key.as_str(), title.as_str(), "do it"))
        .collect();
    let (body, steps, sections) = plan_body(title, "", "", &spec.0, &steps);
    items
        .sync_document(
            who(ALICE),
            project.into(),
            slug.into(),
            doc_type.into(),
            "draft".into(),
            title.into(),
            body,
            steps,
            version,
            String::new(),
            "m".into(),
            String::new(),
            String::new(),
            sections,
        )
        .await
        .unwrap()
}

async fn get(f: &Fixture, user: &str, project: &str, slug: &str) -> Result<DocumentDetail, Error> {
    let items: &dyn Items = &f.projects;
    items.get_document(who(user), project.into(), slug.into()).await
}

async fn list(
    f: &Fixture,
    user: &str,
    project: &str,
    doc_type: &str,
    query: &str,
    cursor: String,
    limit: i64,
) -> Result<DocumentPage, Error> {
    let items: &dyn Items = &f.projects;
    items
        .list_documents(who(user), project.into(), doc_type.into(), query.into(), cursor, limit)
        .await
}

async fn revisions(
    f: &Fixture,
    user: &str,
    project: &str,
    slug: &str,
    cursor: String,
    limit: i64,
) -> Result<RevisionPage, Error> {
    let items: &dyn Items = &f.projects;
    items
        .document_revisions(who(user), project.into(), slug.into(), cursor, limit)
        .await
}

async fn by_plan(f: &Fixture, project: &str, plan: &str) -> Result<CommitPage, Error> {
    let items: &dyn Items = &f.projects;
    let e = String::new;
    items
        .commits(
            who(ALICE),
            project.into(),
            e(),
            e(),
            e(),
            e(),
            e(),
            e(),
            e(),
            plan.into(),
            e(),
            0,
        )
        .await
}

/// Private project SWG of ALICE linked to `REPO`.
async fn project(f: &Fixture) -> String {
    let id = f.create(ALICE, "SWG", false).await.unwrap().id;
    sqlx::query("UPDATE tracker.projects SET repository = $1 WHERE id = $2::uuid")
        .bind(REPO)
        .bind(&id)
        .execute(&pool().await)
        .await
        .unwrap();
    id
}

#[tokio::test]
async fn a_private_projects_document_is_refused_to_a_non_member() {
    let f = fixture().await;
    let id = project(&f).await;
    sync(&f, &id, "a-plan", "plan", "A plan", 0, plan(&["1"], &[])).await;
    assert_eq!(get(&f, ALICE, "SWG", "a-plan").await.unwrap().document.title, "A plan");
    assert_refused(get(&f, BOB, &id, "a-plan").await, Status::NotFound, UNKNOWN_PROJECT);
    assert_refused(get(&f, BOB, "SWG", "a-plan").await, Status::NotFound, UNKNOWN_PROJECT);
    assert_refused(
        list(&f, BOB, &id, "", "", String::new(), 0).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        revisions(&f, BOB, &id, "a-plan", String::new(), 0).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(get(&f, ALICE, &id, "no-plan").await, Status::NotFound, UNKNOWN_DOCUMENT);
    assert_refused(
        revisions(&f, ALICE, &id, "no-plan", String::new(), 0).await,
        Status::NotFound,
        UNKNOWN_DOCUMENT,
    );
    assert_refused(get(&f, ALICE, &id, "A-plan").await, Status::Invalid, MALFORMED_SLUG);
    assert_refused(
        revisions(&f, ALICE, &id, "-plan", String::new(), 0).await,
        Status::Invalid,
        MALFORMED_SLUG,
    );
}

#[tokio::test]
async fn a_documents_commits_join_by_subject_slug_and_task_each_once() {
    let f = fixture().await;
    let id = project(&f).await;
    let synced = sync(
        &f,
        &id,
        "a-plan",
        "plan",
        "A plan",
        0,
        plan(&["1", "2", "2a", "10"], &[]),
    )
    .await;
    let keys: Vec<String> = synced.steps.iter().map(|s| s.key.clone()).collect();
    let (one, two) = (&keys[0], &keys[1]);
    let other = sync(&f, &id, "b-plan", "plan", "B plan", 0, plan(&["1"], &[]))
        .await
        .steps[0]
        .key
        .clone();
    push(vec![
        rev('6', &format!("chore: another document's task\n\nTask: {other}")),
        rev('5', "chore: another plan (b-plan step 1)"),
        rev('4', &format!("chore: tasked only\n\nTask: {two}")),
        rev('3', "fix: by subject only (a-plan step 2)"),
        rev('2', &format!("feat: both (a-plan step 1)\n\nTask: {one}")),
        rev('1', "chore: unrelated"),
    ])
    .await;
    let detail = get(&f, ALICE, &id, "a-plan").await.unwrap();
    let sigs: Vec<char> = detail
        .commits
        .iter()
        .map(|c| c.signature.chars().next().unwrap())
        .collect();
    assert_eq!(
        sigs,
        ['4', '3', '2'],
        "newest first, the commit matching both ways once, none of another document's task"
    );
    assert!(!detail.more_commits);
    let steps: Vec<(&str, &str)> = detail.steps.iter().map(|s| (s.id.as_str(), s.key.as_str())).collect();
    assert_eq!(
        steps,
        [
            ("1", one.as_str()),
            ("2", two.as_str()),
            ("2a", keys[2].as_str()),
            ("10", keys[3].as_str())
        ],
        "number order, not text order"
    );
    assert_eq!(detail.steps[0].title, "1: Step 1");
    assert_eq!(detail.steps[0].state, "open");
    assert_eq!(detail.steps[0].claimed_for, None);
    let d = &detail.document;
    assert_eq!(
        (d.slug.as_str(), d.doc_type.as_str(), d.status.as_str(), d.version),
        ("a-plan", "plan", "draft", 1)
    );
    assert!(d.body.starts_with("# A plan"));
    assert_eq!(d.model, "m");
    assert!(!d.created_by.is_empty() && d.created_by == d.updated_by, "{d:?}");
    assert_eq!(d.on_behalf_of, "");
    // The commit read's plan filter matches both subject slug and step tasks (like getDocument).
    let page = by_plan(&f, &id, "a-plan").await.unwrap();
    let sigs: Vec<char> = page
        .commits
        .iter()
        .map(|c| c.signature.chars().next().unwrap())
        .collect();
    assert_eq!(sigs, ['4', '3', '2']);
    assert_eq!(page.commits[0].pushed_by_handle, "Alice#0001");
    assert_eq!(detail.commits[0].pushed_by_handle, "Alice#0001");
    assert_refused(by_plan(&f, &id, "A-plan").await, Status::Invalid, MALFORMED_PLAN_FILTER);
}

#[tokio::test]
async fn documents_list_by_slug_filtered_and_paged() {
    let f = fixture().await;
    let id = project(&f).await;
    sync(&f, &id, "b-plan", "plan", "Beaver plan", 0, plan(&["1"], &[])).await;
    sync(&f, &id, "a-research", "research", "Otter research", 0, plan(&[], &[])).await;
    sync(&f, &id, "c-plan", "plan", "Otter plan", 0, plan(&[], &[])).await;
    let slugs = |p: &DocumentPage| p.documents.iter().map(|d| d.slug.clone()).collect::<Vec<_>>();
    let all = list(&f, ALICE, "SWG", "", "", String::new(), 0).await.unwrap();
    assert_eq!(slugs(&all), ["a-research", "b-plan", "c-plan"]);
    assert!(all.next.is_empty());
    assert_eq!(
        slugs(&list(&f, ALICE, &id, "plan", "", String::new(), 0).await.unwrap()),
        ["b-plan", "c-plan"]
    );
    assert_eq!(
        slugs(&list(&f, ALICE, &id, "", "otter", String::new(), 0).await.unwrap()),
        ["a-research", "c-plan"]
    );
    assert_eq!(
        slugs(&list(&f, ALICE, &id, "plan", "otter", String::new(), 0).await.unwrap()),
        ["c-plan"]
    );
    let exact = list(&f, ALICE, &id, "", "", String::new(), 3).await.unwrap();
    assert_eq!(slugs(&exact), ["a-research", "b-plan", "c-plan"]);
    assert!(
        exact.next.is_empty(),
        "a page holding exactly the rows left has no next"
    );
    let one = list(&f, ALICE, &id, "", "", String::new(), 1).await.unwrap();
    let rest = list(&f, ALICE, &id, "", "", one.next, 2).await.unwrap();
    assert_eq!(slugs(&rest), ["b-plan", "c-plan"]);
    assert!(rest.next.is_empty());
    let first = list(&f, ALICE, &id, "", "", String::new(), 2).await.unwrap();
    assert_eq!(slugs(&first), ["a-research", "b-plan"]);
    let second = list(&f, ALICE, &id, "", "", first.next.clone(), 2).await.unwrap();
    assert_eq!(slugs(&second), ["c-plan"]);
    assert!(second.next.is_empty());
    let other = f.create(ALICE, "OTH", false).await.unwrap().id;
    assert_refused(
        list(&f, ALICE, &other, "", "", first.next, 2).await,
        Status::Invalid,
        FOREIGN_CURSOR,
    );
    assert_refused(
        list(&f, ALICE, &id, "", "", "!".into(), 2).await,
        Status::Invalid,
        MALFORMED_CURSOR,
    );
    // An items (or commits) cursor of the same project: "1" is a valid slug, so only the tag refuses it.
    assert_refused(
        list(&f, ALICE, &id, "", "", encode_cursor(&id, 1), 2).await,
        Status::Invalid,
        MALFORMED_CURSOR,
    );
    assert_refused(
        list(&f, ALICE, &id, &"t".repeat(65), "", String::new(), 0).await,
        Status::Invalid,
        "doc_type: at most 64 bytes",
    );
}

#[tokio::test]
async fn revisions_page_newest_version_first() {
    let f = fixture().await;
    let id = project(&f).await;
    sync(&f, &id, "a-plan", "plan", "Title one", 0, plan(&[], &[])).await;
    sync(&f, &id, "a-plan", "plan", "Title two", 1, plan(&[], &[])).await;
    sync(&f, &id, "a-plan", "plan", "Title three", 2, plan(&[], &[])).await;
    sync(&f, &id, "b-plan", "plan", "Other", 0, plan(&[], &[])).await;
    let first = revisions(&f, ALICE, &id, "a-plan", String::new(), 2).await.unwrap();
    let versions = |p: &RevisionPage| {
        p.revisions
            .iter()
            .map(|r| (r.version, r.title.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        versions(&first),
        [(3, "Title three".to_string()), (2, "Title two".to_string())]
    );
    assert!(!first.next.is_empty());
    assert!(
        first.revisions[0].body.starts_with("# Title three\nVersion: 3\n"),
        "{}",
        first.revisions[0].body
    );
    assert_eq!(first.revisions[0].model, "m");
    assert!(!first.revisions[0].author.is_empty());
    let second = revisions(&f, ALICE, "SWG", "a-plan", first.next.clone(), 2)
        .await
        .unwrap();
    assert_eq!(versions(&second), [(1, "Title one".to_string())]);
    assert!(second.next.is_empty());
    assert_refused(
        revisions(&f, ALICE, &id, "b-plan", first.next, 2).await,
        Status::Invalid,
        FOREIGN_CURSOR,
    );
    assert_refused(
        revisions(&f, ALICE, &id, "a-plan", String::new(), -1).await,
        Status::Invalid,
        crate::service::NEGATIVE_LIMIT,
    );
}

#[tokio::test]
async fn a_documents_commits_stop_at_the_cap_with_a_more_flag() {
    let f = fixture().await;
    let id = project(&f).await;
    sync(&f, &id, "a-plan", "plan", "A plan", 0, plan(&["1"], &[])).await;
    let commits: Vec<PushedRevision> = (1..=MAX_DOC_COMMITS as u64 + 1)
        .rev()
        .map(|n| PushedRevision {
            signature: format!("{n:064x}"),
            ..rev('0', &format!("feat: part {n} (a-plan step 1)"))
        })
        .collect();
    push(commits).await;
    let detail = get(&f, ALICE, &id, "a-plan").await.unwrap();
    assert_eq!(detail.commits.len(), MAX_DOC_COMMITS);
    assert!(detail.more_commits);
}

#[tokio::test]
async fn a_revisions_limit_over_the_cap_is_the_cap() {
    let f = fixture().await;
    let id = project(&f).await;
    for version in 0..=MAX_REVISION_PAGE {
        sync(
            &f,
            &id,
            "a-plan",
            "plan",
            &format!("Title {version}"),
            version,
            plan(&[], &[]),
        )
        .await;
    }
    for limit in [0, MAX_REVISION_PAGE + 1, 1000] {
        let page = revisions(&f, ALICE, &id, "a-plan", String::new(), limit).await.unwrap();
        assert_eq!(page.revisions.len() as i64, MAX_REVISION_PAGE, "limit {limit}");
        assert!(!page.next.is_empty(), "limit {limit}");
    }
}

#[tokio::test]
async fn document_summary_aggregates_steps_done_and_total_and_vocabulary_lists_doc_types() {
    let f = fixture().await;
    let id = project(&f).await;
    let empty_doc = (String::new(), Vec::new());
    sync(&f, &id, "no-steps", "research", "Empty", 0, empty_doc).await;
    let synced = sync(&f, &id, "a-plan", "plan", "A plan", 0, plan(&["1", "2", "3"], &[])).await;
    let k1 = synced.steps[0].key.clone();
    let k2 = synced.steps[1].key.clone();
    let items_cap: &dyn Items = &f.projects;
    let none = String::new;
    // Mark step 1 done, step 2 in-progress (claim), step 3 stays open.
    items_cap
        .set_state(
            who(ALICE),
            k1,
            1,
            trackerapi::STATE_DONE.into(),
            none(),
            none(),
            none(),
            none(),
            none(),
            none(),
        )
        .await
        .unwrap();
    items_cap.claim(who(ALICE), k2, none(), none(), 0).await.unwrap();

    let page = list(&f, ALICE, "SWG", "", "", String::new(), 0).await.unwrap();
    let by_slug: std::collections::HashMap<_, _> = page.documents.iter().map(|d| (d.slug.as_str(), d)).collect();
    assert_eq!((by_slug["a-plan"].steps_total, by_slug["a-plan"].steps_done), (3, 1));
    assert_eq!(
        (by_slug["no-steps"].steps_total, by_slug["no-steps"].steps_done),
        (0, 0)
    );

    let voc = trackerapi::User::vocabulary(&f.projects, who(ALICE)).await.unwrap();
    let dt_names: Vec<&str> = voc.doc_types.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(dt_names, ["plan", "research", "reference"]);
}

#[tokio::test]
async fn document_detail_includes_readable_addresses_and_paged_decisions() {
    let f = fixture().await;
    let public = f.create(ALICE, "PUB", true).await.unwrap().id;
    let private = f.create(ALICE, "PRV", false).await.unwrap().id;
    f.authz.grants(BOB, &public, trackerapi::CONTRIBUTOR_ROLE);

    let mut new_pub = crate::test_support::new_item(&public, "Public addressed");
    new_pub.distinct_because = "pub addr".into();
    let pub_item = f.create_item(ALICE, new_pub).await.unwrap();
    let mut new_priv = crate::test_support::new_item(&private, "Private addressed");
    new_priv.distinct_because = "priv addr".into();
    let priv_item = f.create_item(ALICE, new_priv).await.unwrap();

    // Sync document in `public` mentioning both `pub_item` and `priv_item`.
    let intro = format!("Addresses {} and {}.", pub_item.key, priv_item.key);
    sync(&f, &public, "a-plan", "plan", "A plan", 0, (intro, Vec::new())).await;

    // Record MAX_SHOWN + 1 decisions on the document.
    let items_cap: &dyn Items = &f.projects;
    for i in 0..=trackerapi::MAX_SHOWN {
        items_cap
            .document_decision(
                who(ALICE),
                "PUB".into(),
                "a-plan".into(),
                String::new(),
                format!("d{i}"),
                String::new(),
                String::new(),
                String::new(),
            )
            .await
            .unwrap();
    }

    // ALICE sees both addresses; BOB sees only `pub_item`.
    let alice_doc = get(&f, ALICE, "PUB", "a-plan").await.unwrap();
    assert_eq!(alice_doc.addresses.len(), 2);
    let bob_doc = get(&f, BOB, "PUB", "a-plan").await.unwrap();
    assert_eq!(bob_doc.addresses.len(), 1);
    assert_eq!(
        (
            bob_doc.addresses[0].key.as_str(),
            bob_doc.addresses[0].title.as_str(),
            bob_doc.addresses[0].state.as_str()
        ),
        (pub_item.key.as_str(), "Public addressed", "open")
    );
    assert_eq!(bob_doc.decisions.len(), trackerapi::MAX_SHOWN);
    assert!(bob_doc.more_decisions);
    assert_eq!(bob_doc.decisions[0].what, "d1");
    assert_eq!(
        bob_doc.decisions[trackerapi::MAX_SHOWN - 1].what,
        format!("d{}", trackerapi::MAX_SHOWN)
    );
}

/// `key`'s text set to `text` by `set-fields` at `version`.
async fn set_text(f: &Fixture, key: &str, version: i64, text: &str) {
    let items: &dyn Items = &f.projects;
    let none = String::new;
    items
        .set_fields(
            who(ALICE),
            key.into(),
            version,
            none(),
            text.into(),
            none(),
            none(),
            Vec::new(),
            none(),
            none(),
            none(),
            Vec::new(),
            none(),
            none(),
        )
        .await
        .unwrap();
}

/// `key`'s title set to `title` by `set-fields` at `version`.
async fn set_title(f: &Fixture, key: &str, version: i64, title: &str) {
    let items: &dyn Items = &f.projects;
    let none = String::new;
    items
        .set_fields(
            who(ALICE),
            key.into(),
            version,
            title.into(),
            none(),
            none(),
            none(),
            Vec::new(),
            none(),
            none(),
            none(),
            Vec::new(),
            none(),
            none(),
        )
        .await
        .unwrap();
}

async fn move_to(f: &Fixture, project: &str, from: &str, to: &str) {
    let items: &dyn Items = &f.projects;
    items
        .set_document_status(
            who(ALICE),
            project.into(),
            "a-plan".into(),
            from.into(),
            to.into(),
            String::new(),
            String::new(),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn a_text_edit_of_a_step_task_shows_in_the_composed_body_without_a_new_version() {
    let f = fixture().await;
    let id = project(&f).await;
    let synced = sync(&f, &id, "a-plan", "plan", "A plan", 0, plan(&["1", "2"], &[])).await;
    let (one, two) = (synced.steps[0].key.clone(), synced.steps[1].key.clone());
    let before = get(&f, ALICE, &id, "a-plan").await.unwrap();
    assert!(before.document.structured);
    assert!(before.document.body.contains("do it"));
    let places: Vec<(Option<i64>, &[String], bool)> = before
        .steps
        .iter()
        .map(|s| (s.position, s.tags.as_slice(), s.edited_after_approval))
        .collect();
    assert_eq!(
        places,
        [
            (Some(1), ["t".to_string()].as_slice(), false),
            (Some(2), ["t".to_string()].as_slice(), false)
        ]
    );

    // Before approval: shown, version unchanged, not an edit after approval.
    set_text(&f, &one, 1, "rewritten before approval").await;
    let after = get(&f, ALICE, &id, "a-plan").await.unwrap();
    assert!(
        after.document.body.contains("rewritten before approval"),
        "{}",
        after.document.body
    );
    assert_eq!(after.document.version, 1);
    assert!(after.steps.iter().all(|s| !s.edited_after_approval));

    // A sync change after a pass through approval is no edit after approval.
    move_to(&f, &id, "draft", "in progress").await;
    move_to(&f, &id, "in progress", "draft").await;
    let (body, steps, sections) = plan_body(
        "A plan",
        "",
        "",
        "A marmot plan.",
        &[
            ("1", one.as_str(), "Step 1", "synced text"),
            ("2", two.as_str(), "Step 2", "do it"),
        ],
    );
    let items: &dyn Items = &f.projects;
    items
        .sync_document(
            who(ALICE),
            id.clone(),
            "a-plan".into(),
            "plan".into(),
            "draft".into(),
            "A plan".into(),
            body,
            steps,
            1,
            String::new(),
            "m".into(),
            String::new(),
            String::new(),
            sections,
        )
        .await
        .unwrap();
    move_to(&f, &id, "draft", "in progress").await;
    let synced_then = get(&f, ALICE, &id, "a-plan").await.unwrap();
    assert_eq!(synced_then.document.version, 2);
    assert!(
        synced_then.steps.iter().all(|s| !s.edited_after_approval),
        "{:?}",
        synced_then.steps
    );

    // A set-fields change after the move to in progress marks that step only.
    set_text(&f, &two, 1, "rewritten after approval").await;
    let edited = get(&f, ALICE, &id, "a-plan").await.unwrap();
    assert_eq!(edited.document.version, 2);
    assert!(edited.document.body.contains("rewritten after approval"));
    let flags: Vec<bool> = edited.steps.iter().map(|s| s.edited_after_approval).collect();
    assert_eq!(flags, [false, true]);
    assert!(
        f.projects
            .get_item(who(ALICE), two)
            .await
            .unwrap()
            .plan_step
            .unwrap()
            .edited_after_approval
    );
}

#[tokio::test]
async fn a_sync_change_after_the_latest_approval_is_no_edit_after_approval() {
    let f = fixture().await;
    let id = project(&f).await;
    let synced = sync(&f, &id, "a-plan", "plan", "A plan", 0, plan(&["1", "2"], &[])).await;
    let (one, two) = (synced.steps[0].key.clone(), synced.steps[1].key.clone());
    let pool = pool().await;
    sqlx::query("DELETE FROM tracker.plan_steps WHERE document_id = (SELECT id FROM tracker.documents WHERE project_id = $1::uuid AND slug = 'a-plan')")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM tracker.plan_prose WHERE document_id = (SELECT id FROM tracker.documents WHERE project_id = $1::uuid AND slug = 'a-plan')")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    move_to(&f, &id, "draft", "in progress").await;
    // The first structured sync of an approved legacy plan is allowed and writes body rows with reason 'sync'.
    let (body, steps, sections) = plan_body(
        "A plan",
        "",
        "",
        "A marmot plan.",
        &[
            ("1", one.as_str(), "Step 1", "synced after approval"),
            ("2", two.as_str(), "Step 2", "do it"),
        ],
    );
    let items: &dyn Items = &f.projects;
    items
        .sync_document(
            who(ALICE),
            id.clone(),
            "a-plan".into(),
            "plan".into(),
            "draft".into(),
            "A plan".into(),
            body,
            steps,
            1,
            String::new(),
            "m".into(),
            String::new(),
            String::new(),
            sections,
        )
        .await
        .unwrap();
    let detail = get(&f, ALICE, &id, "a-plan").await.unwrap();
    assert!(detail.document.structured);
    assert!(
        detail.document.body.contains("synced after approval"),
        "{}",
        detail.document.body
    );
    assert!(
        detail.steps.iter().all(|s| !s.edited_after_approval),
        "{:?}",
        detail.steps
    );
}

#[tokio::test]
async fn a_retitle_after_approval_is_an_edit_after_approval() {
    let f = fixture().await;
    let id = project(&f).await;
    let synced = sync(&f, &id, "a-plan", "plan", "A plan", 0, plan(&["1", "2"], &[])).await;
    move_to(&f, &id, "draft", "in progress").await;
    set_title(&f, &synced.steps[1].key, 1, "2: Renamed").await;
    let detail = get(&f, ALICE, &id, "a-plan").await.unwrap();
    assert!(detail.document.body.contains("Renamed"), "{}", detail.document.body);
    let flags: Vec<bool> = detail.steps.iter().map(|s| s.edited_after_approval).collect();
    assert_eq!(flags, [false, true]);
}

#[tokio::test]
async fn the_composed_body_equals_the_stored_body_right_after_a_sync() {
    let f = fixture().await;
    let id = project(&f).await;
    // A keyless first sync, then a re-sync with the keys, each read back as composed.
    let first = sync(&f, &id, "a-plan", "plan", "A plan", 0, plan(&["1", "2"], &[])).await;
    let pool = pool().await;
    let stored = |slug: &'static str| {
        let (pool, id) = (pool.clone(), id.clone());
        async move {
            sqlx::query_scalar::<_, String>(
                "SELECT body FROM tracker.documents WHERE project_id = $1::uuid AND slug = $2",
            )
            .bind(id)
            .bind(slug)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    let detail = get(&f, ALICE, &id, "a-plan").await.unwrap();
    assert!(detail.document.structured);
    assert_eq!(detail.document.body, stored("a-plan").await);
    let keys: Vec<&str> = first.steps.iter().map(|s| s.key.as_str()).collect();
    let (_, steps) = plan(&["1", "2"], &keys);
    sync(
        &f,
        &id,
        "a-plan",
        "plan",
        "A plan",
        1,
        ("A changed intro.".into(), steps),
    )
    .await;
    let detail = get(&f, ALICE, &id, "a-plan").await.unwrap();
    assert_eq!(detail.document.version, 2);
    assert_eq!(detail.document.body, stored("a-plan").await);
}

#[tokio::test]
async fn a_removed_step_is_listed_last_without_position_and_not_rendered() {
    let f = fixture().await;
    let id = project(&f).await;
    let synced = sync(&f, &id, "a-plan", "plan", "A plan", 0, plan(&["1", "2", "3"], &[])).await;
    let keys: Vec<&str> = vec![synced.steps[0].key.as_str(), synced.steps[2].key.as_str()];
    sync(&f, &id, "a-plan", "plan", "A plan", 1, plan(&["1", "3"], &keys)).await;
    let detail = get(&f, ALICE, &id, "a-plan").await.unwrap();
    let steps: Vec<(&str, Option<i64>)> = detail.steps.iter().map(|s| (s.id.as_str(), s.position)).collect();
    assert_eq!(steps, [("1", Some(1)), ("3", Some(2)), ("2", None)]);
    assert!(detail.steps[2].tags.is_empty());
    assert!(!detail.document.body.contains("### Step 2"), "{}", detail.document.body);
    assert!(detail.document.body.contains("### Step 3"));
}

#[tokio::test]
async fn a_legacy_plan_returns_its_stored_body_and_its_steps_ordered_by_id() {
    let f = fixture().await;
    let id = project(&f).await;
    let synced = sync(&f, &id, "a-plan", "plan", "A plan", 0, plan(&["10", "2", "1"], &[])).await;
    let pool = pool().await;
    sqlx::query("DELETE FROM tracker.plan_steps WHERE document_id = (SELECT id FROM tracker.documents WHERE project_id = $1::uuid AND slug = 'a-plan')")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM tracker.plan_prose WHERE document_id = (SELECT id FROM tracker.documents WHERE project_id = $1::uuid AND slug = 'a-plan')")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    let stored: String =
        sqlx::query_scalar("SELECT body FROM tracker.documents WHERE project_id = $1::uuid AND slug = 'a-plan'")
            .bind(&id)
            .fetch_one(&pool)
            .await
            .unwrap();
    set_text(&f, &synced.steps[1].key, 1, "not in the stored body").await;
    let detail = get(&f, ALICE, &id, "a-plan").await.unwrap();
    assert!(!detail.document.structured);
    assert_eq!(detail.document.body, stored);
    let steps: Vec<(&str, Option<i64>)> = detail.steps.iter().map(|s| (s.id.as_str(), s.position)).collect();
    assert_eq!(steps, [("1", None), ("2", None), ("10", None)]);
}

#[tokio::test]
async fn an_items_plan_step_is_present_for_a_step_task_only() {
    let f = fixture().await;
    let id = project(&f).await;
    let synced = sync(&f, &id, "a-plan", "plan", "A plan", 0, plan(&["1", "2"], &[])).await;
    let plain = f.create_item(ALICE, new_item(&id, "plain")).await.unwrap();
    let items: &dyn Items = &f.projects;
    let step = items
        .get_item(who(ALICE), synced.steps[1].key.clone())
        .await
        .unwrap()
        .plan_step
        .unwrap();
    assert_eq!(
        (
            step.document.as_str(),
            step.step_id.as_str(),
            step.position,
            step.tags.as_slice()
        ),
        ("a-plan", "2", Some(2), ["t".to_string()].as_slice())
    );
    assert_eq!(step.version, 1);
    assert!(!step.edited_after_approval);
    assert_eq!(items.get_item(who(ALICE), plain.key).await.unwrap().plan_step, None);
}
