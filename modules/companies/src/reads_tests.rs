use companiesapi::{Buyer, CompanyDirectory, MAX_COMPANY_IDS};
use opsapi::{Identity, Status};
use testdb::test_pool;

use crate::test_support::{companies, draft, forget, free_number, mine, plant, uuid};

#[tokio::test]
async fn a_buyer_reads_their_companies_by_name_and_a_stranger_reads_none() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    let (ann, stranger) = (uuid(&pool).await, uuid(&pool).await);
    let number = free_number(&pool).await;
    let late = svc.create_company(draft("Zeta", &number)).await.unwrap();
    let early = plant(&pool, &svc, "Alfa").await;
    let foreign = plant(&pool, &svc, "Mid").await;
    for company in [&late, &early] {
        assert!(svc.add_buyer(company, &ann).await.unwrap());
    }

    let list = svc.my_companies(Identity::user(ann.clone())).await.unwrap();
    let names: Vec<&str> = list.items.iter().map(|company| company.name.as_str()).collect();
    assert_eq!(names, ["Alfa", "Zeta"]);
    assert_eq!(list.items[1].tax_number, number);
    assert_eq!(list.items[1].address, draft("", "").address);
    assert!(mine(&svc, &stranger).await.is_empty());

    let ask = |user: &str, company: &str| svc.company_for_buyer(user.to_string(), company.to_string());
    assert_eq!(ask(&ann, &late).await.unwrap().as_ref(), Some(&list.items[1]));
    let upper = ask(&ann.to_uppercase(), &late.to_uppercase()).await.unwrap();
    assert_eq!(upper.as_ref(), Some(&list.items[1]));
    for (user, company) in [
        (stranger.as_str(), late.as_str()),
        (&ann, &foreign),
        (&ann, &stranger),
        ("", &late),
        (&ann, "no\0id"),
    ] {
        assert_eq!(ask(user, company).await.unwrap(), None, "{user:?} {company:?}");
    }
    forget(&pool, &[&late, &early, &foreign], &[]).await;
}

#[tokio::test]
async fn nobody_buys_for_a_company_that_is_off_and_its_number_still_finds_it() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    let ann = uuid(&pool).await;
    let number = free_number(&pool).await;
    let written = format!("{}-{} {}", &number[..3], &number[3..6], &number[6..]);
    assert_eq!(svc.company_by_number(number.clone()).await.unwrap(), None);
    let id = svc.create_company(draft("Alfa", &written)).await.unwrap();
    svc.add_buyer(&id, &ann).await.unwrap();
    for text in [&number, &written] {
        let found = svc.company_by_number(text.clone()).await.unwrap().expect("found");
        assert_eq!((found.company.id.as_str(), found.active), (id.as_str(), true));
        assert_eq!(found.company.tax_number, number);
    }
    assert_eq!(mine(&svc, &ann).await, [id.as_str()]);

    let mut off = draft("Alfa", &number);
    off.active = false;
    svc.change_company(&id, 1, off).await.unwrap();
    assert!(mine(&svc, &ann).await.is_empty());
    assert_eq!(svc.company_for_buyer(ann.clone(), id.clone()).await.unwrap(), None);
    assert!(
        !svc.company_by_number(number.clone())
            .await
            .unwrap()
            .expect("found")
            .active
    );

    svc.change_company(&id, 2, draft("Alfa", &number)).await.unwrap();
    assert_eq!(
        mine(&svc, &ann).await,
        [id.as_str()],
        "on again, its buyers are still there"
    );
    assert_eq!(svc.company_by_number("no\0number".into()).await.unwrap(), None);
    forget(&pool, &[&id], &[]).await;
}

#[tokio::test]
async fn names_and_numbers_are_told_by_a_bounded_list_of_ids() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    let number = free_number(&pool).await;
    let mut off = draft("Alfa", &number);
    off.active = false;
    let first = svc.create_company(off).await.unwrap();
    let second = plant(&pool, &svc, "Beta").await;

    let asked = vec![first.to_uppercase(), uuid(&pool).await, "no\0id".into(), second.clone()];
    let mut told = svc.company_names(asked).await.unwrap();
    told.sort_by(|a, b| a.name.cmp(&b.name));
    let ids: Vec<&str> = told.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, [first.as_str(), second.as_str()]);
    assert_eq!(
        (told[0].name.as_str(), told[0].tax_number.as_str()),
        ("Alfa", number.as_str())
    );
    assert!(svc.company_names(Vec::new()).await.unwrap().is_empty());
    let most = vec![first.clone(); MAX_COMPANY_IDS];
    assert_eq!(svc.company_names(most).await.unwrap().len(), 1);
    let over = svc.company_names(vec![first.clone(); MAX_COMPANY_IDS + 1]).await;
    assert_eq!(over.unwrap_err().status, Status::Invalid);
    forget(&pool, &[&first, &second], &[]).await;
}

/// The pool cannot connect: an outage is an error, never "no".
#[tokio::test]
async fn no_identity_is_refused_and_a_dead_database_is_an_error() {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(250))
        .connect_lazy("postgres://gamebackend:gamebackend@127.0.0.1:1/gamebackend?sslmode=disable")
        .unwrap();
    let svc = crate::Service::new(pool);
    let nobody = svc.my_companies(Identity::default()).await.unwrap_err();
    assert_eq!(nobody.status, Status::Invalid);
    let id = "00000000-0000-4000-8000-000000000001".to_string();
    let answers = [
        svc.company_names(vec![id.clone()]).await.map(|_| ()),
        svc.my_companies(Identity::user(id.clone())).await.map(|_| ()),
        svc.company_for_buyer(id.clone(), id.clone()).await.map(|_| ()),
        svc.company_by_number("5260250274".into()).await.map(|_| ()),
        svc.my_memberships(Identity::user(id.clone())).await.map(|_| ()),
        svc.company_people(Identity::user(id.clone()), id.clone())
            .await
            .map(|_| ()),
        svc.company_role(id.clone(), id).await.map(|_| ()),
    ];
    for answer in answers {
        assert_eq!(answer.unwrap_err().status, Status::Internal);
    }
}
