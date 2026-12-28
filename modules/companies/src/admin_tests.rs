use std::collections::BTreeMap;

use companiesapi::{MAX_COMPANIES_PER_BUYER, MAX_COMPANY_LINE_BYTES, MAX_COMPANY_NAME_BYTES};
use opsapi::Status;
use testdb::test_pool;

use super::*;
use crate::test_support::{companies, forget, free_number, mine, plant, uuid};

fn entity(id: &str) -> EntityRef {
    EntityRef {
        kind: COMPANY_KIND.into(),
        id: id.into(),
    }
}

fn call(action: &str, company: Option<&str>, input: BTreeMap<String, String>) -> InvokeCall {
    InvokeCall {
        module: MODULE.into(),
        action: action.into(),
        entity: company.map(entity),
        input,
        expected_revision: None,
        reason: None,
        operator: "ola".into(),
        item: None,
        items: Vec::new(),
        request_id: None,
    }
}

fn input(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

fn typed(name: &str, number: &str) -> BTreeMap<String, String> {
    input(&[
        (FIELD_NAME, name),
        (FIELD_TAX_NUMBER, number),
        (FIELD_LINE1, "Prosta 1"),
        (FIELD_LINE2, ""),
        (FIELD_POSTAL_CODE, "00-001"),
        (FIELD_CITY, "Warszawa"),
        (FIELD_COUNTRY, "pl"),
        (FIELD_ACTIVE, "true"),
    ])
}

fn refused_field(outcome: InvokeOutcome) -> String {
    match outcome {
        InvokeOutcome::FieldErrors(errors) => errors.into_keys().collect::<Vec<_>>().join(","),
        other => panic!("expected a field error, got {other:?}"),
    }
}

fn created(outcome: InvokeOutcome) -> String {
    match outcome {
        InvokeOutcome::Ok {
            redirect: Some(Link::Entity(company)),
            ..
        } => company.id,
        other => panic!("expected a new company, got {other:?}"),
    }
}

fn query(contribution: &str, company: Option<&str>, search: Option<&str>) -> PanelQuery {
    PanelQuery {
        module: MODULE.into(),
        contribution: contribution.into(),
        entity: company.map(entity),
        search: search.map(String::from),
        cursor: None,
        before: None,
        queue_state: None,
        range: None,
        params: BTreeMap::new(),
        refs: Vec::new(),
    }
}

fn prepare(action: &str, company: &str, item: Option<&str>) -> PrepareCall {
    PrepareCall {
        module: MODULE.into(),
        action: action.into(),
        entity: Some(entity(company)),
        item: item.map(String::from),
        items: Vec::new(),
        operator: "ola".into(),
    }
}

async fn table_of(admin: &CompaniesAdmin, query: PanelQuery) -> DataTable {
    match admin.panel(query).await.unwrap().primitive {
        Primitive::DataTable(table) => table,
        other => panic!("expected a table, got {other:?}"),
    }
}

/// The edit form as the portal opens it.
async fn edit_form(admin: &CompaniesAdmin, company: &str) -> FormSpec {
    match admin.prepare(prepare(EDIT, company, None)).await.unwrap() {
        Then::Form(form) => {
            assert_eq!(controlplane::form_spec_errors(&form), Vec::<String>::new());
            form
        }
        other => panic!("expected a form, got {other:?}"),
    }
}

/// The edit form submitted with a new name.
fn submit_edit(company: &str, form: &FormSpec, name: &str) -> InvokeCall {
    let mut fields: BTreeMap<String, String> = form
        .fields
        .iter()
        .map(|f| (f.key.clone(), f.default.clone().unwrap_or_default()))
        .collect();
    fields.insert(FIELD_NAME.into(), name.into());
    InvokeCall {
        expected_revision: form.revision,
        ..call(EDIT, Some(company), fields)
    }
}

async fn add(admin: &CompaniesAdmin, company: &str, user: &str) -> Result<InvokeOutcome, Error> {
    admin
        .invoke(call(ADD_BUYER, Some(company), input(&[(FIELD_USER, user)])))
        .await
}

#[test]
fn every_write_needs_an_operator_and_the_page_tells_the_upgrade_order() {
    let manifest = manifest();
    let ids: Vec<&str> = manifest.actions.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(ids, [CREATE, EDIT, ADD_BUYER, REMOVE_BUYER]);
    assert!(manifest.actions.iter().all(|a| a.min_role == Role::Operator));
    assert!(manifest.writes);
    assert!(manifest.contributions.iter().all(|c| c.min_role == Role::Viewer));
    assert!(manifest.pages[0].subtitle.contains(UPGRADE_NOTE));
    let create = company_form(None);
    assert_eq!(create.note.as_deref(), Some(UPGRADE_NOTE));
    for form in [create, buyer_form()] {
        assert_eq!(controlplane::form_spec_errors(&form), Vec::<String>::new());
    }
}

/// The pool cannot connect, so a draft that passed would be an error, not a field error.
#[tokio::test]
async fn each_refused_field_is_named_under_its_input() {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(250))
        .connect_lazy("postgres://gamebackend:gamebackend@127.0.0.1:1/gamebackend?sslmode=disable")
        .unwrap();
    let admin = CompaniesAdmin::new(Arc::new(Service::new(pool)));
    let long_name = "a".repeat(MAX_COMPANY_NAME_BYTES + 1);
    let long_line = "a".repeat(MAX_COMPANY_LINE_BYTES + 1);
    let cases = [
        (FIELD_NAME, " "),
        (FIELD_NAME, long_name.as_str()),
        (FIELD_TAX_NUMBER, "1234567890"),
        (FIELD_LINE1, ""),
        (FIELD_LINE2, long_line.as_str()),
        (FIELD_POSTAL_CODE, ""),
        (FIELD_CITY, "a\u{200b}"),
        (FIELD_COUNTRY, "Poland"),
        (FIELD_ACTIVE, "yes"),
    ];
    for (field, value) in cases {
        let mut fields = typed("Alfa", "5260250274");
        fields.insert(field.into(), value.into());
        let outcome = admin.invoke(call(CREATE, None, fields)).await.unwrap();
        let InvokeOutcome::FieldErrors(errors) = outcome else {
            panic!("expected a field error for {value:?}");
        };
        let (refused, message) = errors.into_iter().next().unwrap();
        assert_eq!(refused, field, "{value:?}");
        let form = company_form(None);
        let label = &form.fields.iter().find(|f| f.key == field).unwrap().label;
        assert!(message.starts_with(&format!("{label} ")), "{field}: {message}");
    }
}

