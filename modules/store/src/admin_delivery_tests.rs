use sqlx::PgPool;
use testdb::test_pool;

use super::*;
use crate::delivery::tests::{forget, listed, settings, CURRENCY};
use crate::tests::{service, unique, DB_LOCK};

fn admin(svc: &Arc<Service>, pool: &PgPool) -> StoreAdmin {
    StoreAdmin::new(
        svc.clone(),
        Arc::new(FakeProvider::unkeyed(pool.clone(), "")),
        Arc::new(StripeProvider::new()),
        None,
    )
}

fn call(item: Option<&str>, revision: Option<u64>, input: &BTreeMap<String, String>) -> InvokeCall {
    InvokeCall {
        module: MODULE.into(),
        action: if item.is_some() { EDIT_DELIVERY } else { NEW_DELIVERY }.into(),
        entity: None,
        input: input.clone(),
        expected_revision: revision,
        reason: None,
        operator: "mira".into(),
        item: item.map(Into::into),
        items: Vec::new(),
        request_id: None,
    }
}

async fn opened(a: &StoreAdmin, key: &str) -> Result<FormSpec, Error> {
    let then = a
        .prepare(PrepareCall {
            module: MODULE.into(),
            action: EDIT_DELIVERY.into(),
            entity: None,
            item: Some(key.into()),
            items: Vec::new(),
            operator: "mira".into(),
        })
        .await?;
    match then {
        Then::Form(form) => {
            assert_eq!(controlplane::form_spec_errors(&form), Vec::<String>::new());
            Ok(form)
        }
        other => panic!("expected a form, got {other:?}"),
    }
}

fn values(form: &FormSpec) -> BTreeMap<String, String> {
    let filled = form
        .fields
        .iter()
        .filter_map(|f| Some((f.key.clone(), f.default.clone()?)));
    filled.collect()
}

async fn row(a: &StoreAdmin, key: &str) -> Row {
    let query = PanelQuery {
        module: MODULE.into(),
        contribution: DELIVERY.into(),
        entity: None,
        search: None,
        cursor: None,
        before: None,
        queue_state: None,
        range: None,
        params: BTreeMap::new(),
        refs: Vec::new(),
    };
    let Primitive::DataTable(table) = a.panel(query).await.unwrap().primitive else {
        panic!("expected a data table");
    };
    let found = table.rows.into_iter().find(|r| r.item.as_deref() == Some(key));
    found.unwrap_or_else(|| panic!("{key} is not in the table"))
}

fn errors(outcome: InvokeOutcome) -> Vec<String> {
    match outcome {
        InvokeOutcome::FieldErrors(e) => e.into_keys().collect(),
        other => panic!("expected field errors, got {other:?}"),
    }
}

