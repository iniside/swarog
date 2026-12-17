//! `Items::items_linked_to` and `public_items_linked_to` against the local Postgres, the in-memory authz and the
//! in-memory directory: the items linked `implemented-by` to a merge request or a revision, their step, and the scope
//! of projects they are kept to.

use opsapi::{Error, Status};
use sqlx::PgPool;
use trackerapi::{
    Item, Items, LinkedItem, LinkedItems, CONTRIBUTOR_ROLE, MAX_REF_BYTES, OBJECT_LORE_REVIEW, OBJECT_LORE_REVISION,
    SOURCE_COMMIT, SOURCE_REVIEW,
};

use crate::links::REVISION_REF;
use crate::service::UNKNOWN_PROJECT;
use crate::test_support::{assert_refused, fixture, new_item, plan_body, who, Fixture, ALICE, BOB, CAROL};

const MR: &str = "0123456789abcdef0123456789abcdef";
const OTHER_MR: &str = "fedcba9876543210fedcba9876543210";
const REV: &str = "0123456789abcdef0123456789abcdef:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

fn items(f: &Fixture) -> &dyn Items {
    &f.projects
}

async fn item(f: &Fixture, project: &str, title: &str) -> Item {
    f.create_item(ALICE, new_item(project, title)).await.unwrap()
}

/// An `implemented-by` link from `item` to (`to_kind`, `to`), as the review and commit subscriptions write it.
async fn implemented_by(pool: &PgPool, item: &str, to_kind: &str, to: &str) {
    let source = if to_kind == OBJECT_LORE_REVIEW {
        SOURCE_REVIEW
    } else {
        SOURCE_COMMIT
    };
    sqlx::query(
        "INSERT INTO tracker.links (id, from_kind, from_id, kind, to_kind, to_id, source, source_ref) \
         VALUES (gen_random_uuid(), 'item', $1, 'implemented-by', $2, $3, $4, 'abc123')",
    )
    .bind(item)
    .bind(to_kind)
    .bind(to)
    .bind(source)
    .execute(pool)
    .await
    .unwrap();
}

async fn linked(f: &Fixture, user: &str, project: &str, to_kind: &str, to: &str) -> Result<LinkedItems, Error> {
    items(f)
        .items_linked_to(who(user), project.into(), to_kind.into(), to.into())
        .await
}

async fn public_linked(f: &Fixture, project: &str, to_kind: &str, to: &str) -> Result<LinkedItems, Error> {
    items(f)
        .public_items_linked_to(project.into(), to_kind.into(), to.into())
        .await
}

fn shown(item: &Item) -> LinkedItem {
    LinkedItem {
        key: item.key.clone(),
        title: item.title.clone(),
        state: item.state.clone(),
        plan: String::new(),
        step: String::new(),
    }
}

#[tokio::test]
async fn a_merge_request_named_by_two_items_answers_both_with_their_state_and_nothing_else() {
    let (f, pool) = (fixture().await, pool().await);
    let swg = f.create(ALICE, "SWG", false).await.unwrap().id;
    f.authz.grants(BOB, &swg, CONTRIBUTOR_ROLE);
    let a = item(&f, &swg, "marmot burrow").await;
    let b = item(&f, &swg, "heron nest").await;
    let other = item(&f, &swg, "badger sett").await;
    implemented_by(&pool, &a.id, OBJECT_LORE_REVIEW, MR).await;
    implemented_by(&pool, &b.id, OBJECT_LORE_REVIEW, MR).await;
    implemented_by(&pool, &other.id, OBJECT_LORE_REVIEW, OTHER_MR).await;
    implemented_by(&pool, &other.id, OBJECT_LORE_REVISION, REV).await;

    let got = linked(&f, BOB, "SWG", OBJECT_LORE_REVIEW, MR).await.unwrap();
    assert_eq!(
        got,
        LinkedItems {
            items: vec![shown(&a), shown(&b)],
            more: false
        }
    );
    assert!(got.items.iter().all(|i| i.state == "open"), "{got:?}");
    let by_revision = linked(&f, BOB, &swg, OBJECT_LORE_REVISION, REV).await.unwrap();
    assert_eq!(
        by_revision.items,
        vec![shown(&other)],
        "a revision is looked up by its own value, the project by id"
    );
}

