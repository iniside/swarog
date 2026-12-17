//! Tests for the 11 new `auth = "none"` `public*` read ops against the local Postgres and an
//! in-memory authz double: public project success, private/pending `NotFound`, private link
//! redaction in history/links/`DocumentDetail.addresses`, and pre-I/O 32-hex check on
//! `publicProjectByRepository`.

use std::sync::Arc;

use bus::{AnyTx, Delivery};
use lorehubevents::PushedRevision;
use opsapi::{Error, Status};
use sqlx::PgPool;
use trackerapi::{DocSection, DocStep, Item, Items, User, OBJECT_DOCUMENT, OBJECT_GIT_COMMIT, OBJECT_ITEM};

use crate::commit_links::on_branch_pushed;
use crate::document_reads::UNKNOWN_DOCUMENT;
use crate::items::UNKNOWN_ITEM;
use crate::service::{MALFORMED_REPOSITORY_ID, UNKNOWN_PROJECT};
use crate::test_support::{assert_refused, fixture, new_item, plan_body, who, FakeAuthz, Fixture, ALICE};

const REPO_PUB: &str = "0123456789abcdef0123456789abcdef";
const REPO_PRV: &str = "fedcba9876543210fedcba9876543210";
const REPO_UNLINKED: &str = "11112222333344445555666677778888";
const BRANCH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SIG1: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const SIG2: &str = "2222222222222222222222222222222222222222222222222222222222222222";

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

fn items(f: &Fixture) -> &dyn Items {
    &f.projects
}

async fn create(f: &Fixture, project: &str, title: &str, body: &str) -> Item {
    let mut new = new_item(project, title);
    new.body = body.into();
    new.distinct_because = "public reads test".into();
    f.create_item(ALICE, new).await.unwrap()
}

/// The plan `title` opening with `intro`, of keyless steps `ids`, each titled `Step <id>` with the text `work`.
fn doc_plan(title: &str, ids: &[&str], intro: &str) -> (String, Vec<DocStep>, Vec<DocSection>) {
    let titles: Vec<String> = ids.iter().map(|id| format!("Step {id}")).collect();
    let steps: Vec<(&str, &str, &str, &str)> = ids
        .iter()
        .zip(&titles)
        .map(|(id, title)| (*id, "", title.as_str(), "work"))
        .collect();
    plan_body(title, "", "", intro, &steps)
}

