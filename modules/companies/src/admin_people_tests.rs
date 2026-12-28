use std::collections::BTreeMap;

use companiesapi::{CompanyRole, OrderLimit, MAX_COMPANIES_PER_BUYER, MAX_PEOPLE_PER_COMPANY, MAX_PERSON_NAME_BYTES};
use controlplane::{decode_money, encode_field, FieldValue};

use super::*;
use crate::admin::people::PEOPLE_NOTE;
use crate::admin::people::{FIELD_LIMIT, FIELD_SEEN};

async fn row_of(admin: &CompaniesAdmin, company: &str, user: &str) -> Row {
    let table = table_of(admin, query(PEOPLE, Some(company), None)).await;
    let account = |row: &&Row| row.cells[1].value == user;
    table.rows.iter().find(account).expect("the person is listed").clone()
}

/// Name, role and limit as the list shows them.
async fn listed(admin: &CompaniesAdmin, company: &str, user: &str) -> (String, String, String) {
    let cells = row_of(admin, company, user).await.cells;
    (cells[0].value.clone(), cells[2].value.clone(), cells[3].value.clone())
}

async fn item_of(admin: &CompaniesAdmin, company: &str, user: &str) -> String {
    row_of(admin, company, user).await.item.unwrap()
}

async fn change_form(admin: &CompaniesAdmin, company: &str, item: &str) -> FormSpec {
    match admin
        .prepare(prepare(CHANGE_PERSON, company, Some(item)))
        .await
        .unwrap()
    {
        Then::Form(form) => {
            assert_eq!(controlplane::form_spec_errors(&form), Vec::<String>::new());
            form
        }
        other => panic!("expected a form, got {other:?}"),
    }
}

/// The form as the portal submits it, with `typed` over what it showed.
fn submit(company: &str, item: &str, form: &FormSpec, typed: &[(&str, &str)]) -> InvokeCall {
    let mut fields: BTreeMap<String, String> = form
        .fields
        .iter()
        .filter_map(|f| Some((f.key.clone(), f.default.clone()?)))
        .collect();
    fields.extend(form.hidden.clone());
    fields.extend(input(typed));
    InvokeCall {
        item: Some(item.to_string()),
        ..call(CHANGE_PERSON, Some(company), fields)
    }
}

async fn change(admin: &CompaniesAdmin, company: &str, user: &str, typed: &[(&str, &str)]) -> InvokeOutcome {
    let item = item_of(admin, company, user).await;
    let form = change_form(admin, company, &item).await;
    admin.invoke(submit(company, &item, &form, typed)).await.unwrap()
}

fn money(amount: &str) -> String {
    let value = FieldValue::Money {
        amount: amount.to_string(),
        currency: "PLN".to_string(),
    };
    encode_field(&FieldKind::Money(vec!["PLN".to_string()]), &value)
}

async fn add_as(admin: &CompaniesAdmin, company: &str, user: &str, role: &str, name: &str) -> InvokeOutcome {
    let fields = input(&[(FIELD_USER, user), (FIELD_ROLE, role), (FIELD_PERSON_NAME, name)]);
    admin.invoke(call(ADD_PERSON, Some(company), fields)).await.unwrap()
}

async fn confirm_of(admin: &CompaniesAdmin, company: &str, item: &str) -> ConfirmSpec {
    match admin
        .prepare(prepare(REMOVE_PERSON, company, Some(item)))
        .await
        .unwrap()
    {
        Then::Confirm(confirm) => confirm,
        other => panic!("expected a confirmation, got {other:?}"),
    }
}

async fn remove(admin: &CompaniesAdmin, company: &str, item: &str) -> Result<InvokeOutcome, Error> {
    let mut call = call(REMOVE_PERSON, Some(company), BTreeMap::new());
    call.item = Some(item.to_string());
    admin.invoke(call).await
}

/// Whether the list and the page of the company mark it as one without a manager.
async fn unmanaged(admin: &CompaniesAdmin, company: &str, name: &str) -> (bool, bool) {
    let marked = |cell: &Cell| cell.value == "No manager" && cell.tone == Some(Tone::Warn);
    let list = table_of(admin, query(LIST, None, Some(name))).await;
    let header = admin.panel(query(HEADER, Some(company), None)).await.unwrap();
    let Primitive::EntityHeader(header) = header.primitive else {
        panic!("expected a header");
    };
    (list.rows[0].cells.iter().any(marked), header.badges.iter().any(marked))
}

fn done_message(outcome: InvokeOutcome) -> String {
    match outcome {
        InvokeOutcome::Ok { message, .. } => message,
        other => panic!("expected it done, got {other:?}"),
    }
}

