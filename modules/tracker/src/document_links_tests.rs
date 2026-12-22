//! Links with a document end: who writes them, how an item shows them and the mentions of a document body, against
//! the local Postgres.

use opsapi::Status;
use sqlx::PgPool;
use trackerapi::{
    LINK_ADDRESSES, LINK_PART_OF, MAX_DOC_MENTIONS, OBJECT_DOCUMENT, OBJECT_ITEM, SOURCE_MANUAL, SOURCE_MENTION,
    SOURCE_SYNC,
};

use crate::links::{mentioned, AUTOMATIC_LINK};
use crate::links_tests::{edge, edges, get, item, link, link_history, pool, unlink};
use crate::test_support::{assert_refused, fixture, ALICE, CAROL};

/// A document of `project` with `slug`, as a document sync stores it.
async fn document(pool: &PgPool, project: &str, slug: &str) -> String {
    sqlx::query_scalar(
        "INSERT INTO tracker.documents (id, project_id, slug, doc_type, title, created_by) \
         VALUES (gen_random_uuid(), $1::uuid, $2, 'plan', 't', $3::uuid) RETURNING id::text",
    )
    .bind(project)
    .bind(slug)
    .bind(ALICE)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// `tracker.add_doc_mentions` of the keys `text` names, capped as a document body is, in scope `(all, readable)`.
async fn doc_mentions(pool: &PgPool, doc: &str, text: &str, all: bool, readable: &[String]) -> i32 {
    let (keys, ns) = mentioned(text, MAX_DOC_MENTIONS);
    sqlx::query_scalar(
        "SELECT tracker.add_doc_mentions($1::uuid, $2::text[], $3::bigint[], $4, $5::text[]::uuid[], $6::uuid, NULL, '')",
    )
    .bind(doc)
    .bind(keys)
    .bind(ns)
    .bind(all)
    .bind(readable)
    .bind(ALICE)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// `(to_id, source)` of every `addresses` link of `doc`, ordered by `to_id`.
async fn doc_links(pool: &PgPool, doc: &str) -> Vec<(String, String)> {
    sqlx::query_as(
        "SELECT to_id, source FROM tracker.links \
         WHERE from_kind = 'document' AND from_id = $1 AND kind = 'addresses' AND to_kind = 'item' ORDER BY to_id",
    )
    .bind(doc)
    .fetch_all(pool)
    .await
    .unwrap()
}

/// The kinds of `DOC_LINK_PAIRS` are a document sync's own: link and unlink refuse them before any statement,
/// and a document end with a kind of `LINK_PAIRS` is no pair at all.
#[tokio::test]
async fn link_and_unlink_refuse_the_document_link_kinds_and_a_document_end() {
    let f = fixture().await;
    let swg = f.create(ALICE, "SWG", false).await.unwrap().id;
    let a = item(&f, &swg, "a", "").await;
    let b = item(&f, &swg, "b", "").await;
    assert_refused(
        link(&f, ALICE, &a.key, LINK_PART_OF, OBJECT_DOCUMENT, "a-plan").await,
        Status::Invalid,
        AUTOMATIC_LINK,
    );
    assert_refused(
        unlink(&f, ALICE, &a.key, LINK_PART_OF, OBJECT_DOCUMENT, "a-plan").await,
        Status::Invalid,
        AUTOMATIC_LINK,
    );
    assert_refused(
        link(&f, ALICE, &a.key, LINK_ADDRESSES, "", &b.key).await,
        Status::Invalid,
        AUTOMATIC_LINK,
    );
    assert_refused(
        unlink(&f, ALICE, &a.key, LINK_ADDRESSES, OBJECT_ITEM, &b.key).await,
        Status::Invalid,
        AUTOMATIC_LINK,
    );
    for kind in ["mentions", "blocks", "originates-from"] {
        let err = link(&f, ALICE, &a.key, kind, OBJECT_DOCUMENT, "a-plan")
            .await
            .unwrap_err();
        assert!(
            err.status == Status::Invalid && err.msg.starts_with("kind: with this to_kind not one of "),
            "{err:?}"
        );
    }
    assert_eq!(get(&f, ALICE, &a.key).await.item.version, a.version);
}

/// An item shows the plan it is part of and the documents that address it, each by slug; a document in a project
/// the caller cannot read hides both ways. Neither link bumps the item's version or writes its history.
#[tokio::test]
async fn a_document_end_shows_as_its_slug_and_hides_from_a_non_member() {
    let f = fixture().await;
    let pool = pool().await;
    let public = f.create(ALICE, "PUB", true).await.unwrap().id;
    let private = f.create(ALICE, "PRV", false).await.unwrap().id;
    let shown = item(&f, &public, "shown", "").await;
    let doc = document(&pool, &private, "secret-plan").await;
    sqlx::query(
        "INSERT INTO tracker.links (id, from_kind, from_id, kind, to_kind, to_id, source) \
         VALUES (gen_random_uuid(), 'item', $1, 'part-of', 'document', $2, 'sync')",
    )
    .bind(&shown.id)
    .bind(&doc)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        doc_mentions(&pool, &doc, &format!("Step 1 fixes {}.", shown.key), true, &[]).await,
        1
    );

    let member = get(&f, ALICE, &shown.key).await;
    assert_eq!(
        edges(&member),
        [
            edge(&shown.key, LINK_PART_OF, "secret-plan", SOURCE_SYNC),
            edge("secret-plan", LINK_ADDRESSES, &shown.key, SOURCE_MENTION),
        ]
    );
    assert_eq!(member.links[0].to_kind, OBJECT_DOCUMENT);
    assert_eq!(member.item.version, shown.version);
    assert!(link_history(&pool, &shown.id).await.is_empty());
    let outsider = get(&f, CAROL, &shown.key).await;
    assert!(outsider.links.is_empty() && !outsider.more_links, "{outsider:?}");
    assert!(!format!("{outsider:?}").contains("secret-plan"), "{outsider:?}");
}

/// A refresh replaces the document's body mentions: a key that left the text loses its link, a key in a project
/// the writer cannot read gets none, a link with another source stays, and no item's version moves.
#[tokio::test]
async fn a_document_mention_refresh_drops_a_key_that_left_the_text() {
    let f = fixture().await;
    let pool = pool().await;
    let public = f.create(ALICE, "PUB", true).await.unwrap().id;
    let private = f.create(ALICE, "PRV", false).await.unwrap().id;
    let a = item(&f, &public, "a", "").await;
    let b = item(&f, &public, "b", "").await;
    let c = item(&f, &private, "c", "").await;
    let doc = document(&pool, &public, "a-plan").await;
    let mention = |id: &str| (id.to_string(), SOURCE_MENTION.to_string());
    let mut want = vec![mention(&a.id), mention(&b.id)];
    want.sort();

    let text = format!("{} and {}, also {}", a.key, b.key, c.key);
    assert_eq!(doc_mentions(&pool, &doc, &text, false, &[]).await, 2);
    assert_eq!(doc_links(&pool, &doc).await, want);
    assert_eq!(
        doc_mentions(&pool, &doc, &text, false, &[]).await,
        0,
        "an unchanged text writes nothing"
    );
    sqlx::query(
        "INSERT INTO tracker.links (id, from_kind, from_id, kind, to_kind, to_id, source) \
         VALUES (gen_random_uuid(), 'document', $1, 'addresses', 'item', $2, 'manual')",
    )
    .bind(&doc)
    .bind(&c.id)
    .execute(&pool)
    .await
    .unwrap();

    assert_eq!(
        doc_mentions(&pool, &doc, &format!("only {} now", b.key), false, &[]).await,
        1
    );
    let mut want = vec![mention(&b.id), (c.id.clone(), SOURCE_MANUAL.to_string())];
    want.sort();
    assert_eq!(doc_links(&pool, &doc).await, want);
    for it in [&a, &b] {
        assert_eq!(get(&f, ALICE, &it.key).await.item.version, it.version);
        assert!(link_history(&pool, &it.id).await.is_empty());
    }
}

/// The SQL that keeps or deletes a document's links names the contract's strings.
#[test]
fn document_link_sql_names_the_contract_strings() {
    let delete = format!("from_kind = '{OBJECT_DOCUMENT}' AND from_id = ANY(v_documents)");
    assert!(crate::schema::SCHEMA_DDL.contains(&delete), "delete_project: {delete}");
    let to = format!("to_kind = '{OBJECT_DOCUMENT}' AND to_id = ANY(v_documents)");
    assert!(crate::schema::SCHEMA_DDL.contains(&to), "delete_project: {to}");
    let insert =
        format!("'{OBJECT_DOCUMENT}', p_document::text, '{LINK_ADDRESSES}', '{OBJECT_ITEM}', t, '{SOURCE_MENTION}'");
    assert!(
        crate::link_schema::LINK_DDL.contains(&insert),
        "add_doc_mentions: {insert}"
    );
}