#[tokio::test]
async fn a_made_company_is_listed_shown_and_changed_and_a_taken_number_is_its_fields_error() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    let admin = CompaniesAdmin::new(svc.clone());
    let name = format!("Alfa {}", uuid(&pool).await);
    let number = free_number(&pool).await;
    let id = created(admin.invoke(call(CREATE, None, typed(&name, &number))).await.unwrap());

    let again = admin.invoke(call(CREATE, None, typed("Beta", &number))).await.unwrap();
    assert_eq!(refused_field(again), FIELD_TAX_NUMBER);

    let listed = table_of(&admin, query(LIST, None, Some(&name))).await;
    assert_eq!(listed.rows.len(), 1);
    assert_eq!(listed.rows[0].cells[0].link, Some(company_link(&id)));
    assert_eq!(listed.page.next_cursor, None);
    for contribution in [HEADER, DETAILS] {
        admin.panel(query(contribution, Some(&id), None)).await.unwrap();
    }

    let other = plant(&pool, &svc, "Mid").await;
    let form = edit_form(&admin, &other).await;
    let mut taken = submit_edit(&other, &form, "Mid");
    taken.input.insert(FIELD_TAX_NUMBER.into(), number.clone());
    assert_eq!(refused_field(admin.invoke(taken).await.unwrap()), FIELD_TAX_NUMBER);

    let nobody = uuid(&pool).await;
    for contribution in [HEADER, DETAILS, BUYERS] {
        let missing = admin.panel(query(contribution, Some(&nobody), None)).await;
        assert_eq!(missing.unwrap_err().status, Status::NotFound, "{contribution}");
    }
    forget(&pool, &[&id, &other], &[]).await;
}