#[tokio::test]
async fn the_first_manager_is_named_and_an_unknown_account_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let (svc, accounts) = companies(&pool).await;
    let admin = CompaniesAdmin::new(svc.clone());
    let name = format!("Alfa {}", uuid(&pool).await);
    let id = plant(&pool, &svc, &name).await;
    let (ann, bea, ghost) = (uuid(&pool).await, uuid(&pool).await, uuid(&pool).await);
    accounts.unknown.lock().unwrap().push(ghost.clone());
    assert_eq!(unmanaged(&admin, &id, &name).await, (true, true));
    let body = admin.panel(query(PEOPLE, Some(&id), None)).await.unwrap();
    assert!(body.foot.unwrap().contains("no manager"));

    for user in [ghost.as_str(), "ann@example.com", ""] {
        let outcome = add_as(&admin, &id, user, "buyer", "").await;
        assert_eq!(refused_field(outcome), FIELD_USER, "{user:?}");
    }
    let nobody = uuid(&pool).await;
    let missing = add(&admin, &nobody, &ann).await.unwrap_err();
    assert_eq!(missing.status, Status::NotFound);
    let role = add_as(&admin, &id, &ann, "owner", "").await;
    assert_eq!(refused_field(role), FIELD_ROLE);
    let long = "a".repeat(MAX_PERSON_NAME_BYTES + 1);
    for bad in [long.as_str(), "An\u{7}n"] {
        let outcome = add_as(&admin, &id, &ann, "manager", bad).await;
        assert_eq!(refused_field(outcome), FIELD_PERSON_NAME, "{bad:?}");
    }

    let added = done_message(add_as(&admin, &id, &format!(" {ann} "), "manager", " Ann ").await);
    assert!(added.contains("is a manager of the company"), "{added}");
    let added = done_message(add_as(&admin, &id, &bea, "accountant", "").await);
    assert!(added.contains("is an accountant of the company"), "{added}");
    let again = add_as(&admin, &id, &ann, "buyer", "Other").await;
    assert!(matches!(again, InvokeOutcome::NoOp { .. }), "{again:?}");
    assert_eq!(unmanaged(&admin, &id, &name).await, (false, false));
    let shown = ("Ann".to_string(), "manager".to_string(), String::new());
    assert_eq!(listed(&admin, &id, &ann).await, shown);
    assert_eq!(listed(&admin, &id, &bea).await.1, "accountant");
    assert_eq!(mine(&svc, &ann).await, [id.as_str()]);
    assert!(mine(&svc, &bea).await.is_empty());
    let form = change_form(&admin, &id, &item_of(&admin, &id, &ann).await).await;
    assert!(form.note.unwrap().contains(PEOPLE_NOTE));

    *accounts.fails.lock().unwrap() = Some(Status::Unavailable);
    let down = add(&admin, &id, &ann).await.unwrap_err();
    assert_eq!(down.status, Status::Unavailable);
    forget(&pool, &[&id], &[]).await;
}

#[tokio::test]
async fn role_name_and_limit_are_changed_and_a_wrong_value_writes_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    let admin = CompaniesAdmin::new(svc.clone());
    let id = plant(&pool, &svc, "Alfa").await;
    let ann = uuid(&pool).await;
    assert!(svc.add_buyer(&id, &ann).await.unwrap());

    let saved = change(
        &admin,
        &id,
        &ann,
        &[(FIELD_PERSON_NAME, "Ann"), (FIELD_LIMIT, &money("1500.5"))],
    )
    .await;
    assert_eq!(done_message(saved), "Saved");
    let buyer = ("Ann".to_string(), "buyer".to_string(), "1500.50 PLN".to_string());
    assert_eq!(listed(&admin, &id, &ann).await, buyer);
    let limit = svc.person(&id, &ann).await.unwrap().unwrap().limit.unwrap();
    assert_eq!((limit.amount, limit.currency.as_str()), (150_050, "PLN"));
    let form = change_form(&admin, &id, &item_of(&admin, &id, &ann).await).await;
    let shown = form.fields.iter().find(|f| f.key == FIELD_LIMIT).unwrap();
    let (amount, currency) = decode_money(shown.default.as_deref().unwrap()).unwrap();
    assert_eq!((amount.as_str(), currency.as_str()), ("1500.50", "PLN"));

    let long = "a".repeat(MAX_PERSON_NAME_BYTES + 1);
    let refused = [
        (FIELD_LIMIT, money("12.345")),
        (FIELD_LIMIT, money("0")),
        (FIELD_LIMIT, money("-5")),
        (FIELD_LIMIT, money("plenty")),
        (FIELD_LIMIT, money("99999999999999999999")),
        (FIELD_PERSON_NAME, long),
        (FIELD_PERSON_NAME, "An\nn".to_string()),
    ];
    for (field, value) in &refused {
        let other = (FIELD_ROLE, "manager");
        let outcome = change(&admin, &id, &ann, &[other, (field, value)]).await;
        assert_eq!(refused_field(outcome), *field, "{value:?}");
        assert_eq!(listed(&admin, &id, &ann).await, buyer, "{value:?}");
    }
    let outcome = change(
        &admin,
        &id,
        &ann,
        &[(FIELD_ROLE, "accountant"), (FIELD_LIMIT, &money("7"))],
    )
    .await;
    assert_eq!(refused_field(outcome), FIELD_LIMIT);
    assert_eq!(listed(&admin, &id, &ann).await, buyer);

    // The limit the form showed stays in it and goes with the role.
    change(&admin, &id, &ann, &[(FIELD_ROLE, "manager")]).await;
    let manager = ("Ann".to_string(), "manager".to_string(), String::new());
    assert_eq!(listed(&admin, &id, &ann).await, manager);
    change(&admin, &id, &ann, &[(FIELD_ROLE, "buyer")]).await;
    assert_eq!(listed(&admin, &id, &ann).await.2, "", "no limit comes back");
    change(&admin, &id, &ann, &[(FIELD_LIMIT, &money("2"))]).await;
    change(&admin, &id, &ann, &[(FIELD_LIMIT, ""), (FIELD_PERSON_NAME, "")]).await;
    let bare = (String::new(), "buyer".to_string(), String::new());
    assert_eq!(listed(&admin, &id, &ann).await, bare);
    forget(&pool, &[&id], &[]).await;
}

