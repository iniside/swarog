use companiesapi::{MAX_COMPANIES_PER_BUYER, MAX_COMPANY_NAME_BYTES};
use opsapi::Status;
use testdb::test_pool;

use super::{CompanyDraft, PAGE_ROWS};
use crate::test_support::{companies, draft, forget, free_number, mine, plant, uuid};

#[tokio::test]
async fn a_number_belongs_to_one_company_however_it_is_written() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    let number = free_number(&pool).await;
    let first = svc.create_company(draft(" Alfa ", &number)).await.unwrap();
    let written = format!("{} {}-{}", &number[..3], &number[3..8], &number[8..]);
    let again = svc.create_company(draft("Beta", &written)).await.unwrap_err();
    assert_eq!(again.status, Status::Conflict);

    let second = plant(&pool, &svc, "Beta").await;
    let taken = svc.change_company(&second, 1, draft("Beta", &written)).await;
    assert_eq!(taken.unwrap_err().status, Status::Conflict);
    let kept = svc.company(&second).await.unwrap().unwrap();
    assert_eq!(kept.version, 1);
    assert_ne!(kept.found.company.tax_number, number);
    let record = svc.company(&first).await.unwrap().unwrap();
    assert_eq!(record.found.company.name, "Alfa");
    forget(&pool, &[&first, &second], &[]).await;
}

#[tokio::test]
async fn the_second_of_two_changes_of_one_version_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    let number = free_number(&pool).await;
    let id = svc.create_company(draft("Alfa", &number)).await.unwrap();
    let (one, two) = tokio::join!(
        svc.change_company(&id, 1, draft("One", &number)),
        svc.change_company(&id, 1, draft("Two", &number)),
    );
    let winner = if one.is_ok() { "One" } else { "Two" };
    let refused = one.and(two).unwrap_err();
    assert_eq!(refused.status, Status::Conflict);
    let record = svc.company(&id).await.unwrap().unwrap();
    assert_eq!((record.found.company.name.as_str(), record.version), (winner, 2));

    let nobody = uuid(&pool).await;
    let missing = svc
        .change_company(&nobody, 1, draft("Alfa", &free_number(&pool).await))
        .await;
    assert_eq!(missing.unwrap_err().status, Status::NotFound);
    forget(&pool, &[&id], &[]).await;
}

/// The pool cannot connect, so an accepted draft would answer `Internal`.
#[tokio::test]
async fn a_wrong_field_is_named_before_any_statement() {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(250))
        .connect_lazy("postgres://gamebackend:gamebackend@127.0.0.1:1/gamebackend?sslmode=disable")
        .unwrap();
    let svc = crate::Service::new(pool);
    type Spoil = fn(&mut CompanyDraft);
    let cases: [(&str, Spoil); 10] = [
        ("name", |d| d.name = "  ".into()),
        ("name", |d| d.name = "a".repeat(MAX_COMPANY_NAME_BYTES + 1)),
        ("name", |d| d.name = "Al\u{200b}fa".into()),
        ("tax_number", |d| d.tax_number = "5260250275".into()),
        ("line1", |d| d.address.line1.clear()),
        ("line2", |d| d.address.line2 = "a\nb".into()),
        ("postal_code", |d| d.address.postal_code.clear()),
        ("city", |d| d.address.city.clear()),
        ("country", |d| d.address.country = "POL".into()),
        ("country", |d| d.address.country = "P1".into()),
    ];
    for (field, spoil) in cases {
        let mut wrong = draft("Alfa", "5260250274");
        spoil(&mut wrong);
        let refused = svc.create_company(wrong).await.unwrap_err();
        assert_eq!(refused.status, Status::Invalid, "{field}");
        assert!(refused.msg.starts_with(field), "{field}: {}", refused.msg);
    }
    let accepted = svc.create_company(draft("Alfa", "5260250274")).await.unwrap_err();
    assert_eq!(accepted.status, Status::Internal);
}

