use std::collections::BTreeMap;

use sqlx::PgPool;
use storeapi::{AxisValue, ProductDecl, ProductGroup};
use testdb::test_pool;

use super::*;
use crate::admin::tests::{admin, call, prepare_call, query, table};
use crate::delivery::tests::forget;
use crate::order_delivery::tests::{request, shop, PRICE, UNIT};
use crate::order_tests::user;
use crate::promo_codes::tests::{add, settings};
use crate::tests::{decl, drop_database, id_of, own_database, service, unique, DB_LOCK};

/// A form as a fresh New form posts it.
fn filled(code: &str, over: &[(&str, &str)]) -> BTreeMap<String, String> {
    let mut input: BTreeMap<String, String> = values(&code_form(None));
    input.insert(FIELD_CODE.into(), code.into());
    input.insert("percent".into(), "10".into());
    input.insert("active".into(), "true".into());
    for (key, value) in over {
        input.insert(key.to_string(), value.to_string());
    }
    input
}

fn values(form: &FormSpec) -> BTreeMap<String, String> {
    assert_eq!(controlplane::form_spec_errors(form), Vec::<String>::new());
    let filled = form
        .fields
        .iter()
        .filter_map(|f| Some((f.key.clone(), f.default.clone()?)));
    filled.collect()
}

async fn create(a: &StoreAdmin, input: BTreeMap<String, String>) -> InvokeOutcome {
    let mut req = call(NEW_PROMO, None, &[]);
    req.input = input;
    a.invoke(req).await.unwrap()
}

async fn save(a: &StoreAdmin, code: &str, revision: u64, input: BTreeMap<String, String>) -> InvokeOutcome {
    let mut req = call(EDIT_PROMO, Some(code), &[]);
    req.input = input;
    req.expected_revision = Some(revision);
    a.invoke(req).await.unwrap()
}