#[tokio::test]
async fn the_last_manager_is_removed_after_being_told_what_that_means() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    let admin = CompaniesAdmin::new(svc.clone());
    let name = format!("Alfa {}", uuid(&pool).await);
    let id = plant(&pool, &svc, &name).await;
    let (ann, bea) = (uuid(&pool).await, uuid(&pool).await);
    for user in [&ann, &bea] {
        svc.add_person(&id, user, CompanyRole::Manager, "").await.unwrap();
    }
    let item = item_of(&admin, &id, &bea).await;
    let one_of_two = confirm_of(&admin, &id, &item).await;
    assert!(one_of_two.body.contains("a manager of"), "{}", one_of_two.body);
    assert!(!one_of_two.body.contains("only manager"), "{}", one_of_two.body);
    done_message(remove(&admin, &id, &item).await.unwrap());
    let again = remove(&admin, &id, &item).await.unwrap();
    assert!(matches!(again, InvokeOutcome::NoOp { .. }), "{again:?}");

    let item = item_of(&admin, &id, &ann).await;
    let last = confirm_of(&admin, &id, &item).await;
    assert_eq!(last.tone, ConfirmTone::Danger);
    assert!(last.body.contains("This is the only manager of"), "{}", last.body);
    let form = change_form(&admin, &id, &item).await;
    assert!(form.note.unwrap().contains("This is the only manager of"));
    done_message(remove(&admin, &id, &item).await.unwrap());
    assert_eq!(unmanaged(&admin, &id, &name).await, (true, true));

    for (role, words) in [("buyer", "a buyer of"), ("accountant", "an accountant of")] {
        add_as(&admin, &id, &ann, role, "Ann").await;
        let item = item_of(&admin, &id, &ann).await;
        let confirm = confirm_of(&admin, &id, &item).await;
        assert!(confirm.body.contains(words), "{}", confirm.body);
        assert!(confirm.body.contains("Ann ("), "{}", confirm.body);
        done_message(remove(&admin, &id, &item).await.unwrap());
    }
    forget(&pool, &[&id], &[]).await;
}

