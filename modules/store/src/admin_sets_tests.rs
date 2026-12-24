use std::collections::BTreeMap;

use sqlx::PgPool;
use storeapi::{AxisValue, ProductDecl, ProductGroup};
use testdb::test_pool;

use super::*;
use crate::admin::tests::{admin, call, prepare_call, query, table};
use crate::tests::{decl, drop_database, id_of, own_database, service};

/// What a fresh form posts, with `over` typed into it.
fn posted(form: &FormSpec, over: &[(&str, &str)]) -> BTreeMap<String, String> {
    assert_eq!(controlplane::form_spec_errors(form), Vec::<String>::new());
    let mut input: BTreeMap<String, String> = form
        .fields
        .iter()
        .filter_map(|f| Some((f.key.clone(), f.default.clone()?)))
        .collect();
    for (key, value) in over {
        assert!(form.fields.iter().any(|f| f.key == *key), "no field {key}");
        input.insert(key.to_string(), value.to_string());
    }
    input
}

/// A new set of `knife` and `sharp`.
fn filled(over: &[(&str, &str)]) -> BTreeMap<String, String> {
    let mut all = vec![
        ("name_pl", "Nóż i ostrzałka"),
        ("name_en", "Knife and sharpener"),
        ("text_pl", "Taniej razem"),
        ("text_en", "Cheaper together"),
        ("percent", "10"),
        ("part_1_add_products", "knife"),
        ("part_2_add_products", "sharp"),
        ("active", "true"),
    ];
    all.extend(over);
    posted(&set_form(None), &all)
}

async fn invoke(
    a: &StoreAdmin,
    action: &str,
    item: Option<&str>,
    revision: Option<u64>,
    input: BTreeMap<String, String>,
) -> InvokeOutcome {
    let mut req = call(action, item, &[]);
    req.input = input;
    req.expected_revision = revision;
    a.invoke(req).await.unwrap()
}

async fn opened(a: &StoreAdmin, action: &str, item: &str) -> FormSpec {
    match a.prepare(prepare_call(action, item)).await.unwrap() {
        Then::Form(form) => form,
        other => panic!("expected a form, got {other:?}"),
    }
}

fn refused(outcome: InvokeOutcome) -> Vec<String> {
    match outcome {
        InvokeOutcome::FieldErrors(e) => e.into_keys().collect(),
        other => panic!("expected field errors, got {other:?}"),
    }
}

fn saved(outcome: InvokeOutcome) {
    assert!(matches!(outcome, InvokeOutcome::Ok { .. }), "{outcome:?}");
}

