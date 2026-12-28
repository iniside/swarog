use companiesapi::{Buyer, CompanyDirectory, CompanyRole, Person, MAX_PEOPLE_PER_COMPANY};
use opsapi::{Identity, Status};
use sqlx::PgPool;
use testdb::test_pool;

use crate::test_support::{
    add, change, companies, draft, forget, mine, older_add, older_process, older_remove, plant, remove, rows,
    someone_waits, uuid,
};
use crate::Service;

async fn role(svc: &Service, company: &str, user: &str) -> Option<CompanyRole> {
    svc.company_role(user.to_string(), company.to_string()).await.unwrap()
}

/// The ids and roles the user is told.
async fn memberships(svc: &Service, user: &str) -> Vec<(String, CompanyRole)> {
    let told = svc.my_memberships(Identity::user(user.to_string())).await.unwrap();
    told.items.into_iter().map(|m| (m.company.id, m.role)).collect()
}

/// The name of the person and since when they belong, as `companies.people` has them.
async fn belongs(pool: &PgPool, company: &str, user: &str) -> (Option<String>, String) {
    sqlx::query_as("SELECT name, since::text FROM companies.people() WHERE company_id = $1 AND user_id = $2")
        .bind(company)
        .bind(user)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn switch_off(svc: &Service, company: &str) {
    let record = svc.company(company).await.unwrap().unwrap();
    let mut off = draft("Alfa", &record.found.company.tax_number);
    off.active = false;
    svc.change_company(company, record.version, off).await.unwrap();
}

#[tokio::test]
async fn everybody_is_told_their_role_and_only_who_may_buy_is_a_buyer() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    older_process(&pool).await;
    let id = plant(&pool, &svc, "Alfa").await;
    let mut conn = pool.acquire().await.unwrap();
    let (before, stranger) = (uuid(&pool).await, uuid(&pool).await);
    assert_eq!(older_add(&mut conn, &id, &before).await, "added");
    let mut people = vec![(before, CompanyRole::Buyer, true)];
    for (text, is, buys) in [
        ("manager", CompanyRole::Manager, true),
        ("buyer", CompanyRole::Buyer, true),
        ("accountant", CompanyRole::Accountant, false),
    ] {
        let user = uuid(&pool).await;
        assert_eq!(add(&mut conn, &id, &user, text, "").await, "added");
        people.push((user, is, buys));
    }
    for (user, is, buys) in &people {
        assert_eq!(role(&svc, &id, user).await, Some(*is));
        assert_eq!(role(&svc, &id.to_uppercase(), &user.to_uppercase()).await, Some(*is));
        assert_eq!(memberships(&svc, user).await, [(id.clone(), *is)]);
        let may = svc.company_for_buyer(user.clone(), id.clone()).await.unwrap();
        assert_eq!(may.is_some(), *buys, "{is:?}");
        assert_eq!(mine(&svc, user).await.len(), usize::from(*buys), "{is:?}");
    }
    assert!(memberships(&svc, &stranger).await.is_empty());
    for (company, user) in [
        (&id, &stranger),
        (&stranger, &people[1].0),
        (&"no\0id".to_string(), &stranger),
    ] {
        assert_eq!(role(&svc, company, user).await, None);
    }
    let nobody = svc.my_memberships(Identity::default()).await.unwrap_err();
    assert_eq!(nobody.status, Status::Invalid);

    switch_off(&svc, &id).await;
    for (user, ..) in &people {
        assert_eq!(role(&svc, &id, user).await, None);
        assert!(memberships(&svc, user).await.is_empty());
    }
    forget(&pool, &[&id], &[]).await;
}