#[tokio::test]
async fn two_operators_at_once_neither_overwrite_nor_double() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    let admin = CompaniesAdmin::new(svc.clone());
    let number = free_number(&pool).await;
    let (one, two) = tokio::join!(
        admin.invoke(call(CREATE, None, typed("One", &number))),
        admin.invoke(call(CREATE, None, typed("Two", &number))),
    );
    let (made, refused): (Vec<_>, Vec<_>) = [one.unwrap(), two.unwrap()]
        .into_iter()
        .partition(|o| matches!(o, InvokeOutcome::Ok { .. }));
    assert_eq!((made.len(), refused.len()), (1, 1));
    let id = created(made.into_iter().next().unwrap());

    let form = edit_form(&admin, &id).await;
    let first = admin.invoke(submit_edit(&id, &form, "First")).await.unwrap();
    assert!(matches!(first, InvokeOutcome::Ok { .. }), "{first:?}");
    let second = admin.invoke(submit_edit(&id, &form, "Second")).await.unwrap();
    assert_eq!(second, InvokeOutcome::Conflict { current_revision: 2 });
    assert_eq!(svc.company(&id).await.unwrap().unwrap().found.company.name, "First");

    let ann = uuid(&pool).await;
    let (one, two) = tokio::join!(add(&admin, &id, &ann), add(&admin, &id, &ann));
    let both = [one.unwrap(), two.unwrap()];
    let added = both.iter().filter(|o| matches!(o, InvokeOutcome::Ok { .. })).count();
    let there = both.iter().filter(|o| matches!(o, InvokeOutcome::NoOp { .. })).count();
    assert_eq!((added, there), (1, 1), "{both:?}");
    forget(&pool, &[&id], &[]).await;
}

#[tokio::test]
async fn a_buyer_is_added_and_removed_and_an_unknown_account_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let (svc, accounts) = companies(&pool).await;
    let admin = CompaniesAdmin::new(svc.clone());
    let id = plant(&pool, &svc, "Alfa").await;
    let (ann, ghost) = (uuid(&pool).await, uuid(&pool).await);
    accounts.unknown.lock().unwrap().push(ghost.clone());

    for user in [ghost.as_str(), "ann@example.com", ""] {
        let outcome = add(&admin, &id, user).await.unwrap();
        assert_eq!(refused_field(outcome), FIELD_USER, "{user:?}");
    }
    let nobody = uuid(&pool).await;
    let missing = add(&admin, &nobody, &ann).await.unwrap_err();
    assert_eq!(missing.status, Status::NotFound);

    let added = add(&admin, &id, &format!(" {ann} ")).await.unwrap();
    assert!(matches!(added, InvokeOutcome::Ok { .. }), "{added:?}");
    assert_eq!(mine(&svc, &ann).await, [id.as_str()]);
    let buyers = table_of(&admin, query(BUYERS, Some(&id), None)).await;
    let row = &buyers.rows[0];
    assert_eq!((row.item.as_deref(), &row.entity), (Some(ann.as_str()), &None));
    assert_eq!(row.actions, [REMOVE_BUYER]);

    let confirm = admin.prepare(prepare(REMOVE_BUYER, &id, Some(&ann))).await.unwrap();
    assert!(
        matches!(&confirm, Then::Confirm(c) if c.body.contains(&ann)),
        "{confirm:?}"
    );
    let mut remove = call(REMOVE_BUYER, Some(&id), BTreeMap::new());
    remove.item = Some(ann.clone());
    let removed = admin.invoke(remove.clone()).await.unwrap();
    assert!(matches!(removed, InvokeOutcome::Ok { .. }), "{removed:?}");
    let again = admin.invoke(remove).await.unwrap();
    assert!(matches!(again, InvokeOutcome::NoOp { .. }), "{again:?}");
    assert!(mine(&svc, &ann).await.is_empty());

    *accounts.fails.lock().unwrap() = Some(Status::Unavailable);
    let down = add(&admin, &id, &ann).await.unwrap_err();
    assert_eq!(down.status, Status::Unavailable);
    forget(&pool, &[&id], &[]).await;
}

/// A full account answers on the field, not with the portal's "changed since you opened it".
#[tokio::test]
async fn an_account_that_buys_for_too_many_companies_is_the_fields_error() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    let admin = CompaniesAdmin::new(svc.clone());
    let ann = uuid(&pool).await;
    let mut ids = Vec::new();
    for _ in 0..=MAX_COMPANIES_PER_BUYER {
        ids.push(plant(&pool, &svc, "Alfa").await);
    }
    let (last, full) = ids.split_last().unwrap();
    for id in full {
        assert!(svc.add_buyer(id, &ann).await.unwrap());
    }
    assert_eq!(refused_field(add(&admin, last, &ann).await.unwrap()), FIELD_USER);
    let all: Vec<&str> = ids.iter().map(String::as_str).collect();
    forget(&pool, &all, &[]).await;
}
