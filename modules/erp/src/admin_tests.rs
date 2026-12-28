use std::collections::BTreeMap;

use opsapi::Status;
use sealing::Kek;
use sqlx::PgPool;
use testdb::test_pool;

use super::*;
use crate::adapter::ErpAdapter;
use crate::odoo::double::OdooDouble;
use crate::secrets::load_secret;
use crate::tests::odoo::SECRETS_SERIAL;
use crate::tests::sync::SYNC_SERIAL;
use crate::tests::{kit, uuid, ATTENTION_SERIAL};

const KEK: &str = "AwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwM=";

fn setup(kind: ProviderKind, kek: Option<&str>) -> Arc<OnceLock<Setup>> {
    setup_with(kind, kek, None)
}

fn setup_with(kind: ProviderKind, kek: Option<&str>, odoo: Option<Arc<OdooErp>>) -> Arc<OnceLock<Setup>> {
    let cell = Arc::new(OnceLock::new());
    let _ = cell.set(Setup {
        kind,
        url: Some("http://127.0.0.1:8069/".into()),
        database: Some("shop".into()),
        allowlist: Some("127.0.0.1".into()),
        anonymize: true,
        kek: kek.map(|k| Kek::parse(SECRETS_KEK_ENV, k).unwrap()),
        odoo,
    });
    cell
}

fn call(action: &str, item: Option<&str>, input: &[(&str, &str)]) -> InvokeCall {
    InvokeCall {
        module: MODULE.into(),
        action: action.into(),
        entity: None,
        input: input.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        expected_revision: None,
        reason: None,
        operator: "tester".into(),
        item: item.map(String::from),
        items: Vec::new(),
        request_id: Some("r1".into()),
    }
}

fn query(contribution: &str) -> PanelQuery {
    PanelQuery {
        module: MODULE.into(),
        contribution: contribution.into(),
        entity: None,
        search: None,
        cursor: None,
        before: None,
        queue_state: None,
        range: None,
        params: BTreeMap::new(),
        refs: Vec::new(),
    }
}

async fn rows(a: &ErpAdmin, contribution: &str) -> Vec<Row> {
    match a.panel(query(contribution)).await.unwrap().primitive {
        Primitive::DataTable(t) => t.rows,
        Primitive::Empty { .. } => Vec::new(),
        other => panic!("expected a data table, got {other:?}"),
    }
}

fn find<'a>(rows: &'a [Row], first: &str) -> Option<&'a Row> {
    rows.iter().find(|r| r.cells[0].value == first)
}

async fn forget_key(pool: &PgPool) {
    sqlx::query("DELETE FROM erp.secrets WHERE name = $1")
        .bind(ODOO_API_KEY)
        .execute(pool)
        .await
        .unwrap();
}

async fn fake_product_row(pool: &PgPool, reference: &str) -> Option<(String, i64, bool, i64)> {
    sqlx::query_as("SELECT title, price, active, level FROM erp.fake_products WHERE external_ref = $1")
        .bind(reference)
        .fetch_optional(pool)
        .await
        .unwrap()
}

fn product_input(reference: &str, title: &str) -> Vec<(&'static str, String)> {
    vec![
        (FIELD_REFERENCE, reference.to_string()),
        (FIELD_TITLE, title.to_string()),
        (FIELD_PRICE, "4999".to_string()),
        (FIELD_CURRENCY, "PLN".to_string()),
        (FIELD_ACTIVE, "true".to_string()),
        (FIELD_LEVEL, "3".to_string()),
    ]
}