async fn opened(a: &StoreAdmin, code: &str) -> FormSpec {
    match a.prepare(prepare_call(EDIT_PROMO, code)).await.unwrap() {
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

async fn listed(a: &StoreAdmin, search: Option<&str>, cursor: Option<String>) -> DataTable {
    let mut q = query(PROMO, search, None);
    q.cursor = cursor;
    table(a.panel(q).await.unwrap())
}

async fn row(a: &StoreAdmin, code: &str) -> Row {
    let found = listed(a, Some(code), None)
        .await
        .rows
        .into_iter()
        .find(|r| r.item.as_deref() == Some(code));
    found.unwrap_or_else(|| panic!("{code} is not listed"))
}

fn cells(row: &Row) -> Vec<String> {
    let all = |c: &Cell| {
        let mut parts = vec![c.value.clone()];
        parts.extend(c.more.iter().map(|m| m.value.clone()));
        parts.join(" | ")
    };
    row.cells.iter().map(all).collect()
}

async fn named(pool: &PgPool, code: &str) -> Vec<String> {
    sqlx::query_scalar("SELECT product_id FROM store.promo_code_products WHERE code = $1 ORDER BY product_id")
        .bind(code)
        .fetch_all(pool)
        .await
        .unwrap()
}

fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}

#[test]
fn a_time_is_typed_in_utc_to_the_minute_or_second() {
    assert_eq!(utc_time("2027-01-31 23:00").as_deref(), Some("2027-01-31T23:00:00Z"));
    assert_eq!(utc_time("2027-01-31T23:00:30").as_deref(), Some("2027-01-31T23:00:30Z"));
    for bad in [
        "2027-01-31",
        "2027-02-30 10:00",
        "2027-01-31 24:00",
        "2027-01-31 23:00+01",
        "żółć-01-31 23:00",
    ] {
        assert_eq!(utc_time(bad), None, "{bad}");
    }
    assert_eq!(shown_time("2027-01-31 23:00:00"), "2027-01-31 23:00");
    assert_eq!(shown_time("2027-01-31 23:00:30"), "2027-01-31 23:00:30");
    assert_eq!(uses_text(3, Some(10)), "3 of 10");
    assert_eq!(uses_text(USES_COUNTED, None), "100,000+");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_code_is_added_listed_and_edited_with_the_revision_the_form_showed() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let svc = service(&pool).await;
    let a = admin(&svc, &pool, None);
    let input = filled(
        "spring-10",
        &[
            ("starts_at", "2020-01-01 00:00"),
            ("ends_at", "2099-12-31 23:00"),
            ("max_uses", "5"),
            ("once_per_account", "true"),
            ("smallest_sum", "1900"),
        ],
    );
    saved(create(&a, input).await);

    let shown = cells(&row(&a, "SPRING-10").await);
    assert_eq!(
        &shown[..7],
        [
            "SPRING-10",
            "on",
            "10%",
            "from 2020-01-01 00:00 | until 2099-12-31 23:00",
            "0 of 5 | once per account",
            "19.00 PLN",
            "all products",
        ]
    );

    let form = opened(&a, "SPRING-10").await;
    assert_eq!(form.revision, Some(1));
    assert!(
        form.fields.iter().all(|f| f.key != FIELD_CODE),
        "a code is never renamed"
    );
    let mut again = values(&form);
    assert_eq!(again["starts_at"], "2020-01-01 00:00");
    again.insert("active".into(), "false".into());
    saved(save(&a, "SPRING-10", 1, again.clone()).await);
    assert_eq!(cells(&row(&a, "SPRING-10").await)[1], "off");
    assert_eq!(
        values(&opened(&a, "SPRING-10").await),
        again,
        "an edit keeps every other setting"
    );

    again.insert("percent".into(), "20".into());
    let outcome = save(&a, "SPRING-10", 1, again).await;
    assert_eq!(outcome, InvokeOutcome::Conflict { current_revision: 2 });
    assert_eq!(cells(&row(&a, "SPRING-10").await)[2], "10%");
    drop_database(&shared, &database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_form_names_its_fields_and_stores_nothing() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let svc = service(&pool).await;
    let a = admin(&svc, &pool, None);
    add(&svc, "TAKEN", &settings(10)).await;

    let bad = filled(
        "a b",
        &[
            ("percent", "95"),
            ("starts_at", "tomorrow"),
            ("max_uses", "many"),
            ("smallest_sum", "0"),
            ("currency", "zl"),
        ],
    );
    let want = ["code", "currency", "max_uses", "percent", "smallest_sum", "starts_at"];
    assert_eq!(refused(create(&a, bad).await), want);

    let dropped = filled("LISTED", &[(FIELD_ADD_PRODUCTS, "chair")]);
    assert_eq!(refused(create(&a, dropped).await), [FIELD_APPLIES]);
    let empty = filled("NONE", &[(FIELD_APPLIES, NAMED_PRODUCTS)]);
    assert_eq!(refused(create(&a, empty).await), [FIELD_ADD_PRODUCTS]);
    let window = filled(
        "WINDOW",
        &[("starts_at", "2027-02-01 00:00"), ("ends_at", "2027-01-01 00:00")],
    );
    assert_eq!(refused(create(&a, window).await), ["ends_at"]);
    assert_eq!(refused(create(&a, filled("taken", &[])).await), [FIELD_CODE]);

    let codes: Vec<String> = sqlx::query_scalar("SELECT code FROM store.promo_codes")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(codes, ["TAKEN"]);
    drop_database(&shared, &database, pool).await;
}

fn variant(external_ref: &str, family: Option<&str>) -> ProductDecl {
    ProductDecl {
        group: family.map(|reference| ProductGroup {
            reference: reference.into(),
            name: "Chairs".into(),
        }),
        axes: family
            .iter()
            .map(|_| AxisValue {
                axis: "size".into(),
                axis_label: Default::default(),
                value: external_ref.into(),
                value_label: Default::default(),
            })
            .collect(),
        ..decl(external_ref, 1_000)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn named_products_are_added_by_word_or_family_and_removed_as_product_ids() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let svc = service(&pool).await;
    let a = admin(&svc, &pool, None);
    let feed = |source: &str, decls| svc.upsert_products(source.into(), decls);
    let chairs = vec![
        variant("a", Some("chairs")),
        variant("b", Some("chairs")),
        variant("late", None),
        variant("lamp", None),
    ];
    feed("feed", chairs).await.unwrap();
    feed("other", vec![variant("lamp", None)]).await.unwrap();
    let (first, second) = (id_of(&pool, "feed", "a").await, id_of(&pool, "feed", "b").await);
    let lamp = id_of(&pool, "feed", "lamp").await;

    for (field, word) in [
        (FIELD_ADD_PRODUCTS, "nothing"),
        (FIELD_ADD_PRODUCTS, "lamp"),
        (FIELD_ADD_FAMILIES, "stools"),
    ] {
        let input = filled("NAMED", &[(FIELD_APPLIES, NAMED_PRODUCTS), (field, word)]);
        assert_eq!(refused(create(&a, input).await), [field], "{word}");
    }

    // A textarea posts CR LF.
    let input = filled(
        "NAMED",
        &[(FIELD_APPLIES, NAMED_PRODUCTS), (FIELD_ADD_FAMILIES, "chairs\r\n")],
    );
    saved(create(&a, input).await);
    assert_eq!(named(&pool, "NAMED").await, sorted(vec![first.clone(), second.clone()]));
    feed("feed", vec![variant("late", Some("chairs"))]).await.unwrap();

    let form = opened(&a, "NAMED").await;
    let note = form.note.clone().unwrap();
    assert!(note.ends_with("Named products (2): a, b."), "{note}");
    let mut input = values(&form);
    input.insert(FIELD_ADD_PRODUCTS.into(), lamp.clone());
    input.insert(FIELD_REMOVE_PRODUCTS.into(), "a".into());
    saved(save(&a, "NAMED", 1, input).await);
    assert_eq!(named(&pool, "NAMED").await, sorted(vec![second.clone(), lamp.clone()]));
    assert_eq!(cells(&row(&a, "NAMED").await)[6], "2 products");

    let mut input = values(&opened(&a, "NAMED").await);
    input.insert(FIELD_REMOVE_PRODUCTS.into(), "a".into());
    assert_eq!(
        refused(save(&a, "NAMED", 2, input.clone()).await),
        [FIELD_REMOVE_PRODUCTS]
    );
    input.remove(FIELD_REMOVE_PRODUCTS);
    input.insert(FIELD_APPLIES.into(), ALL_PRODUCTS.into());
    saved(save(&a, "NAMED", 2, input).await);
    assert_eq!(named(&pool, "NAMED").await, Vec::<String>::new());
    assert_eq!(cells(&row(&a, "NAMED").await)[6], ALL_PRODUCTS);
    drop_database(&shared, &database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removal_that_could_mean_something_else_is_refused_and_removes_nothing() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let svc = service(&pool).await;
    let a = admin(&svc, &pool, None);
    let feed = |source: &str, decls| svc.upsert_products(source.into(), decls);
    feed("feed", vec![variant("lamp", None), variant("mug", None)])
        .await
        .unwrap();
    feed("other", vec![variant("lamp", None)]).await.unwrap();
    let ours = id_of(&pool, "feed", "lamp").await;
    let theirs = id_of(&pool, "other", "lamp").await;
    let mug = id_of(&pool, "feed", "mug").await;
    let all = sorted(vec![ours.clone(), theirs.clone(), mug.clone()]);
    let typed = format!("{ours}\r\n{theirs}\r\nmug");
    let input = filled(
        "TWINS",
        &[(FIELD_APPLIES, NAMED_PRODUCTS), (FIELD_ADD_PRODUCTS, &typed)],
    );
    saved(create(&a, input).await);

    let form = opened(&a, "TWINS").await;
    let note = form.note.clone().unwrap();
    for id in [&ours, &theirs] {
        assert!(note.contains(&format!("lamp (id {id})")), "{note}");
    }
    assert!(!note.contains(&mug), "{note}");

    let mut input = values(&form);
    input.insert(FIELD_REMOVE_PRODUCTS.into(), "lamp".into());
    let InvokeOutcome::FieldErrors(errors) = save(&a, "TWINS", 1, input.clone()).await else {
        panic!("a reference of two products must be refused");
    };
    let problem = &errors[FIELD_REMOVE_PRODUCTS];
    assert!(problem.contains(&ours) && problem.contains(&theirs), "{problem}");

    input.insert(FIELD_REMOVE_PRODUCTS.into(), "mug".into());
    input.insert(FIELD_APPLIES.into(), ALL_PRODUCTS.into());
    assert_eq!(refused(save(&a, "TWINS", 1, input.clone()).await), [FIELD_APPLIES]);
    assert_eq!(named(&pool, "TWINS").await, all);

    input.insert(FIELD_REMOVE_PRODUCTS.into(), theirs);
    input.insert(FIELD_APPLIES.into(), NAMED_PRODUCTS.into());
    saved(save(&a, "TWINS", 1, input).await);
    assert_eq!(named(&pool, "TWINS").await, sorted(vec![ours, mug]));
    drop_database(&shared, &database, pool).await;
}

/// The portal hides a banner over an empty table, so before the first code the warning is the panel's own text.
#[tokio::test(flavor = "multi_thread")]
async fn the_warning_is_on_the_page_before_the_first_code() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let svc = service(&pool).await;
    let a = admin(&svc, &pool, None);

    let body = a.panel(query(PROMO, None, None)).await.unwrap();
    let Primitive::Empty { detail, .. } = body.primitive else {
        panic!("expected an empty panel, got {body:?}");
    };
    assert_eq!(detail, PROMO_NOTE);
    let new = promo_actions().into_iter().find(|x| x.id == NEW_PROMO).unwrap();
    assert!(new.when_empty, "the button stays on the empty page");

    drop(a);
    drop(svc);
    drop_database(&shared, &database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_list_says_each_state_and_is_paged_by_code() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let svc = service(&pool).await;
    let a = admin(&svc, &pool, None);
    let ended = crate::promo_codes::CodeSettings {
        ends_at: Some("2020-01-01T00:00:00Z".into()),
        ..settings(10)
    };
    let later = crate::promo_codes::CodeSettings {
        starts_at: Some("2099-01-01T00:00:00Z".into()),
        ..settings(10)
    };
    add(&svc, "A-ENDED", &ended).await;
    add(&svc, "B-LATER", &later).await;
    for n in 0..PAGE_SIZE {
        add(&svc, &format!("CODE-{n:02}"), &settings(10)).await;
    }
    assert_eq!(cells(&row(&a, "A-ENDED").await)[1], "ended");
    assert_eq!(cells(&row(&a, "B-LATER").await)[1], "not started");

    let first = listed(&a, None, None).await;
    assert_eq!(first.rows.len(), PAGE_SIZE);
    assert_eq!(first.page.total, Some(PAGE_SIZE as u64 + 2));
    let second = listed(&a, None, first.page.next_cursor).await;
    let rest: Vec<_> = second.rows.iter().filter_map(|r| r.item.clone()).collect();
    assert_eq!(rest, ["CODE-23", "CODE-24"]);
    assert_eq!(second.page.next_cursor, None);
    drop_database(&shared, &database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_with_a_code_shows_it_in_the_queue_and_uses_it_up() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let a = admin(s.svc(), &pool, None);
    let code = unique("Q-").to_ascii_uppercase();
    let once = crate::promo_codes::CodeSettings {
        max_uses: Some(1),
        ..settings(10)
    };
    add(s.svc(), &code, &once).await;
    let off = UNIT / 10;
    let mut r = request(&s.product, 2, Some(&s.courier), Some(2 * (UNIT - off) + PRICE));
    r.code = Some(code.clone());
    let order = s.svc().checkout(user(), r).await.unwrap();
    let currency = &order.currency;

    let q = query("orders.queue", order.number.as_deref(), Some("pending"));
    let Primitive::WorkQueue(queue) = a.panel(q).await.unwrap().primitive else {
        panic!("expected a queue");
    };
    let at = queue.columns.iter().position(|c| c.key == "total").unwrap();
    let total = &queue.items[0].cells[at];
    let more: Vec<&str> = total.more.iter().map(|c| c.value.as_str()).collect();
    let reference = &order.lines[0].external_ref;
    assert_eq!(
        more,
        [
            format!("lines {}", money(2 * (UNIT - off), currency)),
            format!("list {}", money(2 * UNIT, currency)),
            format!("{code} -10%: {} off", money(2 * off, currency)),
            format!(
                "2 × {reference}: {} -> {}",
                money(UNIT, currency),
                money(UNIT - off, currency)
            ),
        ]
    );

    let listed = row(&a, &code).await;
    assert_eq!(cells(&listed)[1], "used up");
    assert_eq!(cells(&listed)[4], "1 of 1");
    forget(&pool).await;
}