fn input(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

#[test]
fn only_an_operator_changes_the_methods_and_a_new_one_is_off() {
    for a in delivery_actions() {
        assert_eq!(a.min_role, Role::Operator, "{}", a.id);
        assert!(a.implemented, "{}", a.id);
    }
    let form = method_form(None);
    assert_eq!(controlplane::form_spec_errors(&form), Vec::<String>::new());
    assert_eq!(
        values(&form),
        input(&[("active", "false"), ("currency", "PLN"), ("kind", "courier")])
    );
}

#[tokio::test]
async fn an_operator_chooses_the_kind_of_a_new_method_and_cannot_change_it() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    forget(&pool).await;
    let a = admin(&svc, &pool);
    let form = method_form(None);
    let kind = form.fields.iter().find(|f| f.key == FIELD_KIND).unwrap();
    assert_eq!(kind.kind, FieldKind::Enum(vec!["courier".into(), "locker".into()]));
    assert!(kind.help.as_deref().unwrap().contains(LOCKER_WARNING));

    let key = unique("t-");
    let mut new = input(&[
        ("key", &key),
        ("name_pl", "Paczkomat"),
        ("name_en", "Parcel locker"),
        ("price", "0"),
        ("currency", CURRENCY),
        ("estimated_days", "1"),
        ("active", "true"),
    ]);
    for bad in [None, Some(""), Some("drone")] {
        bad.map(|word| new.insert("kind".into(), word.into()));
        let out = a.invoke(call(None, None, &new)).await.unwrap();
        assert_eq!(errors(out), ["kind"], "{bad:?}");
    }
    new.insert("kind".into(), "locker".into());
    a.invoke(call(None, None, &new)).await.unwrap();
    assert_eq!(row(&a, &key).await.cells[1].value, "locker");

    let form = opened(&a, &key).await.unwrap();
    assert!(form.fields.iter().all(|f| f.key != FIELD_KIND));
    assert!(form.note.as_deref().unwrap().contains(LOCKER_WARNING));
    let mut edited = values(&form);
    edited.insert("kind".into(), "courier".into());
    let out = a.invoke(call(Some(&key), form.revision, &edited)).await.unwrap();
    assert!(!matches!(out, InvokeOutcome::FieldErrors(_)), "{out:?}");
    assert_eq!(row(&a, &key).await.cells[1].value, "locker", "after an edit");

    sqlx::query("UPDATE store.delivery_method_kinds SET kind = 'drone' WHERE method_key = $1")
        .bind(&key)
        .execute(&pool)
        .await
        .unwrap();
    let unknown = row(&a, &key).await.cells[1].clone();
    assert_eq!((unknown.value.as_str(), unknown.tone), ("drone", Some(Tone::Warn)));
    let note = opened(&a, &key).await.unwrap().note.unwrap();
    assert!(note.contains("does not know the kind"), "{note}");
    forget(&pool).await;
}

#[tokio::test]
async fn an_operator_adds_a_method_and_edits_it_from_what_the_form_shows() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    forget(&pool).await;
    let a = admin(&svc, &pool);
    let key = unique("t-");
    let mut new = input(&[
        ("key", &format!(" {key} ")),
        ("kind", "courier"),
        ("name_pl", " Kurier "),
        ("name_en", "Courier"),
        ("price", "1900"),
        ("currency", CURRENCY),
        ("free_from", ""),
        ("estimated_days", "1"),
        ("erp_ref", " "),
    ]);
    let out = a.invoke(call(None, None, &new)).await.unwrap();
    assert_eq!(out, done(format!("Delivery method {key} saved: 19.00 {CURRENCY}, off")));
    assert!(listed(&svc).await.is_empty(), "a new method starts switched off");
    let r = row(&a, &key).await;
    assert_eq!(r.actions, [EDIT_DELIVERY]);
    assert_eq!(
        (r.cells[2].value.as_str(), r.cells[6].value.as_str(), r.cells[6].tone),
        ("off", "none", Some(Tone::Warn)),
        "a priced method without an ERP product stands out"
    );
    assert_eq!(r.cells[7].more[0].value, "mira", "who wrote it");
    let again = a.invoke(call(None, None, &new)).await.unwrap();
    assert_eq!(errors(again), ["key"], "the key is taken");

    let form = opened(&a, &key).await.unwrap();
    assert_eq!(form.revision, Some(1));
    let mut edited = values(&form);
    assert!(!edited.contains_key("key"), "the key never changes");
    edited.insert("active".into(), "true".into());
    let out = a.invoke(call(Some(&key), form.revision, &edited)).await.unwrap();
    let InvokeOutcome::FieldErrors(refused) = out else {
        panic!("a priced method was switched on without an ERP product: {out:?}");
    };
    assert_eq!(
        refused,
        input(&[(
            "erp_ref",
            "a method with a price needs an ERP product before it is switched on"
        )])
    );
    for (k, v) in [("free_from", "20000"), ("erp_ref", "DELIVERY"), ("active", "true")] {
        edited.insert(k.into(), v.into());
    }
    let out = a.invoke(call(Some(&key), form.revision, &edited)).await.unwrap();
    assert_eq!(out, done(format!("Delivery method {key} saved: 19.00 {CURRENCY}, on")));
    let shown = listed(&svc).await;
    assert_eq!(
        (shown[0].names.pl.as_deref(), shown[0].price, shown[0].free_from),
        (Some("Kurier"), 1_900, Some(20_000))
    );
    let form = opened(&a, &key).await.unwrap();
    assert_eq!((form.revision, values(&form)), (Some(2), edited.clone()));

    let late = a.invoke(call(Some(&key), Some(1), &edited)).await.unwrap();
    assert_eq!(late, InvokeOutcome::Conflict { current_revision: 2 });
    new.insert("key".into(), "Not A Key".into());
    assert_eq!(errors(a.invoke(call(None, None, &new)).await.unwrap()), ["key"]);
    forget(&pool).await;
}