#[tokio::test]
async fn managers_and_accountants_read_the_people_and_nobody_else_does() {
    let Some(pool) = test_pool().await else { return };
    let (svc, accounts) = companies(&pool).await;
    *accounts.display_name.lock().unwrap() = "Player".into();
    let id = plant(&pool, &svc, "Alfa").await;
    let mut conn = pool.acquire().await.unwrap();
    let (boss, books, ann, stranger) = (
        uuid(&pool).await,
        uuid(&pool).await,
        uuid(&pool).await,
        uuid(&pool).await,
    );
    for (user, text, name) in [
        (&boss, "manager", "Boss"),
        (&books, "accountant", "Books"),
        (&ann, "buyer", ""),
    ] {
        assert_eq!(add(&mut conn, &id, user, text, name).await, "added");
    }
    let ask = |user: &str, company: &str| svc.company_people(Identity::user(user.to_string()), company.to_string());

    let seen = ask(&boss, &id).await.unwrap().items;
    assert_eq!(ask(&books, &id.to_uppercase()).await.unwrap().items, seen);
    let of = |user: &str| -> Person { seen.iter().find(|p| p.user_id == user).unwrap().clone() };
    assert_eq!(seen.len(), 3);
    assert_eq!(
        [&boss, &books, &ann].map(|user| (of(user).name, of(user).role)),
        [
            (Some("Boss".into()), CompanyRole::Manager),
            (Some("Books".into()), CompanyRole::Accountant),
            (None, CompanyRole::Buyer),
        ]
    );
    assert!(seen.iter().all(|p| p.display_name.as_deref() == Some("Player")));
    assert!(seen.iter().all(|p| p.since.len() == 20 && p.since.ends_with('Z')));

    assert_eq!(ask(&ann, &id).await.unwrap_err().status, Status::Forbidden);
    let strange = ask(&stranger, &id).await.unwrap_err();
    assert_eq!(strange.status, Status::NotFound);
    for company in [stranger.as_str(), "no\0id"] {
        let missing = ask(&boss, company).await.unwrap_err();
        assert_eq!((missing.status, &missing.msg), (strange.status, &strange.msg));
    }

    accounts.unknown.lock().unwrap().push(ann.clone());
    *accounts.display_name.lock().unwrap() = "ann@example.com".into();
    let seen = ask(&boss, &id).await.unwrap().items;
    assert!(seen.iter().all(|p| p.display_name.is_none()), "no address, no name");
    *accounts.fails.lock().unwrap() = Some(Status::Unavailable);
    assert_eq!(ask(&boss, &id).await.unwrap_err().status, Status::Unavailable);

    switch_off(&svc, &id).await;
    for user in [&boss, &books, &ann] {
        let off = ask(user, &id).await.unwrap_err();
        assert_eq!((off.status, &off.msg), (strange.status, &strange.msg));
    }
    forget(&pool, &[&id], &[]).await;
}

#[tokio::test]
async fn an_older_process_adds_and_removes_beside_the_roles() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    older_process(&pool).await;
    let id = plant(&pool, &svc, "Alfa").await;
    let mut conn = pool.acquire().await.unwrap();
    let (boss, books) = (uuid(&pool).await, uuid(&pool).await);
    add(&mut conn, &id, &boss, "manager", "Boss").await;
    add(&mut conn, &id, &books, "accountant", "Books").await;

    assert_eq!(older_add(&mut conn, &id, &boss).await, "there");
    assert_eq!(role(&svc, &id, &boss).await, Some(CompanyRole::Manager));
    assert_eq!(older_remove(&mut conn, &id, &boss).await, 1);
    assert_eq!(rows(&pool, &boss).await, [0; 4]);
    assert_eq!(older_add(&mut conn, &id, &boss).await, "added");
    assert_eq!(role(&svc, &id, &boss).await, Some(CompanyRole::Buyer));

    assert_eq!(older_add(&mut conn, &id, &books).await, "added");
    assert_eq!(rows(&pool, &books).await, [1, 0, 0, 1]);
    assert_eq!(memberships(&svc, &books).await, [(id.clone(), CompanyRole::Buyer)]);
    assert_eq!(add(&mut conn, &id, &books, "accountant", "").await, "there");
    let to_buyer = change(&mut conn, &id, &books, Some("buyer"), None, None).await;
    assert_eq!(to_buyer, "same");
    assert_eq!(rows(&pool, &books).await, [1, 0, 0, 0]);

    let again = add(&mut conn, &id, &uuid(&pool).await, "accountant", "").await;
    assert_eq!(again, "added");
    let twice = uuid(&pool).await;
    add(&mut conn, &id, &twice, "accountant", "").await;
    older_add(&mut conn, &id, &twice).await;
    assert!(svc.remove_buyer(&id, &twice).await.unwrap());
    assert_eq!(rows(&pool, &twice).await, [0; 4], "a removal clears both tables");
    forget(&pool, &[&id], &[]).await;
}

