use sqlx::PgPool;
use testdb::test_pool;

use super::*;
use crate::extra_offers::tests::{category_id, in_named_category, offered, put, settings};
use crate::tests::{decl, drop_database, id_of, own_database, service};

fn admin(svc: &Arc<Service>, pool: &PgPool) -> StoreAdmin {
    StoreAdmin::new(
        svc.clone(),
        Arc::new(FakeProvider::unkeyed(pool.clone(), "")),
        Arc::new(StripeProvider::new()),
        None,
    )
}

type Input = BTreeMap<String, String>;

async fn send(a: &StoreAdmin, item: Option<&str>, revision: Option<u64>, input: &Input) -> InvokeOutcome {
    a.invoke(InvokeCall {
        module: MODULE.into(),
        action: if item.is_some() { EDIT_EXTRA } else { NEW_EXTRA }.into(),
        entity: None,
        input: input.clone(),
        expected_revision: revision,
        reason: None,
        operator: "mira".into(),
        item: item.map(Into::into),
        items: Vec::new(),
        request_id: None,
    })
    .await
    .unwrap()
}

async fn opened(a: &StoreAdmin, key: &str) -> FormSpec {
    let call = PrepareCall {
        module: MODULE.into(),
        action: EDIT_EXTRA.into(),
        entity: None,
        item: Some(key.into()),
        items: Vec::new(),
        operator: "mira".into(),
    };
    match a.prepare(call).await.unwrap() {
        Then::Form(form) => {
            assert_eq!(controlplane::form_spec_errors(&form), Vec::<String>::new());
            form
        }
        other => panic!("expected a form, got {other:?}"),
    }
}

fn values(form: &FormSpec) -> Input {
    let filled = form
        .fields
        .iter()
        .filter_map(|f| Some((f.key.clone(), f.default.clone()?)));
    filled.collect()
}

fn with(input: &Input, changes: &[(&str, &str)]) -> Input {
    let mut input = input.clone();
    for (key, value) in changes {
        input.insert(key.to_string(), value.to_string());
    }
    input
}

fn errors(outcome: InvokeOutcome) -> Vec<String> {
    match outcome {
        InvokeOutcome::FieldErrors(errors) => errors.into_keys().collect(),
        other => panic!("expected field errors, got {other:?}"),
    }
}

fn saved(outcome: InvokeOutcome) {
    assert!(matches!(outcome, InvokeOutcome::Ok { .. }), "{outcome:?}");
}

async fn page(a: &StoreAdmin) -> PanelBody {
    a.extras().await.unwrap()
}

/// The cells of the only row, each as its value.
async fn row(a: &StoreAdmin) -> Vec<String> {
    match page(a).await.primitive {
        Primitive::DataTable(t) => {
            assert_eq!(t.rows.len(), 1);
            t.rows[0].cells.iter().map(|c| c.value.clone()).collect()
        }
        other => panic!("expected a table, got {other:?}"),
    }
}