#[tokio::test]
async fn a_caller_who_cannot_read_the_project_is_not_found_and_items_of_unread_projects_are_left_out() {
    let (f, pool) = (fixture().await, pool().await);
    let swg = f.create(ALICE, "SWG", false).await.unwrap().id;
    let hid = f.create(ALICE, "HID", false).await.unwrap().id;
    f.authz.grants(BOB, &swg, CONTRIBUTOR_ROLE);
    let a = item(&f, &swg, "linked marmot").await;
    let hidden = item(&f, &hid, "hidden heron").await;
    implemented_by(&pool, &a.id, OBJECT_LORE_REVIEW, MR).await;
    implemented_by(&pool, &hidden.id, OBJECT_LORE_REVIEW, MR).await;

    assert_refused(
        linked(&f, CAROL, "SWG", OBJECT_LORE_REVIEW, MR).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        linked(&f, BOB, "HID", OBJECT_LORE_REVIEW, MR).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    let got = linked(&f, BOB, "SWG", OBJECT_LORE_REVIEW, MR).await.unwrap();
    assert_eq!(
        got.items,
        vec![shown(&a)],
        "the item of a project BOB cannot read is left out"
    );
    let all = linked(&f, ALICE, "SWG", OBJECT_LORE_REVIEW, MR).await.unwrap();
    assert_eq!(all.items, vec![shown(&hidden), shown(&a)], "ALICE reads both projects");
}

#[tokio::test]
async fn the_public_variant_answers_only_for_a_public_project_and_only_its_public_items() {
    let (f, pool) = (fixture().await, pool().await);
    let open = f.create(ALICE, "OPN", true).await.unwrap().id;
    let closed = f.create(ALICE, "CLS", false).await.unwrap().id;
    let a = item(&f, &open, "public marmot").await;
    let hidden = item(&f, &closed, "private heron").await;
    implemented_by(&pool, &a.id, OBJECT_LORE_REVIEW, MR).await;
    implemented_by(&pool, &hidden.id, OBJECT_LORE_REVIEW, MR).await;

    let got = public_linked(&f, "OPN", OBJECT_LORE_REVIEW, MR).await.unwrap();
    assert_eq!(got.items, vec![shown(&a)], "an item of a private project never shows");
    assert_refused(
        public_linked(&f, "CLS", OBJECT_LORE_REVIEW, MR).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    let pending = f.pending("PND", true).await;
    assert_refused(
        public_linked(&f, &pending.id, OBJECT_LORE_REVIEW, MR).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
}

#[tokio::test]
async fn a_step_task_answers_its_plan_slug_and_step_id() {
    let (f, pool) = (fixture().await, pool().await);
    let swg = f.create(ALICE, "SWG", false).await.unwrap().id;
    let (body, steps, sections) = plan_body("A plan", "", "", "", &[("3a", "", "Do it", "the step")]);
    let none = String::new;
    let synced = items(&f)
        .sync_document(
            who(ALICE),
            swg.clone(),
            "a-plan".into(),
            "plan".into(),
            "draft".into(),
            "A plan".into(),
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
    let key = synced.steps[0].key.clone();
    let task_id: String = sqlx::query_scalar("SELECT item_id::text FROM tracker.document_steps WHERE step_id = '3a'")
        .fetch_one(&pool)
        .await
        .unwrap();
    implemented_by(&pool, &task_id, OBJECT_LORE_REVIEW, MR).await;

    let got = linked(&f, ALICE, "SWG", OBJECT_LORE_REVIEW, MR).await.unwrap();
    assert_eq!(got.items.len(), 1, "{got:?}");
    assert_eq!(
        (
            got.items[0].key.as_str(),
            got.items[0].plan.as_str(),
            got.items[0].step.as_str()
        ),
        (key.as_str(), "a-plan", "3a")
    );
}

#[tokio::test]
async fn an_unknown_to_kind_or_a_malformed_target_is_invalid_before_any_io() {
    let f = fixture().await;
    // NOPE names no project: each refusal comes before the project is read.
    let kinds = format!("to_kind: one of {OBJECT_LORE_REVIEW}, {OBJECT_LORE_REVISION}");
    for to_kind in ["item", "document", "git-commit", ""] {
        assert_refused(linked(&f, BOB, "NOPE", to_kind, MR).await, Status::Invalid, &kinds);
        assert_refused(public_linked(&f, "NOPE", to_kind, MR).await, Status::Invalid, &kinds);
    }
    let bytes = format!("to: 1 to {MAX_REF_BYTES} bytes");
    assert_refused(
        linked(&f, BOB, "NOPE", OBJECT_LORE_REVIEW, "").await,
        Status::Invalid,
        &bytes,
    );
    assert_refused(
        linked(&f, BOB, "NOPE", OBJECT_LORE_REVIEW, &"a".repeat(MAX_REF_BYTES + 1)).await,
        Status::Invalid,
        &bytes,
    );
    assert_refused(
        linked(&f, BOB, "NOPE", OBJECT_LORE_REVISION, MR).await,
        Status::Invalid,
        REVISION_REF,
    );
    assert_refused(
        linked(&f, BOB, "NOPE", OBJECT_LORE_REVIEW, &"a".repeat(MAX_REF_BYTES)).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
}