#[tokio::test]
async fn an_operator_who_was_shown_something_else_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    let admin = CompaniesAdmin::new(svc.clone());
    let id = plant(&pool, &svc, "Alfa").await;
    let (ann, bea) = (uuid(&pool).await, uuid(&pool).await);
    assert!(svc.add_buyer(&id, &ann).await.unwrap());

    let item = item_of(&admin, &id, &ann).await;
    let form = change_form(&admin, &id, &item).await;
    let first = submit(&id, &item, &form, &[(FIELD_LIMIT, &money("10"))]);
    let second = submit(&id, &item, &form, &[(FIELD_PERSON_NAME, "Second")]);
    let (first, second) = tokio::join!(admin.invoke(first), admin.invoke(second));
    let (made, refused): (Vec<_>, Vec<_>) = [first, second].into_iter().partition(Result::is_ok);
    assert_eq!((made.len(), refused.len()), (1, 1), "{made:?} {refused:?}");
    let refused = refused.into_iter().next().unwrap().unwrap_err();
    assert_eq!(refused.status, Status::Conflict);
    let person = svc.person(&id, &ann).await.unwrap().unwrap();
    assert_ne!(person.limit.is_some(), person.name.is_some(), "one change, whole");

    // Another manager leaves: the one who stays is now the only one, which the open list does not say.
    for user in [&ann, &bea] {
        svc.add_person(&id, user, CompanyRole::Manager, "").await.unwrap();
    }
    change(&admin, &id, &ann, &[(FIELD_ROLE, "manager")]).await;
    let stale = item_of(&admin, &id, &ann).await;
    let form = change_form(&admin, &id, &stale).await;
    done_message(remove(&admin, &id, &item_of(&admin, &id, &bea).await).await.unwrap());
    let opened = admin.prepare(prepare(REMOVE_PERSON, &id, Some(&stale))).await;
    assert_eq!(opened.unwrap_err().status, Status::Conflict);
    assert_eq!(remove(&admin, &id, &stale).await.unwrap_err().status, Status::Conflict);
    let changed = admin.invoke(submit(&id, &stale, &form, &[(FIELD_ROLE, "buyer")])).await;
    assert_eq!(changed.unwrap_err().status, Status::Conflict);
    assert_eq!(svc.person(&id, &ann).await.unwrap().unwrap().role, CompanyRole::Manager);

    let mut unsaid = submit(&id, &stale, &form, &[]);
    unsaid.input.remove(FIELD_SEEN);
    assert_eq!(admin.invoke(unsaid).await.unwrap_err().status, Status::Invalid);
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

#[tokio::test]
async fn a_limit_in_a_currency_the_form_does_not_offer_opens_and_stays() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    let admin = CompaniesAdmin::new(svc.clone());
    let id = plant(&pool, &svc, "Alfa").await;
    let (boss, ann) = (uuid(&pool).await, uuid(&pool).await);
    svc.add_person(&id, &boss, CompanyRole::Manager, "").await.unwrap();
    assert!(svc.add_buyer(&id, &ann).await.unwrap());
    let francs = OrderLimit {
        amount: 500,
        currency: "CHF".to_string(),
    };
    svc.set_limit(&id, &ann, Some(&francs), Some(&boss)).await.unwrap();

    let saved = change(&admin, &id, &ann, &[(FIELD_PERSON_NAME, "Ann")]).await;
    assert_eq!(done_message(saved), "Saved");
    let person = svc.person(&id, &ann).await.unwrap().unwrap();
    assert_eq!((person.name.as_deref(), person.limit), (Some("Ann"), Some(francs)));
    forget(&pool, &[&id], &[]).await;
}

#[tokio::test]
async fn an_open_invitation_counts_when_the_operator_adds() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    let admin = CompaniesAdmin::new(svc.clone());
    let id = plant(&pool, &svc, "Alfa").await;
    let (boss, ann) = (uuid(&pool).await, uuid(&pool).await);
    svc.add_person(&id, &boss, CompanyRole::Manager, "").await.unwrap();
    let made: String = sqlx::query_scalar(
        "SELECT outcome FROM companies.invite($1, $2, $1 || '@shop.example', 'Bea', 'buyer', NULL, NULL, \
                sha256(convert_to($1, 'UTF8')), 7, 200, 20, 3)",
    )
    .bind(&id)
    .bind(&boss)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(made, "invited");
    sqlx::query(
        "INSERT INTO companies.accountants (company_id, user_id) \
         SELECT $1, gen_random_uuid()::text FROM generate_series(1, $2)",
    )
    .bind(&id)
    .bind(MAX_PEOPLE_PER_COMPANY - 2)
    .execute(&pool)
    .await
    .unwrap();

    let outcome = add_as(&admin, &id, &ann, "accountant", "Ann").await;
    let InvokeOutcome::FieldErrors(errors) = outcome else {
        panic!("expected the company to be full, got {outcome:?}");
    };
    assert!(errors[FIELD_USER].contains("open invitations"), "{errors:?}");
    assert!(svc.person(&id, &ann).await.unwrap().is_none());

    sqlx::query("UPDATE companies.invitations SET expires_at = now() WHERE company_id = $1")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    done_message(add_as(&admin, &id, &ann, "accountant", "Ann").await);
    let person = svc.person(&id, &ann).await.unwrap().unwrap();
    assert_eq!(
        (person.role, person.name.as_deref()),
        (CompanyRole::Accountant, Some("Ann"))
    );
    sqlx::query("DELETE FROM companies.invitations WHERE company_id = $1")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    forget(&pool, &[&id], &[]).await;
}