fn pairs<'a>(v: &'a [(&'static str, String)]) -> Vec<(&'static str, &'a str)> {
    v.iter().map(|(k, s)| (*k, s.as_str())).collect()
}

#[test]
fn every_write_needs_more_than_viewer() {
    let m = manifest();
    assert!(!m.actions.is_empty());
    for a in &m.actions {
        assert!(a.min_role > Role::Viewer, "{} is open to viewers", a.id);
        let want = if a.id == SET_KEY { Role::Admin } else { Role::Operator };
        assert_eq!(a.min_role, want, "{}", a.id);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn set_key_seals_the_key_and_never_reads_it_back() {
    let Some(pool) = test_pool().await else { return };
    let _g = SECRETS_SERIAL.lock().await;
    let k = kit(&pool).await;
    forget_key(&pool).await;
    let a = ErpAdmin::new(k.svc.clone(), setup(ProviderKind::Odoo, Some(KEK)));
    let secret = format!("odoo-key-{}", uuid());

    let out = a.invoke(call(SET_KEY, None, &[(FIELD_KEY, "  ")])).await.unwrap();
    assert!(matches!(out, InvokeOutcome::FieldErrors(_)), "{out:?}");

    let out = a.invoke(call(SET_KEY, None, &[(FIELD_KEY, &secret)])).await.unwrap();
    let InvokeOutcome::Ok { message, reveal, .. } = &out else {
        panic!("expected ok, got {out:?}");
    };
    assert!(reveal.is_none());
    assert!(
        message.contains("set") && message.contains("once it starts"),
        "{message}"
    );
    assert!(!format!("{out:?}").contains(&secret));

    let kek = Kek::parse(SECRETS_KEK_ENV, KEK).unwrap();
    assert_eq!(
        load_secret(&pool, &kek, ODOO_API_KEY).await.unwrap(),
        Some(secret.clone())
    );
    let sealed: Vec<u8> = sqlx::query_scalar("SELECT sealed FROM erp.secrets WHERE name = $1")
        .bind(ODOO_API_KEY)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!sealed.windows(secret.len()).any(|w| w == secret.as_bytes()));

    for panel in [CONNECTION, API_KEY] {
        let body = a.panel(query(panel)).await.unwrap();
        assert!(!format!("{body:?}").contains(&secret), "{panel} shows the key");
    }
    assert_eq!(a.panel(query(API_KEY)).await.unwrap().tag.as_deref(), Some("set"));

    let out = a.invoke(call(SET_KEY, None, &[(FIELD_KEY, "second")])).await.unwrap();
    assert!(format!("{out:?}").contains("replaced"), "{out:?}");

    let no_kek = ErpAdmin::new(k.svc.clone(), setup(ProviderKind::Odoo, None));
    let e = no_kek
        .invoke(call(SET_KEY, None, &[(FIELD_KEY, "third")]))
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::Unavailable);
    assert!(e.msg.contains(SECRETS_KEK_ENV), "{}", e.msg);
    assert_eq!(
        load_secret(&pool, &kek, ODOO_API_KEY).await.unwrap().as_deref(),
        Some("second")
    );
    forget_key(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn set_key_reloads_the_running_adapter() {
    let Some(pool) = test_pool().await else { return };
    let _g = SECRETS_SERIAL.lock().await;
    let k = kit(&pool).await;
    forget_key(&pool).await;
    let double = OdooDouble::start().await;
    let odoo = Arc::new(double.odoo());
    let a = ErpAdmin::new(
        k.svc.clone(),
        setup_with(ProviderKind::Odoo, Some(KEK), Some(odoo.clone())),
    );
    let fresh = format!("odoo-key-{}", uuid());

    let out = a.invoke(call(SET_KEY, None, &[(FIELD_KEY, &fresh)])).await.unwrap();
    assert!(format!("{out:?}").contains("uses it now"), "{out:?}");
    let _ = odoo.find_sales_order("order-1").await;

    let sent: Vec<Option<String>> = double
        .seen()
        .into_iter()
        .map(|r| r.headers.get("authorization").cloned())
        .collect();
    assert!(!sent.is_empty(), "the adapter called the double");
    for auth in sent {
        assert_eq!(auth, Some(format!("bearer {fresh}")));
    }
    forget_key(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn set_odoo_key_seals_what_load_secret_opens() {
    let Some(pool) = test_pool().await else { return };
    let _g = SECRETS_SERIAL.lock().await;
    let _ = kit(&pool).await;
    forget_key(&pool).await;
    let secret = format!("odoo-key-{}", uuid());

    let e = crate::set_odoo_key(&pool, None, &secret).await.unwrap_err();
    assert!(format!("{e:#}").contains(SECRETS_KEK_ENV), "{e:#}");
    let e = crate::set_odoo_key(&pool, Some(KEK.into()), " \n").await.unwrap_err();
    assert!(format!("{e:#}").contains("empty"), "{e:#}");
    assert_eq!(
        load_secret(&pool, &Kek::parse(SECRETS_KEK_ENV, KEK).unwrap(), ODOO_API_KEY)
            .await
            .unwrap(),
        None
    );

    crate::set_odoo_key(&pool, Some(KEK.into()), &secret).await.unwrap();
    let kek = Kek::parse(SECRETS_KEK_ENV, KEK).unwrap();
    assert_eq!(load_secret(&pool, &kek, ODOO_API_KEY).await.unwrap(), Some(secret));
    forget_key(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn fake_controls_change_the_fake_tables() {
    let Some(pool) = test_pool().await else { return };
    let _g = SYNC_SERIAL.lock().await;
    sqlx::query("DELETE FROM erp.fake_products WHERE external_ref LIKE 'ADM-%' OR external_ref LIKE 'ODO-%'")
        .execute(&pool)
        .await
        .unwrap();
    let k = kit(&pool).await;
    let a = ErpAdmin::new(k.svc.clone(), setup(ProviderKind::Fake, None));
    let reference = format!("ADM-{}", uuid());

    let input = product_input(&reference, "Pan");
    let out = a.invoke(call(ADD_PRODUCT, None, &pairs(&input))).await.unwrap();
    assert!(matches!(out, InvokeOutcome::Ok { .. }), "{out:?}");
    assert_eq!(
        fake_product_row(&pool, &reference).await,
        Some(("Pan".into(), 4999, true, 3))
    );
    let out = a.invoke(call(ADD_PRODUCT, None, &pairs(&input))).await.unwrap();
    assert!(matches!(out, InvokeOutcome::FieldErrors(_)), "{out:?}");

    a.invoke(call(SET_LEVEL, Some(&reference), &[(FIELD_LEVEL, "7")]))
        .await
        .unwrap();
    assert_eq!(fake_product_row(&pool, &reference).await.unwrap().3, 7);
    let out = a
        .invoke(call(SET_LEVEL, Some(&reference), &[(FIELD_LEVEL, "-1")]))
        .await
        .unwrap();
    assert!(matches!(out, InvokeOutcome::FieldErrors(_)), "{out:?}");

    let mut edit = product_input(&reference, "Big pan");
    edit.retain(|(key, _)| *key != FIELD_REFERENCE);
    edit.push((FIELD_ACTIVE, "false".into()));
    edit.retain(|(key, v)| *key != FIELD_ACTIVE || v == "false");
    a.invoke(call(EDIT_PRODUCT, Some(&reference), &pairs(&edit)))
        .await
        .unwrap();
    assert_eq!(
        fake_product_row(&pool, &reference).await,
        Some(("Big pan".into(), 4999, false, 3))
    );

    let prep = PrepareCall {
        module: MODULE.into(),
        action: EDIT_PRODUCT.into(),
        entity: None,
        item: Some(reference.clone()),
        items: Vec::new(),
        operator: "tester".into(),
    };
    let Then::Form(f) = a.prepare(prep).await.unwrap() else {
        panic!("edit product prepares a form");
    };
    let title = f.fields.iter().find(|f| f.key == FIELD_TITLE).unwrap();
    assert_eq!(title.default.as_deref(), Some("Big pan"));

    let listed = rows(&a, FAKE_PRODUCTS).await;
    let row = find(&listed, &reference).expect("the fake product is listed");
    assert_eq!(row.item.as_deref(), Some(reference.as_str()));
    assert!(row.actions.contains(&SET_LEVEL.to_string()));

    let order = uuid();
    sqlx::query(
        "INSERT INTO erp.fake_sales_orders (reference, customer, address, currency, lines, state) \
         VALUES ($1, 'c', '{}'::jsonb, 'PLN', '[]'::jsonb, 'sale')",
    )
    .bind(&order)
    .execute(&pool)
    .await
    .unwrap();
    let listed = rows(&a, FAKE_ORDERS).await;
    let row = listed
        .iter()
        .find(|r| r.cells[1].value == order)
        .expect("the sales order is listed");
    assert_eq!(row.actions, vec![COMPLETE_PICKING.to_string()]);
    a.invoke(call(COMPLETE_PICKING, Some(&order), &[(FIELD_TRACKING, "DPD-1")]))
        .await
        .unwrap();
    let picking: (bool, String) =
        sqlx::query_as("SELECT picking_done, tracking FROM erp.fake_sales_orders WHERE reference = $1")
            .bind(&order)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(picking, (true, "DPD-1".into()));
    let e = a
        .invoke(call(COMPLETE_PICKING, Some(&uuid()), &[(FIELD_TRACKING, "DPD-2")]))
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::Conflict);

    a.invoke(call(REMOVE_PRODUCT, Some(&reference), &[])).await.unwrap();
    assert_eq!(fake_product_row(&pool, &reference).await, None);
    sqlx::query("DELETE FROM erp.fake_sales_orders WHERE reference = $1")
        .bind(&order)
        .execute(&pool)
        .await
        .unwrap();
}

fn list_values<'a>(reference: &'a str, rows: &'a str) -> [(&'a str, &'a str); 4] {
    [
        (FIELD_REFERENCE, reference),
        (FIELD_NAME, "Gastro"),
        (FIELD_CURRENCY, "PLN"),
        (FIELD_ROWS, rows),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn a_price_list_is_added_edited_and_removed_in_the_fake_erp() {
    let Some(pool) = test_pool().await else { return };
    let _g = SYNC_SERIAL.lock().await;
    let k = kit(&pool).await;
    let a = ErpAdmin::new(k.svc.clone(), setup(ProviderKind::Fake, None));
    let fake = FakeErp::new(pool.clone());
    sqlx::query("DELETE FROM erp.fake_price_lists WHERE reference LIKE 'ADM-%'")
        .execute(&pool)
        .await
        .unwrap();
    let reference = format!("ADM-{}", uuid());
    let held = async || fake.held_price_lists(Some(&reference)).await.unwrap();
    let refused = async |values: &[(&str, &str)], field: &str| {
        let out = a.invoke(call(ADD_PRICE_LIST, None, values)).await.unwrap();
        match out {
            InvokeOutcome::FieldErrors(e) => e.get(field).cloned().unwrap_or_else(|| panic!("{field}: {e:?}")),
            other => panic!("{field}: {other:?}"),
        }
    };

    for (rows, says) in [
        ("PAN 24 1 900\nPAN 24 one 900", "Line 2: the least quantity"),
        ("PAN 900", "Line 1: needs"),
        ("PAN 0 900", "Line 1: the least quantity must be at least 1"),
        ("PAN 1 -5", "Line 1: price must be"),
    ] {
        let why = refused(&list_values(&reference, rows), FIELD_ROWS).await;
        assert!(why.starts_with(says), "{rows:?}: {why}");
    }
    refused(&list_values("", ""), FIELD_REFERENCE).await;
    let mut wrong = list_values(&reference, "");
    wrong[2].1 = "zl";
    refused(&wrong, FIELD_CURRENCY).await;
    wrong[1].1 = " ";
    refused(&wrong, FIELD_NAME).await;
    assert!(held().await.is_empty());

    let values = list_values(&reference, "PAN 24  1 900\n\n PAN 24 5 800 ");
    let out = a.invoke(call(ADD_PRICE_LIST, None, &values)).await.unwrap();
    assert!(matches!(out, InvokeOutcome::Ok { .. }), "{out:?}");
    let rows_of = |l: &PriceListDecl| -> Vec<_> {
        let row = |r: &storeapi::PriceRowDecl| (r.external_ref.clone(), r.least_quantity, r.price);
        l.rows.iter().map(row).collect()
    };
    let list = held().await.remove(0);
    assert_eq!(rows_of(&list), [("PAN 24".into(), 1, 900), ("PAN 24".into(), 5, 800)]);
    assert!(fake.price_lists().await.unwrap().unwrap().contains(&list));
    refused(&values, FIELD_REFERENCE).await;

    let listed = rows(&a, FAKE_PRICE_LISTS).await;
    assert_eq!(find(&listed, &reference).unwrap().cells[3].value, "2");

    let prep = PrepareCall {
        module: MODULE.into(),
        action: EDIT_PRICE_LIST.into(),
        entity: None,
        item: Some(reference.clone()),
        items: Vec::new(),
        operator: "tester".into(),
    };
    let Then::Form(f) = a.prepare(prep).await.unwrap() else {
        panic!("edit price list prepares a form");
    };
    let shown = f.fields.iter().find(|f| f.key == FIELD_ROWS).unwrap();
    assert_eq!(shown.default.as_deref(), Some("PAN 24 1 900\nPAN 24 5 800"));

    let values = list_values(&reference, "PAN 24 5 700");
    a.invoke(call(EDIT_PRICE_LIST, Some(&reference), &values[1..]))
        .await
        .unwrap();
    assert_eq!(rows_of(&held().await[0]), [("PAN 24".into(), 5, 700)]);

    a.invoke(call(REMOVE_PRICE_LIST, Some(&reference), &[])).await.unwrap();
    assert!(held().await.is_empty());
    for action in [EDIT_PRICE_LIST, REMOVE_PRICE_LIST] {
        let e = a
            .invoke(call(action, Some(&reference), &values[1..]))
            .await
            .unwrap_err();
        assert_eq!(e.status, Status::NotFound, "{action}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn fake_controls_are_refused_when_the_provider_is_odoo() {
    let Some(pool) = test_pool().await else { return };
    let _g = SYNC_SERIAL.lock().await;
    let k = kit(&pool).await;
    let a = ErpAdmin::new(k.svc.clone(), setup(ProviderKind::Odoo, None));
    let reference = format!("ODO-{}", uuid());
    let input = product_input(&reference, "Pan");
    let calls = [
        call(ADD_PRODUCT, None, &pairs(&input)),
        call(EDIT_PRODUCT, Some(&reference), &pairs(&input)),
        call(SET_LEVEL, Some(&reference), &[(FIELD_LEVEL, "1")]),
        call(REMOVE_PRODUCT, Some(&reference), &[]),
        call(COMPLETE_PICKING, Some(&reference), &[(FIELD_TRACKING, "T")]),
        call(ADD_PRICE_LIST, None, &list_values(&reference, "")),
        call(EDIT_PRICE_LIST, Some(&reference), &list_values(&reference, "")),
        call(REMOVE_PRICE_LIST, Some(&reference), &[]),
    ];
    for c in calls {
        let action = c.action.clone();
        let e = a.invoke(c).await.unwrap_err();
        assert_eq!(e.status, Status::Conflict, "{action}");
    }
    assert_eq!(fake_product_row(&pool, &reference).await, None);
    for panel in [FAKE_PRODUCTS, FAKE_PRICE_LISTS, FAKE_ORDERS] {
        assert!(matches!(
            a.panel(query(panel)).await.unwrap().primitive,
            Primitive::Empty { .. }
        ));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_show_skipped_products_attention_rows_and_jobs() {
    let Some(pool) = test_pool().await else { return };
    let _g = SYNC_SERIAL.lock().await;
    let _a = ATTENTION_SERIAL.lock().await;
    let k = kit(&pool).await;
    let a = ErpAdmin::new(k.svc.clone(), setup(ProviderKind::Fake, None));
    let skipped = format!("BAD-{}", uuid());
    sqlx::query(
        "INSERT INTO erp.skipped_products (source, external_ref, reason) VALUES ('admin-test', $1, 'negative price')",
    )
    .bind(&skipped)
    .execute(&pool)
    .await
    .unwrap();
    let order = uuid();
    sqlx::query(
        "INSERT INTO erp.order_jobs (order_id, state, attempts, last_error) VALUES ($1, 'attention', 2, 'boom')",
    )
    .bind(&order)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO erp.attention (order_id, reason) VALUES ($1, 'refund_after_shipped'), ($1, 'address_purged')",
    )
    .bind(&order)
    .execute(&pool)
    .await
    .unwrap();

    let listed = rows(&a, SKIPPED).await;
    let row = find(&listed, &skipped).expect("the skipped product is listed");
    assert_eq!(row.cells[1].value, "negative price");

    let listed = rows(&a, ATTENTION).await;
    let mut reasons: Vec<_> = listed
        .iter()
        .filter(|r| r.cells[0].value == order)
        .map(|r| r.cells[1].value.clone())
        .collect();
    reasons.sort();
    assert_eq!(
        reasons,
        vec!["address_purged".to_string(), "refund_after_shipped".to_string()]
    );

    let listed = rows(&a, JOBS).await;
    let row = find(&listed, &order).expect("the attention job is listed");
    assert_eq!(row.cells[1].value, "attention");
    assert_eq!(row.cells[3].value, "boom");

    assert!(matches!(
        a.panel(query(SYNC)).await.unwrap().primitive,
        Primitive::PropertyList(_)
    ));

    sqlx::query("DELETE FROM erp.attention WHERE order_id = $1")
        .bind(&order)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM erp.order_jobs WHERE order_id = $1")
        .bind(&order)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM erp.skipped_products WHERE source = 'admin-test' AND external_ref = $1")
        .bind(&skipped)
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn the_demo_button_adds_its_families_once_and_leaves_an_operators_product_alone() {
    let Some(pool) = test_pool().await else { return };
    let _g = SYNC_SERIAL.lock().await;
    // The demo catalogue under references of this run, so one loaded by hand stays untouched.
    let tag = format!("T-{}-", uuid());
    let mut demo = crate::demo::catalogue();
    for p in &mut demo {
        p.external_ref.insert_str(0, &tag);
        p.id = p.external_ref.clone();
        if let Some(group) = &mut p.details.group {
            group.reference.insert_str(0, &tag);
        }
    }
    let refs: Vec<String> = demo.iter().map(|p| p.external_ref.clone()).collect();
    let k = kit(&pool).await;
    let mut a = ErpAdmin::new(k.svc.clone(), setup(ProviderKind::Fake, None));
    a.demo = demo.clone();
    for l in &mut a.demo_price_lists {
        l.reference.insert_str(0, &tag);
    }
    let demo_lists = a.demo_price_lists.clone();
    let by_hand = &refs[0];
    let input = product_input(by_hand, "Mine");
    a.invoke(call(ADD_PRODUCT, None, &pairs(&input))).await.unwrap();

    for _ in 0..2 {
        let out = a.invoke(call(LOAD_DEMO, None, &[])).await.unwrap();
        assert!(matches!(out, InvokeOutcome::Ok { .. }), "{out:?}");
    }
    let held = || async {
        let listed = FakeErp::new(pool.clone()).list_products().await.unwrap();
        listed
            .into_iter()
            .filter(|p| refs.contains(&p.external_ref))
            .collect::<Vec<_>>()
    };
    let loaded = held().await;
    assert_eq!(loaded.len(), demo.len());
    for p in &loaded {
        if &p.external_ref == by_hand {
            assert_eq!((p.title.as_str(), p.price), ("Mine", Some(4999)));
            assert_eq!(p.details, ErpDetails::default(), "no family is attached to it");
        } else {
            assert_eq!(Some(p), demo.iter().find(|d| d.external_ref == p.external_ref));
        }
    }

    let fake = FakeErp::new(pool.clone());
    for l in &demo_lists {
        assert_eq!(
            fake.held_price_lists(Some(&l.reference)).await.unwrap().first(),
            Some(l)
        );
        assert!(fake.remove_price_list(&l.reference).await.unwrap());
    }

    k.sync().await;
    assert_eq!(k.sent_group(&refs[1]), Some(format!("{tag}KOVAN-CHEF-210")));

    let mut edit = product_input(&refs[1], "New title");
    edit.retain(|(key, _)| *key != FIELD_REFERENCE && *key != FIELD_DESCRIPTION);
    edit.push((FIELD_DESCRIPTION, demo[1].description.clone()));
    a.invoke(call(EDIT_PRODUCT, Some(&refs[1]), &pairs(&edit)))
        .await
        .unwrap();
    let edited = held().await.into_iter().find(|p| p.external_ref == refs[1]).unwrap();
    assert!(edited.details.texts.title.is_empty(), "no old title beside the new one");
    assert_eq!(edited.details.texts.description, demo[1].details.texts.description);
    assert_eq!(edited.details.group, demo[1].details.group);

    a.invoke(call(REMOVE_PRODUCT, Some(&refs[1]), &[])).await.unwrap();
    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM erp.fake_product_details WHERE external_ref = $1")
        .bind(&refs[1])
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(kept, 0, "a removed product leaves no details behind");

    for reference in &refs {
        FakeErp::new(pool.clone()).remove_product(reference).await.unwrap();
    }
}

#[test]
fn an_empty_fake_erp_offers_both_ways_to_get_products() {
    let shown: Vec<String> = super::fake_controls::fake_actions()
        .into_iter()
        .filter(|a| a.when_empty)
        .map(|a| a.id)
        .collect();
    assert_eq!(shown, [ADD_PRODUCT, LOAD_DEMO]);
}

#[tokio::test]
async fn the_notes_are_listed_apart_from_the_skipped_products() {
    let Some(pool) = test_pool().await else { return };
    let _g = SYNC_SERIAL.lock().await;
    let k = kit(&pool).await;
    let a = ErpAdmin::new(k.svc.clone(), setup(ProviderKind::Fake, None));
    let noted = format!("NOTE-{}", uuid());
    sqlx::query("INSERT INTO erp.product_notes (source, external_ref, note) VALUES ('admin-test', $1, 'cut')")
        .bind(&noted)
        .execute(&pool)
        .await
        .unwrap();

    let listed = rows(&a, NOTES).await;
    assert_eq!(find(&listed, &noted).expect("the note is listed").cells[1].value, "cut");
    assert!(find(&rows(&a, SKIPPED).await, &noted).is_none());

    sqlx::query("DELETE FROM erp.product_notes WHERE source = 'admin-test' AND external_ref = $1")
        .bind(&noted)
        .execute(&pool)
        .await
        .unwrap();
}

/// `due`, `generation`, `last_error`, whether a pass ever finished and whether the claim is free, of
/// one moment: a claimed pass still shows the error of the one before it.
type SyncStateRow = (bool, i32, Option<String>, bool, bool);

async fn sync_state(pool: &PgPool) -> SyncStateRow {
    sqlx::query_as(
        "SELECT due, generation, last_error, last_finished_at IS NOT NULL, lease_until <= now() \
           FROM erp.sync_state WHERE source = 'erp'",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn free_sync(pool: &PgPool) {
    sqlx::query("UPDATE erp.sync_state SET lease_until = to_timestamp(0), due = false WHERE source = 'erp'")
        .execute(pool)
        .await
        .unwrap();
}

async fn counter(a: &ErpAdmin) -> i64 {
    match a.panel(query(NAV_ATTENTION)).await.unwrap().primitive {
        Primitive::Cell(c) => c.value.parse().unwrap(),
        Primitive::Empty { .. } => 0,
        other => panic!("expected a counter cell, got {other:?}"),
    }
}

#[test]
fn sync_now_is_an_operator_tool_of_the_sync_panel_and_the_nav_entry_counts_attention() {
    let m = manifest();
    let a = m
        .actions
        .iter()
        .find(|a| a.id == SYNC_NOW)
        .expect("sync now is declared");
    assert_eq!(a.min_role, Role::Operator);
    assert!(matches!(&a.point, ActionPoint::PanelTool(c) if c == SYNC));
    assert!(matches!(a.then, Then::Invoke));
    assert_eq!(m.entries[0].counter.as_deref(), Some(NAV_ATTENTION));
    let c = m
        .contributions
        .iter()
        .find(|c| c.id == NAV_ATTENTION)
        .expect("the counter is a contribution");
    assert!(matches!(c.point, Point::NavCounter));
}

/// Frees the sync claim when the test ends, a panic included, so a test that fails while a pass
/// holds the claim does not hold it for `SYNC_LEASE` against the other sync tests.
struct FreeSyncOnDrop(PgPool);

impl Drop for FreeSyncOnDrop {
    fn drop(&mut self) {
        let pool = self.0.clone();
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async {
                let _ = sqlx::query(
                    "UPDATE erp.sync_state SET lease_until = to_timestamp(0), due = false WHERE source = 'erp'",
                )
                .execute(&pool)
                .await;
            })
        });
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sync_now_marks_the_sync_due_and_answers_at_once_and_the_worker_runs_the_pass() {
    let Some(pool) = test_pool().await else { return };
    let _g = SYNC_SERIAL.lock().await;
    let k = kit(&pool).await;
    free_sync(&pool).await;
    let _free = FreeSyncOnDrop(pool.clone());
    let (gated, entered, release) = k.gated_service();
    let a = ErpAdmin::new(gated.clone(), setup(ProviderKind::Fake, None));
    let (_, before, ..) = sync_state(&pool).await;

    let out = tokio::time::timeout(std::time::Duration::from_secs(2), a.invoke(call(SYNC_NOW, None, &[])))
        .await
        .expect("Sync now answers without waiting on the pass's ERP calls")
        .unwrap();
    match &out {
        InvokeOutcome::Ok { message, .. } => assert!(message.starts_with("Sync requested"), "{message}"),
        other => panic!("expected a requested outcome, got {other:?}"),
    }
    let (due, generation, ..) = sync_state(&pool).await;
    assert!(due, "the request marks the sync due");
    assert_eq!(generation, before, "the request runs no pass itself");

    let (stop, stopped) = tokio::sync::watch::channel(false);
    let worker = crate::sync::spawn_sync_worker(gated, stopped);
    tokio::time::timeout(std::time::Duration::from_secs(30), entered.notified())
        .await
        .expect("the worker's tick starts the pass");
    release.add_permits(1);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let (due, generation, error, finished, free) = sync_state(&pool).await;
        if generation == before + 1 && finished && free {
            assert!(!due, "the pass consumed the due mark");
            assert_eq!(error, None);
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the worker's pass ends and releases the claim"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    stop.send(true).unwrap();
    worker.await.unwrap();
    let (_, generation, ..) = sync_state(&pool).await;
    assert_eq!(generation, before + 1, "exactly one pass ran");
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_now_is_refused_before_migrate_resolves_the_setup() {
    let Some(pool) = test_pool().await else { return };
    let _g = SYNC_SERIAL.lock().await;
    let k = kit(&pool).await;
    free_sync(&pool).await;
    let a = ErpAdmin::new(k.svc.clone(), Arc::new(OnceLock::new()));
    let (_, before, ..) = sync_state(&pool).await;

    let e = a.invoke(call(SYNC_NOW, None, &[])).await.unwrap_err();
    assert_eq!(e.status, Status::Unavailable);
    let (due, generation, ..) = sync_state(&pool).await;
    assert!(!due, "a refused request marks nothing due");
    assert_eq!(generation, before);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_nav_counter_counts_the_open_attention_rows() {
    let Some(pool) = test_pool().await else { return };
    let _g = ATTENTION_SERIAL.lock().await;
    let k = kit(&pool).await;
    let a = ErpAdmin::new(k.svc.clone(), setup(ProviderKind::Fake, None));
    let open = || async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM erp.attention WHERE cleared_at IS NULL")
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let before = counter(&a).await;
    assert_eq!(before, open().await);

    let order = uuid();
    let cleared = uuid();
    sqlx::query("INSERT INTO erp.order_jobs (order_id, state) VALUES ($1, 'attention'), ($2, 'attention')")
        .bind(&order)
        .bind(&cleared)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO erp.attention (order_id, reason, cleared_at) VALUES \
         ($1, 'refund_after_shipped', NULL), ($1, 'address_purged', NULL)",
    )
    .bind(&order)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO erp.attention (order_id, reason, cleared_at) VALUES ($1, 'address_purged', now())")
        .bind(&cleared)
        .execute(&pool)
        .await
        .unwrap();

    assert_eq!(counter(&a).await, before + 2, "a cleared row is not counted");
    assert_eq!(counter(&a).await, open().await);

    let orders = vec![order, cleared];
    sqlx::query("DELETE FROM erp.attention WHERE order_id = ANY($1)")
        .bind(&orders)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM erp.order_jobs WHERE order_id = ANY($1)")
        .bind(&orders)
        .execute(&pool)
        .await
        .unwrap();
}