fn wrap() -> Input {
    let entered = [
        ("key", "wrap"),
        ("name_pl", "Pakowanie"),
        ("name_en", "Gift wrap"),
        ("text_pl", "W papier"),
        ("text_en", "In paper"),
        ("price", "1900"),
        ("vat_rate_bp", "2300"),
        ("currency", "PLN"),
        ("erp_ref", "WRAP"),
        ("applies_to", EVERY_PRODUCT),
    ];
    entered.map(|(k, v)| (k.to_string(), v.to_string())).into()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_forms_switch_an_extra_on_and_off_and_warn_of_older_processes() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let svc = service(&pool).await;
    let a = admin(&svc, &pool);
    match page(&a).await.primitive {
        Primitive::Empty { detail, .. } => assert!(detail.contains(SWITCH_WARNING), "{detail}"),
        other => panic!("expected an empty page, got {other:?}"),
    }
    svc.upsert_own_products(vec![decl("board", 100)]).await.unwrap();
    let product = id_of(&pool, storeapi::SOURCE_OWN, "board").await;
    saved(send(&a, None, None, &wrap()).await);
    assert_eq!(errors(send(&a, None, None, &wrap()).await), ["key"], "the key is taken");
    assert!(page(&a).await.banner.unwrap().text.contains(SWITCH_WARNING));
    assert!(offered(&svc, &product).await.is_empty(), "off until it is switched on");
    assert_eq!(
        row(&a).await[..7],
        [
            "PL Pakowanie",
            "off",
            "19.00 PLN",
            "—",
            "every product",
            "as usual",
            "WRAP"
        ]
    );

    let form = opened(&a, "wrap").await;
    let switch = form.fields.iter().find(|f| f.key == "active").unwrap();
    assert!(!switch.readonly && switch.help.as_ref().unwrap().contains(SWITCH_WARNING));
    let on = with(&values(&form), &[("active", "true")]);
    saved(send(&a, Some("wrap"), Some(1), &on).await);
    assert_eq!(row(&a).await[1], "on");
    assert_eq!(offered(&svc, &product).await.len(), 1);
    let off = with(&on, &[("active", "false")]);
    saved(send(&a, Some("wrap"), Some(2), &off).await);
    assert_eq!(row(&a).await[1], "off");
    assert!(offered(&svc, &product).await.is_empty());
    let new_and_on = with(&wrap(), &[("key", "ribbon"), ("active", "true")]);
    saved(send(&a, None, None, &new_and_on).await);
    assert_eq!(offered(&svc, &product).await.len(), 1, "a new one can be on at once");

    svc.upsert_products("erp".into(), vec![decl("knife", 100)])
        .await
        .unwrap();
    let mut nameless = with(&values(&form), &[("price", "0")]);
    nameless.remove("erp_ref");
    assert_eq!(errors(send(&a, Some("wrap"), Some(3), &nameless).await), ["erp_ref"]);
    drop_database(&shared, &database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_save_says_which_product_on_sale_it_hides() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let svc = service(&pool).await;
    let a = admin(&svc, &pool);
    let mut sold = vec![decl("WRAP", 100), decl("COURIER", 100), decl("OLD", 100)];
    sold[2].offer.active = false;
    svc.upsert_products("erp".into(), sold).await.unwrap();
    let said = |outcome| match outcome {
        InvokeOutcome::Ok { message, .. } => message,
        other => panic!("expected a save, got {other:?}"),
    };
    let first = said(send(&a, None, None, &wrap()).await);
    assert!(first.contains("(WRAP) as goods until now"), "{first}");
    let again = said(send(&a, Some("wrap"), Some(1), &wrap()).await);
    assert!(!again.contains("goods"), "it was hidden before: {again}");
    let off_sale = said(send(&a, Some("wrap"), Some(2), &with(&wrap(), &[("erp_ref", "OLD")])).await);
    assert!(!off_sale.contains("goods"), "{off_sale}");

    let courier = with(
        &wrap(),
        &[
            ("key", "courier"),
            ("kind", "courier"),
            ("estimated_days", "1"),
            ("erp_ref", "COURIER"),
        ],
    );
    let call = |item: Option<&str>, revision, input| InvokeCall {
        module: MODULE.into(),
        action: if item.is_some() {
            "edit-delivery-method"
        } else {
            "new-delivery-method"
        }
        .into(),
        entity: None,
        input,
        expected_revision: revision,
        reason: None,
        operator: "mira".into(),
        item: item.map(Into::into),
        items: Vec::new(),
        request_id: None,
    };
    let method = said(a.invoke(call(None, None, courier.clone())).await.unwrap());
    assert!(method.contains("(COURIER) as goods until now"), "{method}");
    let wraps = with(&courier, &[("erp_ref", "WRAP")]);
    let method = said(a.invoke(call(Some("courier"), Some(1), wraps)).await.unwrap());
    assert!(method.contains("(WRAP) as goods until now"), "{method}");
    drop_database(&shared, &database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_form_names_categories_and_products_and_of_two_operators_the_second_is_told() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let svc = service(&pool).await;
    let a = admin(&svc, &pool);
    // "7" is the reference of the pans and the English name of the axes.
    let products = vec![
        in_named_category(decl("knife", 100), "12", "Noże", "Knives"),
        in_named_category(decl("pan", 100), "7", "Patelnie", "Pans"),
        in_named_category(decl("axe", 100), "9", "Siekiery", "7"),
    ];
    svc.upsert_products("erp".into(), products).await.unwrap();
    let categories = |typed| with(&wrap(), &[("applies_to", NAMED_CATEGORIES), ("categories", typed)]);
    for refused in ["", "Spoons", "7"] {
        let outcome = send(&a, None, None, &categories(refused)).await;
        assert_eq!(errors(outcome), ["categories"], "{refused:?}");
    }
    let pans = category_id(&svc, "7").await;
    saved(send(&a, None, None, &categories(&format!("Noże\r\n{pans}"))).await);
    assert_eq!(row(&a).await[4], "2 categories");

    let form = opened(&a, "wrap").await;
    assert!(form.note.as_ref().unwrap().contains("Categories (2): "));
    let (mine, theirs) = (values(&form), with(&values(&form), &[("price", "2500")]));
    let mut kept: Vec<&str> = mine["categories"].lines().collect();
    kept.sort();
    let mut want = ["12", pans.as_str()];
    want.sort();
    assert_eq!(kept, want, "a reference that means one category, else the id");
    saved(send(&a, Some("wrap"), Some(1), &theirs).await);
    let late = send(&a, Some("wrap"), Some(1), &mine).await;
    assert!(
        matches!(late, InvokeOutcome::Conflict { current_revision: 2 }),
        "{late:?}"
    );
    let now = row(&a).await;
    assert_eq!((now[2].as_str(), now[4].as_str()), ("25.00 PLN", "2 categories"));

    let now = values(&opened(&a, "wrap").await);
    for choice in [EVERY_PRODUCT, NAMED_PRODUCTS] {
        let left_over = with(&now, &[("applies_to", choice), ("add_products", "knife")]);
        assert_eq!(
            errors(send(&a, Some("wrap"), Some(2), &left_over).await),
            ["applies_to"]
        );
    }
    let named = [
        ("applies_to", NAMED_PRODUCTS),
        ("categories", ""),
        ("add_products", "knife\npan"),
    ];
    saved(send(&a, Some("wrap"), Some(2), &with(&now, &named)).await);
    assert_eq!(row(&a).await[4], "2 products");
    let less = with(&values(&opened(&a, "wrap").await), &[("remove_products", "pan")]);
    saved(send(&a, Some("wrap"), Some(3), &less).await);
    let form = opened(&a, "wrap").await;
    assert!(form.note.unwrap().ends_with("Products (1): knife."));

    let mut on = settings(100);
    on.active = true;
    put(&svc, "wrap", Some(4), &on).await;
    let knife = id_of(&pool, "erp", "knife").await;
    assert_eq!(offered(&svc, &knife).await.len(), 1);
    assert_eq!(row(&a).await[1], "on");
    drop_database(&shared, &database, pool).await;
}