#[tokio::test]
async fn an_operator_sets_changes_and_takes_away_the_vat_rate() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    forget(&pool).await;
    let a = admin(&svc, &pool);
    let key = unique("t-");
    let mut new = input(&[
        ("key", &key),
        ("kind", "locker"),
        ("name_pl", "Paczkomat"),
        ("name_en", "Parcel locker"),
        ("price", "1900"),
        ("currency", CURRENCY),
        ("estimated_days", "1"),
    ]);
    for bad in ["23 %", "-1", "10001"] {
        new.insert("vat_rate_bp".into(), bad.into());
        assert_eq!(
            errors(a.invoke(call(None, None, &new)).await.unwrap()),
            ["vat_rate_bp"],
            "{bad}"
        );
    }
    new.insert("vat_rate_bp".into(), "2300".into());
    a.invoke(call(None, None, &new)).await.unwrap();
    let mut kept = "2300";
    for (revision, rate, shown) in [
        (1, "805", Some("VAT 8.05 %")),
        (2, "0", Some("VAT 0.00 %")),
        (3, "", None),
    ] {
        let form = opened(&a, &key).await.unwrap();
        let mut edited = values(&form);
        assert_eq!(edited["vat_rate_bp"], kept);
        edited.insert("vat_rate_bp".into(), rate.into());
        let late = a.invoke(call(Some(&key), Some(revision + 1), &edited)).await.unwrap();
        assert_eq!(
            late,
            InvokeOutcome::Conflict {
                current_revision: revision
            }
        );
        assert_eq!(values(&opened(&a, &key).await.unwrap())["vat_rate_bp"], kept);
        a.invoke(call(Some(&key), form.revision, &edited)).await.unwrap();
        let price = row(&a, &key).await.cells[3].clone();
        assert_eq!(price.value, format!("19.00 {CURRENCY}"));
        assert_eq!(price.more.first().map(|c| c.value.as_str()), shown);
        kept = rate;
    }
    assert!(!values(&opened(&a, &key).await.unwrap()).contains_key("vat_rate_bp"));
    forget(&pool).await;
}

#[tokio::test]
async fn a_form_with_bad_values_names_each_field_and_writes_nothing() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    forget(&pool).await;
    let a = admin(&svc, &pool);
    let key = unique("t-");
    svc.save_delivery_method(&key, None, &settings(100), "tester")
        .await
        .unwrap();
    let bad = input(&[
        ("name_pl", ""),
        ("name_en", "a\0b"),
        ("price", "19.00"),
        ("currency", "zł"),
        ("free_from", "0"),
        ("active", "maybe"),
    ]);
    let all = [
        "active",
        "currency",
        "estimated_days",
        "free_from",
        "name_en",
        "name_pl",
        "price",
    ];
    let edit = a.invoke(call(Some(&key), Some(1), &bad)).await.unwrap();
    assert_eq!(errors(edit), all);
    let mut with_key = all.to_vec();
    with_key.splice(4..4, ["key", "kind"]);
    assert_eq!(errors(a.invoke(call(None, None, &bad)).await.unwrap()), with_key);
    assert_eq!(listed(&svc).await[0].price, 100, "nothing was written");

    let good = values(&opened(&a, &key).await.unwrap());
    let e = a.invoke(call(Some(&key), None, &good)).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid, "an edit names the revision it was opened at");
    for (item, status) in [("Not A Key", Status::Invalid), ("t-nobody", Status::NotFound)] {
        assert_eq!(opened(&a, item).await.unwrap_err().status, status, "{item}");
        let e = a.invoke(call(Some(item), Some(1), &good)).await.unwrap_err();
        assert_eq!(e.status, status, "{item}");
    }
    forget(&pool).await;
}