#[tokio::test]
async fn public_areas_and_public_vocabulary_work_without_authz_and_hide_private_projects() {
    let f = fixture().await;
    let pub_id = f.create(ALICE, "PUB", true).await.unwrap().id;
    let prv_id = f.create(ALICE, "PRV", false).await.unwrap().id;
    let pending = f.pending("PND", true).await;

    let core = f
        .projects
        .add_area(who(ALICE), pub_id.clone(), "core".into())
        .await
        .unwrap();
    f.projects
        .add_area(who(ALICE), pub_id.clone(), "old".into())
        .await
        .unwrap();
    let old = f
        .projects
        .areas(who(ALICE), pub_id.clone())
        .await
        .unwrap()
        .areas
        .into_iter()
        .find(|a| a.name == "old")
        .unwrap();
    f.projects
        .archive_area(who(ALICE), pub_id.clone(), old.id)
        .await
        .unwrap();
    f.projects
        .add_area(who(ALICE), prv_id.clone(), "secret".into())
        .await
        .unwrap();

    *f.authz.down.lock().unwrap() = Some(Error::unavailable("authz down"));

    let by_id = f.projects.public_areas(pub_id.clone()).await.unwrap();
    let by_key = f.projects.public_areas("PUB".into()).await.unwrap();
    assert_eq!(by_id, by_key);
    assert_eq!(by_id.areas.len(), 2);
    assert_eq!(
        (
            by_id.areas[0].id.as_str(),
            by_id.areas[0].name.as_str(),
            by_id.areas[0].archived
        ),
        (core.id.as_str(), "core", false)
    );
    assert_eq!((by_id.areas[1].name.as_str(), by_id.areas[1].archived), ("old", true));

    assert_refused(f.projects.public_areas(prv_id).await, Status::NotFound, UNKNOWN_PROJECT);
    assert_refused(
        f.projects.public_areas("PRV".into()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        f.projects.public_areas(pending.id).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        f.projects.public_areas("NOPE".into()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );

    let signed_vocab = f.projects.vocabulary(who(ALICE)).await.unwrap();
    let public_vocab = f.projects.public_vocabulary().await.unwrap();
    assert_eq!(public_vocab, signed_vocab);
    assert!(!public_vocab.types.is_empty());
    assert!(!public_vocab.doc_types.is_empty());
}

#[tokio::test]
async fn public_project_by_repository_checks_format_pre_io_and_hides_private_and_pending() {
    let f = fixture().await;
    let pub_id = f.create(ALICE, "PUB", true).await.unwrap().id;
    let prv_id = f.create(ALICE, "PRV", false).await.unwrap().id;
    let pending = f.pending("PND", true).await;
    sqlx::query("UPDATE tracker.projects SET repository = $1 WHERE id = $2::uuid")
        .bind(REPO_UNLINKED)
        .bind(&pending.id)
        .execute(&pool().await)
        .await
        .unwrap();

    f.authz.holds_lore_on(ALICE, REPO_PUB, &[lorehubapi::ADMIN_ACTION]);
    f.authz.holds_lore_on(ALICE, REPO_PRV, &[lorehubapi::ADMIN_ACTION]);
    f.projects
        .set_repository(who(ALICE), pub_id.clone(), REPO_PUB.into(), String::new())
        .await
        .unwrap();
    f.projects
        .set_repository(who(ALICE), prv_id.clone(), REPO_PRV.into(), String::new())
        .await
        .unwrap();

    *f.authz.down.lock().unwrap() = Some(Error::unavailable("authz down"));

    let found = f.projects.public_project_by_repository(REPO_PUB.into()).await.unwrap();
    assert_eq!(
        (found.id.as_str(), found.key.as_str(), found.public),
        (pub_id.as_str(), "PUB", true)
    );
    assert!(found.actions.is_empty());
    assert!(
        found.repository.is_empty(),
        "publicProjectByRepository clears repository like publicProject"
    );

    assert_refused(
        f.projects.public_project_by_repository(REPO_PRV.into()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        f.projects.public_project_by_repository(REPO_UNLINKED.into()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        f.projects
            .public_project_by_repository("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into())
            .await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );

    let upper = REPO_PUB.to_uppercase();
    let short = &REPO_PUB[1..];
    let long = format!("{REPO_PUB}0");
    let uuid = "01234567-89ab-cdef-0123-456789abcdef";
    for bad in ["", upper.as_str(), short, long.as_str(), uuid] {
        assert_refused(
            f.projects.public_project_by_repository(bad.into()).await,
            Status::Invalid,
            MALFORMED_REPOSITORY_ID,
        );
    }
}

#[tokio::test]
async fn public_decisions_and_public_commits_read_public_only() {
    let f = fixture().await;
    let pub_id = f.create(ALICE, "PUB", true).await.unwrap().id;
    let prv_id = f.create(ALICE, "PRV", false).await.unwrap().id;
    let pending = f.pending("PND", true).await;

    f.authz.holds_lore_on(ALICE, REPO_PUB, &[lorehubapi::ADMIN_ACTION]);
    f.authz.holds_lore_on(ALICE, REPO_PRV, &[lorehubapi::ADMIN_ACTION]);
    f.projects
        .set_repository(who(ALICE), pub_id.clone(), REPO_PUB.into(), String::new())
        .await
        .unwrap();
    f.projects
        .set_repository(who(ALICE), prv_id.clone(), REPO_PRV.into(), String::new())
        .await
        .unwrap();

    let pub_item = create(&f, &pub_id, "Public item", "").await;
    let prv_item = create(&f, &prv_id, "Private item", "").await;
    let none = String::new;
    items(&f)
        .record_decision(
            who(ALICE),
            pub_item.key.clone(),
            none(),
            "Ship it".into(),
            none(),
            none(),
            none(),
        )
        .await
        .unwrap();
    items(&f)
        .record_decision(
            who(ALICE),
            prv_item.key.clone(),
            none(),
            "Hide it".into(),
            none(),
            none(),
            none(),
        )
        .await
        .unwrap();

    let (body, steps, sections) = doc_plan("Pub plan", &["1"], "");
    let synced = items(&f)
        .sync_document(
            who(ALICE),
            "PUB".into(),
            "pub-plan".into(),
            "plan".into(),
            "draft".into(),
            "Pub plan".into(),
            body,
            steps,
            0,
            none(),
            none(),
            none(),
            none(),
            sections,
        )
        .await
        .unwrap();
    let step_key = &synced.steps[0].key;
    items(&f)
        .document_decision(
            who(ALICE),
            "PUB".into(),
            "pub-plan".into(),
            none(),
            "Plan decision".into(),
            none(),
            none(),
            none(),
        )
        .await
        .unwrap();

    let pool = pool().await;
    for (repo, sig, msg) in [
        (
            REPO_PUB,
            SIG1,
            format!("feat: step work\n\nTask: {step_key}\nAgent: core-implementer"),
        ),
        (REPO_PRV, SIG2, format!("fix: secret\n\nTask: {}", prv_item.key)),
    ] {
        let mut tx = pool.begin().await.unwrap();
        let ev = lorehubevents::BranchPushed {
            repository: repo.into(),
            branch: BRANCH.into(),
            branch_name: "main".into(),
            previous_head: "0".repeat(64),
            head: sig.into(),
            pushed_by: Some(ALICE.into()),
            revision_number: None,
            first_push: false,
            revisions: vec![PushedRevision {
                signature: sig.into(),
                message: msg,
                committed_at: Some(1_700_000_000_000_000),
                committed_by: None,
                created_by: None,
                metadata_read: true,
            }],
            revisions_truncated: false,
            on_default_branch: true,
        };
        on_branch_pushed(
            Arc::new(FakeAuthz::default()),
            Delivery {
                event_id: "pub-commits-test",
                tx: AnyTx::new(&mut *tx),
            },
            ev,
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    *f.authz.down.lock().unwrap() = Some(Error::unavailable("authz down"));

    let p1 = items(&f)
        .public_decisions("PUB".into(), none(), none(), 1)
        .await
        .unwrap();
    assert_eq!(p1.decisions.len(), 1);
    assert_eq!(p1.decisions[0].what, "Plan decision");
    assert_eq!(p1.decisions[0].document, "pub-plan");
    let p2 = items(&f)
        .public_decisions("PUB".into(), none(), p1.next, 1)
        .await
        .unwrap();
    assert_eq!(p2.decisions.len(), 1);
    assert_eq!(p2.decisions[0].what, "Ship it");
    assert!(p2.next.is_empty());

    let by_item = items(&f)
        .public_decisions(pub_id.clone(), format!("item:{}", pub_item.key), none(), 0)
        .await
        .unwrap();
    assert_eq!(by_item.decisions.len(), 1);
    let by_doc = items(&f)
        .public_decisions("PUB".into(), "doc:pub-plan".into(), none(), 0)
        .await
        .unwrap();
    assert_eq!(by_doc.decisions.len(), 1);

    assert_refused(
        items(&f).public_decisions(prv_id.clone(), none(), none(), 0).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        items(&f).public_decisions("PRV".into(), none(), none(), 0).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        items(&f).public_decisions(pending.id.clone(), none(), none(), 0).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );

    let commits = items(&f)
        .public_commits(
            "PUB".into(),
            none(),
            none(),
            none(),
            none(),
            none(),
            none(),
            none(),
            "pub-plan".into(),
            none(),
            0,
        )
        .await
        .unwrap();
    assert_eq!(commits.commits.len(), 1);
    assert_eq!(commits.commits[0].signature, SIG1);
    assert_eq!(commits.commits[0].pushed_by_handle, "Alice#0001");

    assert_refused(
        items(&f)
            .public_commits(
                prv_id,
                none(),
                none(),
                none(),
                none(),
                none(),
                none(),
                none(),
                none(),
                none(),
                0,
            )
            .await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        items(&f)
            .public_commits(
                "PRV".into(),
                none(),
                none(),
                none(),
                none(),
                none(),
                none(),
                none(),
                none(),
                none(),
                0,
            )
            .await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        items(&f)
            .public_commits(
                pending.id,
                none(),
                none(),
                none(),
                none(),
                none(),
                none(),
                none(),
                none(),
                none(),
                0,
            )
            .await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
}

#[tokio::test]
async fn public_item_history_comments_and_links_redact_private_targets_and_hide_private_items() {
    let f = fixture().await;
    let pub_id = f.create(ALICE, "PUB", true).await.unwrap().id;
    let prv_id = f.create(ALICE, "PRV", false).await.unwrap().id;

    let pub_target = create(&f, &pub_id, "Pub target", "").await;
    let prv_target = create(&f, &prv_id, "Prv target", "").await;
    let pub_item = create(
        &f,
        &pub_id,
        "Main pub",
        &format!("Mentions {} and {}", pub_target.key, prv_target.key),
    )
    .await;

    let none = String::new;
    items(&f)
        .comment(who(ALICE), pub_item.key.clone(), "First comment".into(), none(), none())
        .await
        .unwrap();
    items(&f)
        .comment(
            who(ALICE),
            pub_item.key.clone(),
            "Second comment".into(),
            none(),
            none(),
        )
        .await
        .unwrap();
    items(&f)
        .comment(
            who(ALICE),
            prv_target.key.clone(),
            "Secret comment".into(),
            none(),
            none(),
        )
        .await
        .unwrap();

    items(&f)
        .link(
            who(ALICE),
            pub_item.key.clone(),
            "blocks".into(),
            OBJECT_ITEM.into(),
            prv_target.key.clone(),
            none(),
            none(),
        )
        .await
        .unwrap();
    items(&f)
        .link(
            who(ALICE),
            prv_target.key.clone(),
            "blocks".into(),
            OBJECT_ITEM.into(),
            pub_item.key.clone(),
            none(),
            none(),
        )
        .await
        .unwrap();
    items(&f)
        .link(
            who(ALICE),
            pub_item.key.clone(),
            "originates-from".into(),
            OBJECT_GIT_COMMIT.into(),
            "deadbeef".into(),
            none(),
            none(),
        )
        .await
        .unwrap();

    let (body, steps, sections) = doc_plan("Private plan", &["1"], "");
    let prv_doc = items(&f)
        .sync_document(
            who(ALICE),
            "PRV".into(),
            "prv-plan".into(),
            "plan".into(),
            "draft".into(),
            "Private plan".into(),
            body,
            steps,
            0,
            none(),
            none(),
            none(),
            none(),
            sections,
        )
        .await
        .unwrap();
    // Link pub_item to a private document in PRV via direct row for redaction check in history & links.
    sqlx::query(
        "INSERT INTO tracker.links (id, from_kind, from_id, kind, to_kind, to_id, source, created_by) \
         SELECT gen_random_uuid(), 'item', $1, 'part-of', 'document', d.id::text, 'sync', $2::uuid \
         FROM tracker.documents d JOIN tracker.projects p ON p.id = d.project_id \
         WHERE p.key = 'PRV' AND d.slug = 'prv-plan'",
    )
    .bind(&pub_item.id)
    .bind(ALICE)
    .execute(&pool().await)
    .await
    .unwrap();
    let _ = prv_doc;

    // Signed-in ALICE sees both pub_target and prv_target in v1 history links.
    let alice_hist = items(&f)
        .item_history(who(ALICE), pub_item.key.clone(), none(), 10)
        .await
        .unwrap();
    let alice_v1 = alice_hist.entries.iter().find(|e| e.version == 1).unwrap();
    assert_eq!(alice_v1.changes["links"][1].as_array().unwrap().len(), 2);

    *f.authz.down.lock().unwrap() = Some(Error::unavailable("authz down"));

    // public_item_history redacts private item link target and omits links entry where only private target existed.
    let pub_h1 = items(&f)
        .public_item_history(pub_item.key.clone(), none(), 2)
        .await
        .unwrap();
    assert_eq!(pub_h1.entries.len(), 2);
    assert!(!pub_h1.next.is_empty());
    let pub_h2 = items(&f)
        .public_item_history(pub_item.key.clone(), pub_h1.next, 10)
        .await
        .unwrap();
    let all_entries: Vec<_> = pub_h1.entries.into_iter().chain(pub_h2.entries).collect();
    let pub_v1 = all_entries.iter().find(|e| e.version == 1).unwrap();
    let added = pub_v1.changes["links"][1].as_array().unwrap();
    assert_eq!(added.len(), 1);
    assert_eq!(added[0]["to"].as_str(), Some(pub_target.key.as_str()));
    // Version 2 added blocks -> prv_target; with prv_target redacted, "links" is omitted on that entry.
    let pub_v2 = all_entries.iter().find(|e| e.version == 2).unwrap();
    assert!(
        !pub_v2.changes.contains_key("links"),
        "private-only links entry is omitted"
    );

    assert_refused(
        items(&f).public_item_history(prv_target.key.clone(), none(), 10).await,
        Status::NotFound,
        UNKNOWN_ITEM,
    );

    // public_item_comments pages newest->older, oldest-first within a page, and hides private item.
    let c1 = items(&f)
        .public_item_comments(pub_item.key.clone(), none(), 1)
        .await
        .unwrap();
    assert_eq!(c1.comments.len(), 1);
    assert_eq!(c1.comments[0].body, "Second comment");
    let c2 = items(&f)
        .public_item_comments(pub_item.key.clone(), c1.next, 1)
        .await
        .unwrap();
    assert_eq!(c2.comments[0].body, "First comment");
    assert!(c2.next.is_empty());
    assert_refused(
        items(&f).public_item_comments(prv_target.key.clone(), none(), 10).await,
        Status::NotFound,
        UNKNOWN_ITEM,
    );

    // public_item_links filters out private item/doc links (both outgoing and incoming) and keeps public + external.
    let l_page = items(&f)
        .public_item_links(pub_item.key.clone(), none(), 10)
        .await
        .unwrap();
    let ends: Vec<(&str, &str)> = l_page
        .links
        .iter()
        .map(|l| (l.to_kind.as_str(), l.to.as_str()))
        .collect();
    assert_eq!(
        ends,
        [(OBJECT_ITEM, pub_target.key.as_str()), (OBJECT_GIT_COMMIT, "deadbeef")]
    );
    assert!(l_page
        .links
        .iter()
        .all(|l| l.to != prv_target.key && l.to != "prv-plan" && l.from != prv_target.key));
    assert_refused(
        items(&f).public_item_links(prv_target.key, none(), 10).await,
        Status::NotFound,
        UNKNOWN_ITEM,
    );
    // Sanity check `OBJECT_DOCUMENT` import used.
    let _ = OBJECT_DOCUMENT;
}

#[tokio::test]
async fn public_documents_document_and_revisions_read_public_only_and_redact_addresses() {
    let f = fixture().await;
    let pub_id = f.create(ALICE, "PUB", true).await.unwrap().id;
    let prv_id = f.create(ALICE, "PRV", false).await.unwrap().id;
    let pending = f.pending("PND", true).await;

    let pub_item = create(&f, &pub_id, "Public addressed", "").await;
    let prv_item = create(&f, &prv_id, "Private addressed", "").await;

    let none = String::new;
    let mention_text = format!("Addresses {} and {}", pub_item.key, prv_item.key);
    let (body1, steps1, sections1) = doc_plan("Alpha v1", &["1"], &mention_text);
    let v1 = items(&f)
        .sync_document(
            who(ALICE),
            "PUB".into(),
            "alpha-plan".into(),
            "plan".into(),
            "draft".into(),
            "Alpha v1".into(),
            body1,
            steps1,
            0,
            none(),
            none(),
            none(),
            none(),
            sections1,
        )
        .await
        .unwrap();
    let (body2, steps2, sections2) = plan_body(
        "Alpha v2",
        "",
        "",
        &mention_text,
        &[("1", &v1.steps[0].key, "Step 1", "work")],
    );
    items(&f)
        .sync_document(
            who(ALICE),
            "PUB".into(),
            "alpha-plan".into(),
            "plan".into(),
            "in progress".into(),
            "Alpha v2".into(),
            body2,
            steps2,
            1,
            none(),
            none(),
            none(),
            none(),
            sections2,
        )
        .await
        .unwrap();
    let (beta_body, beta_steps, beta_sections) = doc_plan("Beta", &[], "Beta reference");
    items(&f)
        .sync_document(
            who(ALICE),
            "PUB".into(),
            "beta-ref".into(),
            "reference".into(),
            "draft".into(),
            "Beta".into(),
            beta_body,
            beta_steps,
            0,
            none(),
            none(),
            none(),
            none(),
            beta_sections,
        )
        .await
        .unwrap();
    let (prv_body, prv_steps, prv_sections) = doc_plan("Secret", &[], "Secret");
    items(&f)
        .sync_document(
            who(ALICE),
            "PRV".into(),
            "secret-doc".into(),
            "plan".into(),
            "draft".into(),
            "Secret".into(),
            prv_body,
            prv_steps,
            0,
            none(),
            none(),
            none(),
            none(),
            prv_sections,
        )
        .await
        .unwrap();

    // Signed-in ALICE sees both pub_item and prv_item in addresses.
    let alice_doc = items(&f)
        .get_document(who(ALICE), "PUB".into(), "alpha-plan".into())
        .await
        .unwrap();
    let alice_addrs: Vec<&str> = alice_doc.addresses.iter().map(|a| a.key.as_str()).collect();
    assert_eq!(alice_addrs, [prv_item.key.as_str(), pub_item.key.as_str()]);

    *f.authz.down.lock().unwrap() = Some(Error::unavailable("authz down"));

    // public_documents lists and pages public project docs, hiding private/pending.
    let d1 = items(&f)
        .public_documents("PUB".into(), none(), none(), none(), 1)
        .await
        .unwrap();
    assert_eq!(d1.documents.len(), 1);
    assert_eq!(d1.documents[0].slug, "alpha-plan");
    assert_eq!(d1.documents[0].steps_total, 1);
    let d2 = items(&f)
        .public_documents("PUB".into(), none(), none(), d1.next, 1)
        .await
        .unwrap();
    assert_eq!(d2.documents[0].slug, "beta-ref");
    assert!(d2.next.is_empty());

    assert_refused(
        items(&f)
            .public_documents(prv_id.clone(), none(), none(), none(), 0)
            .await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        items(&f)
            .public_documents("PRV".into(), none(), none(), none(), 0)
            .await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        items(&f)
            .public_documents(pending.id.clone(), none(), none(), none(), 0)
            .await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );

    // public_document redacts private addresses and hides private/pending/missing docs.
    let pub_doc = items(&f)
        .public_document("PUB".into(), "alpha-plan".into())
        .await
        .unwrap();
    assert_eq!(pub_doc.document.title, "Alpha v2");
    let pub_addrs: Vec<&str> = pub_doc.addresses.iter().map(|a| a.key.as_str()).collect();
    assert_eq!(pub_addrs, [pub_item.key.as_str()]);

    assert_refused(
        items(&f).public_document("PRV".into(), "secret-doc".into()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        items(&f).public_document(pending.id.clone(), "alpha-plan".into()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        items(&f).public_document("PUB".into(), "missing-doc".into()).await,
        Status::NotFound,
        UNKNOWN_DOCUMENT,
    );

    // public_document_revisions pages newest->older and hides private/pending/missing docs.
    let r1 = items(&f)
        .public_document_revisions("PUB".into(), "alpha-plan".into(), none(), 1)
        .await
        .unwrap();
    assert_eq!(r1.revisions.len(), 1);
    assert_eq!(
        (r1.revisions[0].version, r1.revisions[0].title.as_str()),
        (2, "Alpha v2")
    );
    let r2 = items(&f)
        .public_document_revisions("PUB".into(), "alpha-plan".into(), r1.next, 1)
        .await
        .unwrap();
    assert_eq!(
        (r2.revisions[0].version, r2.revisions[0].title.as_str()),
        (1, "Alpha v1")
    );
    assert!(r2.next.is_empty());

    assert_refused(
        items(&f)
            .public_document_revisions("PRV".into(), "secret-doc".into(), none(), 1)
            .await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        items(&f)
            .public_document_revisions(pending.id, "alpha-plan".into(), none(), 1)
            .await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        items(&f)
            .public_document_revisions("PUB".into(), "missing-doc".into(), none(), 1)
            .await,
        Status::NotFound,
        UNKNOWN_DOCUMENT,
    );
}

#[test]
fn public_conformance_probes_refuse_only_outside_their_cap() {
    use crate::conformance::*;
    assert!(conformance_public_project_by_repository_repository_rejected(
        ID_HEX_BYTES - 1
    ));
    assert!(!conformance_public_project_by_repository_repository_rejected(
        ID_HEX_BYTES
    ));
    assert!(conformance_public_project_by_repository_repository_rejected(
        ID_HEX_BYTES + 1
    ));

    type Bound = (&'static str, usize, fn(usize) -> bool);
    let bounds: &[Bound] = &[
        (
            "publicDecisions.query",
            trackerapi::MAX_QUERY_BYTES,
            conformance_public_decisions_query_rejected,
        ),
        (
            "publicDecisions.cursor",
            trackerapi::MAX_CURSOR_BYTES,
            conformance_public_decisions_cursor_rejected,
        ),
        (
            "publicCommits.model",
            trackerapi::MAX_MODEL_BYTES,
            conformance_public_commits_model_rejected,
        ),
        (
            "publicCommits.agent_type",
            trackerapi::MAX_TRAILER_VALUE_BYTES,
            conformance_public_commits_agent_type_rejected,
        ),
        (
            "publicCommits.kind",
            trackerapi::MAX_TRAILER_VALUE_BYTES,
            conformance_public_commits_kind_rejected,
        ),
        (
            "publicCommits.plan",
            trackerapi::MAX_SLUG_BYTES,
            conformance_public_commits_plan_rejected,
        ),
        (
            "publicCommits.cursor",
            trackerapi::MAX_CURSOR_BYTES,
            conformance_public_commits_cursor_rejected,
        ),
        (
            "publicItemHistory.cursor",
            trackerapi::MAX_CURSOR_BYTES,
            conformance_public_item_history_cursor_rejected,
        ),
        (
            "publicItemComments.cursor",
            trackerapi::MAX_CURSOR_BYTES,
            conformance_public_item_comments_cursor_rejected,
        ),
        (
            "publicItemLinks.cursor",
            trackerapi::MAX_CURSOR_BYTES,
            conformance_public_item_links_cursor_rejected,
        ),
        (
            "publicDocument.slug",
            trackerapi::MAX_SLUG_BYTES,
            conformance_public_document_slug_rejected,
        ),
        (
            "publicDocuments.doc_type",
            trackerapi::MAX_DOC_TYPE_BYTES,
            conformance_public_documents_doc_type_rejected,
        ),
        (
            "publicDocuments.query",
            trackerapi::MAX_QUERY_BYTES,
            conformance_public_documents_query_rejected,
        ),
        (
            "publicDocuments.cursor",
            trackerapi::MAX_CURSOR_BYTES,
            conformance_public_documents_cursor_rejected,
        ),
        (
            "publicDocumentRevisions.slug",
            trackerapi::MAX_SLUG_BYTES,
            conformance_public_document_revisions_slug_rejected,
        ),
        (
            "publicDocumentRevisions.cursor",
            trackerapi::MAX_CURSOR_BYTES,
            conformance_public_document_revisions_cursor_rejected,
        ),
        (
            "recordStepEvent.state",
            trackerapi::MAX_STEP_STATE_BYTES,
            conformance_record_step_event_state_rejected,
        ),
        (
            "recordStepEvent.detail",
            trackerapi::MAX_STEP_DETAIL_BYTES,
            conformance_record_step_event_detail_rejected,
        ),
        (
            "recordStepEvent.extensions",
            trackerapi::MAX_STEP_EXTENSIONS,
            conformance_record_step_event_extensions_rejected,
        ),
        (
            "recordStepEvent.extensions.value",
            trackerapi::MAX_STEP_VALUE_BYTES,
            conformance_record_step_event_extension_value_rejected,
        ),
        (
            "recordStepEvent.extensions.why",
            trackerapi::MAX_STEP_WHY_BYTES,
            conformance_record_step_event_extension_why_rejected,
        ),
        (
            "recordStepEvent.model",
            trackerapi::MAX_MODEL_BYTES,
            conformance_record_step_event_model_rejected,
        ),
        (
            "recordStepEvent.on_behalf_of",
            trackerapi::MAX_HANDLE_BYTES,
            conformance_record_step_event_on_behalf_of_rejected,
        ),
        (
            "stepEvents.cursor",
            trackerapi::MAX_CURSOR_BYTES,
            conformance_step_events_cursor_rejected,
        ),
    ];
    for (name, cap, probe) in bounds {
        assert!(!probe(*cap), "{name} should pass at cap {cap}");
        assert!(probe(*cap + 1), "{name} should refuse over cap {}", *cap + 1);
    }
}