#[tokio::test]
async fn a_changed_role_keeps_the_name_and_since_when_they_belong() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    let id = plant(&pool, &svc, "Alfa").await;
    let mut conn = pool.acquire().await.unwrap();
    let ann = uuid(&pool).await;
    add(&mut conn, &id, &ann, "buyer", "").await;
    let named = change(&mut conn, &id, &ann, None, Some("Ann"), None).await;
    assert_eq!(named, "changed");
    let first = belongs(&pool, &id, &ann).await;
    assert_eq!(first.0.as_deref(), Some("Ann"));
    for (text, stands) in [
        ("accountant", [0, 0, 0, 1]),
        ("manager", [1, 1, 1, 0]),
        ("accountant", [0, 0, 0, 1]),
        ("buyer", [1, 0, 1, 0]),
        ("manager", [1, 1, 1, 0]),
        ("buyer", [1, 0, 1, 0]),
    ] {
        assert_eq!(
            change(&mut conn, &id, &ann, Some(text), None, None).await,
            "changed",
            "{text}"
        );
        assert_eq!(change(&mut conn, &id, &ann, Some(text), None, None).await, "same");
        assert_eq!(rows(&pool, &ann).await, stands, "{text}");
        assert_eq!(belongs(&pool, &id, &ann).await, first, "{text}");
    }
    let unnamed = change(&mut conn, &id, &ann, None, Some(""), None).await;
    assert_eq!(unnamed, "changed");
    assert_eq!(belongs(&pool, &id, &ann).await, (None, first.1));
    let nobody = uuid(&pool).await;
    assert_eq!(
        change(&mut conn, &id, &nobody, Some("buyer"), None, None).await,
        "no person"
    );
    assert_eq!(remove(&mut conn, &id, &nobody, None).await, "no person");
    forget(&pool, &[&id], &[]).await;
}