#[tokio::test]
async fn an_account_is_added_once_and_only_when_accounts_knows_it() {
    let Some(pool) = test_pool().await else { return };
    let (svc, accounts) = companies(&pool).await;
    let id = plant(&pool, &svc, "Alfa").await;
    let (ann, bob, ghost) = (uuid(&pool).await, uuid(&pool).await, uuid(&pool).await);
    accounts.unknown.lock().unwrap().push(ghost.clone());

    assert!(svc.add_buyer(&id, &ann).await.unwrap());
    assert!(!svc.add_buyer(&id, &ann.to_uppercase()).await.unwrap());
    assert!(svc.add_buyer(&id, &bob).await.unwrap());
    let buyers = async |after: Option<&str>| {
        let rows = svc.people_of(&id, after).await.unwrap().0;
        rows.into_iter().map(|person| person.user_id).collect::<Vec<_>>()
    };
    let mut both = vec![ann.clone(), bob.clone()];
    both.sort_unstable();
    assert_eq!(buyers(None).await, both);
    assert_eq!(buyers(Some(&both[0])).await, both[1..]);
    assert_eq!(svc.company(&id).await.unwrap().unwrap().people, 2);

    for (company, user) in [(&id, &ghost), (&ghost, &ann)] {
        let refused = svc.add_buyer(company, user).await.unwrap_err();
        assert_eq!(refused.status, Status::NotFound);
    }
    *accounts.fails.lock().unwrap() = Some(Status::Unavailable);
    let unknown = svc.add_buyer(&id, &uuid(&pool).await).await.unwrap_err();
    assert_eq!(unknown.status, Status::Unavailable);
    assert_eq!(buyers(None).await, both);

    assert!(svc.remove_buyer(&id, &ann).await.unwrap());
    assert!(!svc.remove_buyer(&id, &ann).await.unwrap());
    assert_eq!(buyers(None).await, [bob]);
    assert!(mine(&svc, &ann).await.is_empty());
    forget(&pool, &[&id], &[]).await;
}

#[tokio::test]
async fn an_account_buys_for_a_limited_number_of_companies() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    let ann = uuid(&pool).await;
    let mut ids = Vec::new();
    for _ in 0..=MAX_COMPANIES_PER_BUYER {
        ids.push(plant(&pool, &svc, "Alfa").await);
    }
    let (last, full) = ids.split_last().unwrap();
    for id in full {
        assert!(svc.add_buyer(id, &ann).await.unwrap());
    }
    let refused = svc.add_buyer(last, &ann).await.unwrap_err();
    assert_eq!(refused.status, Status::Conflict);
    assert!(
        !svc.add_buyer(&full[0], &ann).await.unwrap(),
        "one that is there stays there"
    );
    assert_eq!(mine(&svc, &ann).await.len(), full.len());
    let all: Vec<&str> = ids.iter().map(String::as_str).collect();
    forget(&pool, &all, &[]).await;
}

#[tokio::test]
async fn the_list_is_searched_by_name_and_number_and_read_in_pages() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    let tag = uuid(&pool).await;
    let mut ids = Vec::new();
    for _ in 0..=PAGE_ROWS {
        ids.push(plant(&pool, &svc, &format!("Alfa {tag}")).await);
    }
    ids.sort_unstable();
    let search = tag.to_uppercase();
    let (first, more) = svc.companies(&search, None).await.unwrap();
    assert!(more);
    let of = |rows: &[super::CompanyRecord]| -> Vec<String> {
        rows.iter().map(|row| row.found.company.id.clone()).collect()
    };
    let last = of(&first).pop().unwrap();
    let (rest, more) = svc.companies(&search, Some(&last)).await.unwrap();
    assert!(!more);
    assert_eq!((first.len() as i64, rest.len()), (PAGE_ROWS, 1));
    let mut read = of(&first);
    read.extend(of(&rest));
    read.sort_unstable();
    assert_eq!(read, ids);

    let number = &first[0].found.company.tax_number;
    let written = format!("{}-{}", &number[..3], &number[3..]);
    let found = svc.companies(&written, None).await.unwrap().0;
    assert_eq!(of(&found), [first[0].found.company.id.as_str()]);
    assert!(svc.companies(&format!("%{tag}"), None).await.unwrap().0.is_empty());
    let all: Vec<&str> = ids.iter().map(String::as_str).collect();
    forget(&pool, &all, &[]).await;
}