/// Each set's id with the references of its products by part.
async fn stored(pool: &PgPool) -> Vec<(String, Vec<String>)> {
    sqlx::query_as(
        "SELECT s.id, array_agg(n.part || ':' || p.external_ref ORDER BY n.part, p.external_ref) \
           FROM store.product_sets s JOIN store.product_set_products n ON n.set_id = s.id \
           JOIN store.products p ON p.id = n.product_id GROUP BY s.id",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

fn variant(external_ref: &str, family: &str) -> ProductDecl {
    ProductDecl {
        group: Some(ProductGroup {
            reference: family.into(),
            name: family.into(),
        }),
        axes: vec![AxisValue {
            axis: "size".into(),
            axis_label: Default::default(),
            value: external_ref.into(),
            value_label: Default::default(),
        }],
        ..decl(external_ref, 1_000)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_set_is_added_once_and_its_parts_are_edited_with_the_shown_revision() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let svc = service(&pool).await;
    let a = admin(&svc, &pool, None);
    let mut decls = vec![decl("knife", 40_000), decl("sharp", 10_000), decl("stone", 5_000)];
    decls.extend([variant("sheath-s", "sheaths"), variant("sheath-l", "sheaths")]);
    svc.upsert_products("feed".into(), decls).await.unwrap();

    assert!(matches!(
        a.panel(query(SETS, None, None)).await.unwrap().primitive,
        Primitive::Empty { .. }
    ));
    // Sent twice at once, as after a lost answer: one set.
    let (first, second) = tokio::join!(
        invoke(&a, NEW_SET, None, None, filled(&[])),
        invoke(&a, NEW_SET, None, None, filled(&[])),
    );
    let (ok, again) = match first {
        InvokeOutcome::Ok { .. } => (first, second),
        _ => (second, first),
    };
    saved(ok);
    assert_eq!(refused(again), ["name_pl"]);
    let sets = stored(&pool).await;
    assert_eq!(sets.len(), 1);
    assert_eq!(sets[0].1, ["1:knife", "2:sharp"]);
    let id = sets[0].0.clone();

    let listed = table(a.panel(query(SETS, Some("sharpener"), None)).await.unwrap()).rows;
    assert_eq!(listed[0].item.as_deref(), Some(id.as_str()));
    assert_eq!(listed[0].cells[1].value, "on");
    assert_eq!(listed[0].cells[3].value, "2 parts, 2 products");

    // A part takes all variants of a family, loses a product and a third part appears.
    let form = opened(&a, EDIT_SET, &id).await;
    assert_eq!(form.revision, Some(1));
    let edit = posted(
        &form,
        &[
            ("percent", "15"),
            ("part_1_add_products", "stone"),
            ("part_1_remove_products", "knife"),
            ("part_3_add_families", "sheaths"),
        ],
    );
    saved(invoke(&a, EDIT_SET, Some(&id), Some(1), edit.clone()).await);
    let parts = ["1:stone", "2:sharp", "3:sheath-l", "3:sheath-s"];
    assert_eq!(stored(&pool).await[0].1, parts);
    assert!(matches!(
        invoke(&a, EDIT_SET, Some(&id), Some(1), edit).await,
        InvokeOutcome::Conflict { current_revision: 2 }
    ));

    // A part left without products is dropped, and the parts after it move up.
    let form = opened(&a, EDIT_SET, &id).await;
    let emptied = posted(&form, &[("part_1_remove_products", "stone"), ("active", "false")]);
    saved(invoke(&a, EDIT_SET, Some(&id), Some(2), emptied).await);
    assert_eq!(stored(&pool).await[0].1, ["1:sharp", "2:sheath-l", "2:sheath-s"]);
    let listed = table(a.panel(query(SETS, None, None)).await.unwrap()).rows;
    assert_eq!(listed[0].cells[1].value, "off");

    drop(a);
    drop(svc);
    drop_database(&shared, &database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_set_form_names_the_field_that_is_wrong_and_saves_nothing() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let svc = service(&pool).await;
    let a = admin(&svc, &pool, None);
    let decls = vec![decl("knife", 40_000), decl("sharp", 10_000)];
    svc.upsert_products("feed".into(), decls).await.unwrap();
    id_of(&pool, "feed", "knife").await;

    type Case<'a> = (&'a [(&'a str, &'a str)], &'a [&'a str]);
    let cases: [Case; 7] = [
        (&[("part_2_add_products", "")], &["part_2_add_products"]),
        (&[("part_2_add_products", "knife")], &["part_1_add_products"]),
        (&[("part_2_add_products", "nothing")], &["part_2_add_products"]),
        (&[("part_2_add_families", "nothing")], &["part_2_add_families"]),
        (&[("percent", "51"), ("name_en", "")], &["name_en", "percent"]),
        (
            &[("starts_at", "tomorrow"), ("percent", "x")],
            &["percent", "starts_at"],
        ),
        (
            &[("starts_at", "2027-02-01 00:00"), ("ends_at", "2027-01-01 00:00")],
            &["ends_at"],
        ),
    ];
    for (over, fields) in cases {
        let outcome = invoke(&a, NEW_SET, None, None, filled(over)).await;
        assert_eq!(refused(outcome), fields, "{over:?}");
    }
    assert!(stored(&pool).await.is_empty());

    drop(a);
    drop(svc);
    drop_database(&shared, &database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_setting_is_shown_with_its_values_and_changed_from_the_revision_shown() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let svc = service(&pool).await;
    let a = admin(&svc, &pool, None);

    let shown = || async {
        let rows = table(a.panel(query(SET_SETTING, None, None)).await.unwrap()).rows;
        assert_eq!(rows.len(), 4);
        let examples: Vec<&str> = rows.iter().map(|r| r.cells[3].value.as_str()).collect();
        assert_eq!(examples, ["360.00", "400.00", "410.00", "440.00"]);
        let current = rows.iter().filter(|r| r.cells[1].value == "current");
        current.filter_map(|r| r.item.clone()).collect::<Vec<_>>()
    };
    assert_eq!(shown().await, ["both"]);

    for (revision, choice) in (0..).zip(CHOICES.iter().rev()) {
        let form = opened(&a, CHANGE_SETTING, choice.word).await;
        assert_eq!(form.revision, Some(revision));
        let input = posted(&form, &[]);
        saved(invoke(&a, CHANGE_SETTING, Some(choice.word), Some(revision), input.clone()).await);
        assert_eq!(shown().await, [choice.word]);
        // The form that was sent is now stale.
        assert!(matches!(
            invoke(&a, CHANGE_SETTING, Some(choice.word), Some(revision), input).await,
            InvokeOutcome::Conflict { current_revision } if current_revision == revision + 1
        ));
    }

    drop(a);
    drop(svc);
    drop_database(&shared, &database, pool).await;
}