#[tokio::test]
async fn only_a_manager_of_a_company_that_is_on_changes_the_others() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    let (id, other) = (plant(&pool, &svc, "Alfa").await, plant(&pool, &svc, "Beta").await);
    let mut conn = pool.acquire().await.unwrap();
    let (boss, foreign, ann, books) = (
        uuid(&pool).await,
        uuid(&pool).await,
        uuid(&pool).await,
        uuid(&pool).await,
    );
    add(&mut conn, &id, &boss, "manager", "").await;
    add(&mut conn, &other, &foreign, "manager", "").await;
    add(&mut conn, &id, &ann, "buyer", "").await;
    add(&mut conn, &id, &books, "accountant", "").await;
    for by in [&foreign, &ann, &books] {
        let changed = change(&mut conn, &id, &ann, Some("manager"), None, Some(by)).await;
        assert_eq!(changed, "not manager");
        assert_eq!(remove(&mut conn, &id, &books, Some(by)).await, "not manager");
    }
    let demoted = change(&mut conn, &id, &boss, Some("buyer"), None, Some(&boss)).await;
    assert_eq!(demoted, "self");
    assert_eq!(remove(&mut conn, &id, &boss, Some(&boss)).await, "self");
    let raised = change(&mut conn, &id, &ann, Some("manager"), None, Some(&boss)).await;
    assert_eq!(raised, "changed");
    assert_eq!(remove(&mut conn, &id, &boss, Some(&ann)).await, "removed");
    assert_eq!(remove(&mut conn, &id, &ann, Some(&boss)).await, "not manager");

    switch_off(&svc, &id).await;
    assert_eq!(remove(&mut conn, &id, &books, Some(&ann)).await, "not manager");
    assert_eq!(remove(&mut conn, &id, &books, None).await, "removed");
    forget(&pool, &[&id, &other], &[]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_older_adding_and_a_new_one_at_once_make_one_person() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    older_process(&pool).await;
    let id = plant(&pool, &svc, "Alfa").await;
    let (ann, bob) = (uuid(&pool).await, uuid(&pool).await);
    let mut conn = pool.acquire().await.unwrap();

    let mut newer = pool.begin().await.unwrap();
    assert_eq!(add(&mut newer, &id, &ann, "manager", "").await, "added");
    let release = async {
        someone_waits(&mut newer).await;
        newer.commit().await.unwrap();
    };
    let (outcome, ()) = tokio::join!(older_add(&mut conn, &id, &ann), release);
    assert_eq!(outcome, "there");
    assert_eq!(rows(&pool, &ann).await, [1, 1, 0, 0]);

    // The older one stands between its lock of the account and its insert, which locks the row of the company.
    let mut older = pool.begin().await.unwrap();
    sqlx::query("SELECT companies.lock_user($1)")
        .bind(&bob)
        .execute(&mut *older)
        .await
        .unwrap();
    let release = async {
        someone_waits(&mut older).await;
        assert_eq!(older_add(&mut older, &id, &bob).await, "added");
        older.commit().await.unwrap();
    };
    let (outcome, ()) = tokio::join!(add(&mut conn, &id, &bob, "accountant", ""), release);
    assert_eq!(outcome, "there");
    assert_eq!(rows(&pool, &bob).await, [1, 0, 0, 0]);
    forget(&pool, &[&id], &[]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_older_removal_and_a_change_of_role_at_once_remove_the_person() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    let id = plant(&pool, &svc, "Alfa").await;
    let (ann, bob) = (uuid(&pool).await, uuid(&pool).await);
    let mut conn = pool.acquire().await.unwrap();
    for user in [&ann, &bob] {
        add(&mut conn, &id, user, "buyer", "Ann").await;
    }

    let mut removal = pool.begin().await.unwrap();
    assert_eq!(older_remove(&mut removal, &id, &ann).await, 1);
    let release = async {
        someone_waits(&mut removal).await;
        removal.commit().await.unwrap();
    };
    let (changed, ()) = tokio::join!(change(&mut conn, &id, &ann, Some("manager"), None, None), release);
    assert_eq!(changed, "no person");
    assert_eq!(rows(&pool, &ann).await, [0; 4]);

    let mut changing = pool.begin().await.unwrap();
    let changed = change(&mut changing, &id, &bob, Some("manager"), None, None).await;
    assert_eq!(changed, "changed");
    let release = async {
        someone_waits(&mut changing).await;
        changing.commit().await.unwrap();
    };
    let (removed, ()) = tokio::join!(older_remove(&mut conn, &id, &bob), release);
    assert_eq!(removed, 1);
    assert_eq!(rows(&pool, &bob).await, [0; 4]);
    forget(&pool, &[&id], &[]).await;
}

#[tokio::test]
async fn an_account_and_a_company_are_full_in_all_roles_together() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    let (one, two) = (plant(&pool, &svc, "Alfa").await, plant(&pool, &svc, "Beta").await);
    let three = plant(&pool, &svc, "Gamma").await;
    let ann = uuid(&pool).await;
    let capped = async |company: &str, user: &str, account_cap: i64, company_cap: i64| -> String {
        sqlx::query_scalar("SELECT companies.add_person($1, $2, 'accountant', NULL, $3, $4)")
            .bind(company)
            .bind(user)
            .bind(account_cap)
            .bind(company_cap)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let mut conn = pool.acquire().await.unwrap();
    add(&mut conn, &one, &ann, "manager", "").await;
    add(&mut conn, &two, &ann, "accountant", "").await;
    assert_eq!(capped(&three, &ann, 2, 200).await, "account full");
    assert_eq!(capped(&one, &ann, 2, 1).await, "there");
    add(&mut conn, &one, &uuid(&pool).await, "accountant", "").await;
    let late = uuid(&pool).await;
    assert_eq!(capped(&one, &late, 50, 2).await, "company full");
    assert_eq!(capped(&one, &late, 50, 3).await, "added");

    sqlx::query(
        "INSERT INTO companies.accountants (company_id, user_id) \
         SELECT $1, gen_random_uuid()::text FROM generate_series(1, $2)",
    )
    .bind(&three)
    .bind(MAX_PEOPLE_PER_COMPANY)
    .execute(&pool)
    .await
    .unwrap();
    let full = svc.add_buyer(&three, &ann).await.unwrap_err();
    assert_eq!(full.status, Status::Conflict);
    forget(&pool, &[&one, &two, &three], &[]).await;
}
