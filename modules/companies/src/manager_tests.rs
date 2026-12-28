use companiesapi::{
    Buyer, CompanyDirectory, CompanyRole, OrderLimit, Person, LIMIT_ONLY_FOR_BUYER, MAX_ORDER_LIMIT,
    MAX_PERSON_NAME_BYTES, NOT_A_MANAGER, NO_PERSON, OWN_PERSON,
};
use opsapi::{Error, Identity, Status};
use sqlx::PgPool;
use testdb::test_pool;

use crate::test_support::{
    add, change, companies, draft, forget, older_add, older_process, older_remove, plant, remove, rows, someone_waits,
    uuid,
};
use crate::Service;

fn pln(amount: i64) -> OrderLimit {
    OrderLimit {
        amount,
        currency: "PLN".into(),
    }
}

/// One call of the user `by`, as the front door makes it.
#[derive(Clone, Copy, Debug)]
enum Call<'a> {
    Role(CompanyRole),
    Name(&'a str),
    Limit(i64),
    NoLimit,
    Remove,
}

const EACH: [Call<'static>; 5] = [
    Call::Role(CompanyRole::Buyer),
    Call::Name("New"),
    Call::Limit(5),
    Call::NoLimit,
    Call::Remove,
];

async fn ask(svc: &Service, by: &str, company: &str, user: &str, call: Call<'_>) -> Result<(), Error> {
    let (who, company, user) = (Identity::user(by.to_string()), company.to_string(), user.to_string());
    match call {
        Call::Role(role) => svc.set_person_role(who, company, user, Some(role)).await,
        Call::Name(name) => svc.set_person_name(who, company, user, Some(name.into())).await,
        Call::Limit(amount) => svc.set_person_limit(who, company, user, pln(amount)).await,
        Call::NoLimit => svc.clear_person_limit(who, company, user).await,
        Call::Remove => svc.remove_person(who, company, user).await,
    }
}

/// The status and the first word of the message.
fn refused(answer: Result<(), Error>) -> (Status, String) {
    let e = answer.unwrap_err();
    let word = e.msg.split(':').next().unwrap_or_default().to_owned();
    (e.status, word)
}

fn outside() -> (Status, String) {
    (Status::NotFound, "no such company".into())
}

async fn seen(svc: &Service, by: &str, company: &str) -> Vec<Person> {
    let people = svc.company_people(Identity::user(by.to_string()), company.to_string());
    people.await.unwrap().items
}

async fn one(svc: &Service, by: &str, company: &str, user: &str) -> Person {
    let people = seen(svc, by, company).await;
    people.into_iter().find(|person| person.user_id == user).unwrap()
}

/// The limit as another module, the person and the people of the company are told it.
async fn told_limit(svc: &Service, boss: &str, company: &str, user: &str) -> [Option<OrderLimit>; 3] {
    let bought = svc.company_for_buyer(user.to_string(), company.to_string()).await;
    let own = svc.my_memberships(Identity::user(user.to_string())).await.unwrap();
    let own = own.items.into_iter().find(|m| m.company.id == company).unwrap();
    assert_eq!(
        own.company.order_limit, None,
        "the company of a membership carries none"
    );
    [
        bought.unwrap().and_then(|company| company.order_limit),
        own.order_limit,
        one(svc, boss, company, user).await.order_limit,
    ]
}

/// A company with a person of each given role; the ids of the company and the people.
async fn with<const N: usize>(pool: &PgPool, svc: &Service, roles: [&str; N]) -> (String, [String; N]) {
    let id = plant(pool, svc, "Alfa").await;
    let mut conn = pool.acquire().await.unwrap();
    let mut people = [const { String::new() }; N];
    for (person, role) in people.iter_mut().zip(roles) {
        *person = uuid(pool).await;
        assert_eq!(add(&mut conn, &id, person, role, "").await, "added");
    }
    (id, people)
}

#[tokio::test]
async fn a_manager_changes_the_others_and_each_change_is_told() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    older_process(&pool).await;
    let (id, [boss, books]) = with(&pool, &svc, ["manager", "accountant"]).await;
    let ann = uuid(&pool).await;
    let mut conn = pool.acquire().await.unwrap();
    assert_eq!(older_add(&mut conn, &id, &ann).await, "added");
    let since = one(&svc, &boss, &id, &ann).await.since;

    ask(&svc, &boss, &id, &ann, Call::Name("  Ann from sales "))
        .await
        .unwrap();
    ask(&svc, &boss, &id, &ann, Call::Limit(50_000)).await.unwrap();
    let person = one(&svc, &books, &id, &ann).await;
    assert_eq!(
        (person.name.as_deref(), person.role),
        (Some("Ann from sales"), CompanyRole::Buyer)
    );
    assert_eq!(
        told_limit(&svc, &boss, &id, &ann).await,
        [(); 3].map(|()| Some(pln(50_000)))
    );
    ask(&svc, &boss, &id, &ann, Call::Limit(7)).await.unwrap();
    assert_eq!(one(&svc, &boss, &id, &ann).await.order_limit, Some(pln(7)));
    let mine = svc.my_companies(Identity::user(ann.clone())).await.unwrap();
    assert_eq!(mine.items[0].order_limit, None, "only company_for_buyer fills it");

    for _ in 0..2 {
        ask(&svc, &boss, &id, &ann, Call::NoLimit).await.unwrap();
        assert_eq!(told_limit(&svc, &boss, &id, &ann).await, [None, None, None]);
    }
    ask(&svc, &boss, &id, &ann, Call::Name("")).await.unwrap();
    for role in [CompanyRole::Accountant, CompanyRole::Manager, CompanyRole::Buyer] {
        ask(&svc, &boss, &id, &ann.to_uppercase(), Call::Role(role))
            .await
            .unwrap();
        let person = one(&svc, &boss, &id, &ann).await;
        assert_eq!((person.role, person.name, &person.since), (role, None, &since));
    }
    for user in [&ann, &books] {
        ask(&svc, &boss, &id, user, Call::Remove).await.unwrap();
        assert_eq!(rows(&pool, user).await, [0; 4]);
        for call in EACH {
            let gone = refused(ask(&svc, &boss, &id, user, call).await);
            assert_eq!(gone, (Status::NotFound, NO_PERSON.into()), "{call:?}");
        }
    }
    forget(&pool, &[&id], &[]).await;
}

#[tokio::test]
async fn nobody_but_a_manager_changes_the_others_and_no_manager_themselves() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    let (id, [boss, ann, books, bob]) = with(&pool, &svc, ["manager", "buyer", "accountant", "buyer"]).await;
    let (other, [foreign]) = with(&pool, &svc, ["manager"]).await;
    ask(&svc, &boss, &id, &bob, Call::Limit(9)).await.unwrap();
    let before = seen(&svc, &boss, &id).await;
    let missing = uuid(&pool).await;
    for call in EACH {
        for by in [&ann, &books] {
            let answer = refused(ask(&svc, by, &id, &bob, call).await);
            assert_eq!(answer, (Status::Forbidden, NOT_A_MANAGER.into()), "{call:?}");
        }
        let own = refused(ask(&svc, &boss, &id, &boss.to_uppercase(), call).await);
        assert_eq!(own, (Status::Forbidden, OWN_PERSON.into()), "{call:?}");
        for (by, company, user) in [
            (&foreign, &id, &bob),
            (&foreign, &id, &foreign),
            (&foreign, &missing, &bob),
            (&boss, &"no\0id".to_string(), &bob),
        ] {
            let answer = refused(ask(&svc, by, company, user, call).await);
            assert_eq!(answer, outside(), "{call:?}");
        }
        let shapeless = refused(ask(&svc, &boss, &id, "no\0id", call).await);
        assert_eq!(shapeless, (Status::NotFound, NO_PERSON.into()));
    }
    let nobody = svc.remove_person(Identity::default(), id.clone(), bob.clone()).await;
    assert_eq!(nobody.unwrap_err().status, Status::Invalid);
    assert_eq!(seen(&svc, &boss, &id).await, before);

    let record = svc.company(&id).await.unwrap().unwrap();
    let mut off = draft("Alfa", &record.found.company.tax_number);
    off.active = false;
    svc.change_company(&id, record.version, off).await.unwrap();
    for call in EACH {
        assert_eq!(refused(ask(&svc, &boss, &id, &bob, call).await), outside(), "{call:?}");
    }
    forget(&pool, &[&id, &other], &[]).await;
}

#[tokio::test]
async fn a_limit_is_only_for_a_buyer_and_does_not_come_back() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    let (id, [boss, ann, books]) = with(&pool, &svc, ["manager", "buyer", "accountant"]).await;
    let mut conn = pool.acquire().await.unwrap();
    for role in [CompanyRole::Manager, CompanyRole::Accountant] {
        ask(&svc, &boss, &id, &ann, Call::Limit(100)).await.unwrap();
        ask(&svc, &boss, &id, &ann, Call::Role(role)).await.unwrap();
        assert_eq!(told_limit(&svc, &boss, &id, &ann).await, [None, None, None]);
        for call in [Call::Limit(5), Call::NoLimit] {
            let answer = refused(ask(&svc, &boss, &id, &ann, call).await);
            assert_eq!(answer, (Status::Conflict, LIMIT_ONLY_FOR_BUYER.into()), "{role:?}");
        }
        ask(&svc, &boss, &id, &ann, Call::Role(CompanyRole::Buyer))
            .await
            .unwrap();
        assert_eq!(told_limit(&svc, &boss, &id, &ann).await, [None, None, None], "{role:?}");
    }
    let answer = refused(ask(&svc, &boss, &id, &books, Call::Limit(5)).await);
    assert_eq!(answer, (Status::Conflict, LIMIT_ONLY_FOR_BUYER.into()));

    ask(&svc, &boss, &id, &ann, Call::Limit(100)).await.unwrap();
    ask(&svc, &boss, &id, &ann, Call::Role(CompanyRole::Buyer))
        .await
        .unwrap();
    ask(&svc, &boss, &id, &ann, Call::Name("Ann")).await.unwrap();
    assert_eq!(
        one(&svc, &boss, &id, &ann).await.order_limit,
        Some(pln(100)),
        "still a buyer"
    );
    let raised = change(&mut conn, &id, &ann, Some("manager"), None, None).await;
    assert_eq!(raised, "changed");
    assert_eq!(
        told_limit(&svc, &boss, &id, &ann).await,
        [None, None, None],
        "a row left behind does not count"
    );
    ask(&svc, &boss, &id, &ann, Call::Role(CompanyRole::Buyer))
        .await
        .unwrap();

    ask(&svc, &boss, &id, &ann, Call::Limit(100)).await.unwrap();
    assert_eq!(older_remove(&mut conn, &id, &ann).await, 1);
    assert_eq!(add(&mut conn, &id, &ann, "buyer", "").await, "added");
    assert_eq!(
        told_limit(&svc, &boss, &id, &ann).await,
        [None, None, None],
        "gone with the person"
    );
    forget(&pool, &[&id], &[]).await;
}

#[tokio::test]
async fn a_name_and_a_limit_that_break_the_rules_change_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    let (id, [boss, ann]) = with(&pool, &svc, ["manager", "buyer"]).await;
    let long = "a".repeat(MAX_PERSON_NAME_BYTES + 1);
    for name in [long.as_str(), "A\nB", "A\u{200b}B", "A\0B"] {
        let answer = ask(&svc, &boss, &id, &ann, Call::Name(name)).await.unwrap_err();
        assert_eq!(answer.status, Status::Invalid, "{name:?}");
        assert!(answer.msg.starts_with("name "), "{}", answer.msg);
    }
    ask(&svc, &boss, &id, &ann, Call::Name(&long[1..])).await.unwrap();
    ask(&svc, &boss, &id, &ann, Call::Limit(MAX_ORDER_LIMIT)).await.unwrap();
    let before = seen(&svc, &boss, &id).await;

    let who = || Identity::user(boss.clone());
    let limits = [
        (0, "PLN"),
        (-1, "PLN"),
        (MAX_ORDER_LIMIT + 1, "PLN"),
        (5, "pln"),
        (5, "PL"),
        (5, ""),
    ];
    for (amount, currency) in limits {
        let limit = OrderLimit {
            amount,
            currency: currency.into(),
        };
        let answer = svc.set_person_limit(who(), id.clone(), ann.clone(), limit).await;
        assert_eq!(answer.unwrap_err().status, Status::Invalid, "{amount} {currency:?}");
    }
    let no_limit = svc.set_person_limit(who(), id.clone(), ann.clone(), OrderLimit::default());
    assert_eq!(
        no_limit.await.unwrap_err().status,
        Status::Invalid,
        "a body without a limit"
    );
    let no_role = svc.set_person_role(who(), id.clone(), ann.clone(), None).await;
    assert_eq!(no_role.unwrap_err().status, Status::Invalid);
    let no_name = svc.set_person_name(who(), id.clone(), ann.clone(), None).await;
    assert_eq!(no_name.unwrap_err().status, Status::Invalid);
    assert_eq!(seen(&svc, &boss, &id).await, before);
    forget(&pool, &[&id], &[]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn of_two_managers_who_change_each_other_at_once_one_stays_a_manager() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    for (first_removes, call, answer) in [
        (true, Call::Remove, outside()),
        (true, Call::Role(CompanyRole::Buyer), outside()),
        (false, Call::Remove, (Status::Forbidden, NOT_A_MANAGER.to_owned())),
        (
            false,
            Call::Role(CompanyRole::Buyer),
            (Status::Forbidden, NOT_A_MANAGER.to_owned()),
        ),
    ] {
        let (id, [boss, second]) = with(&pool, &svc, ["manager", "manager"]).await;
        let mut first = pool.begin().await.unwrap();
        let done = if first_removes {
            remove(&mut first, &id, &second, Some(&boss)).await
        } else {
            set_person(&mut first, &id, &second, "buyer", Some(&boss)).await
        };
        assert_eq!(done, if first_removes { "removed" } else { "changed" });
        let release = async {
            someone_waits(&mut first).await;
            first.commit().await.unwrap();
        };
        let (late, ()) = tokio::join!(ask(&svc, &second, &id, &boss, call), release);
        assert_eq!(refused(late), answer, "{call:?}");
        assert_eq!(one(&svc, &boss, &id, &boss).await.role, CompanyRole::Manager);
        forget(&pool, &[&id], &[]).await;
    }
}

/// The function under the call, for a transaction the test holds open.
async fn set_person(conn: &mut sqlx::PgConnection, company: &str, user: &str, role: &str, by: Option<&str>) -> String {
    sqlx::query_scalar("SELECT companies.set_person($1, $2, $3, NULL, $4)")
        .bind(company)
        .bind(user)
        .bind(role)
        .bind(by)
        .fetch_one(conn)
        .await
        .unwrap()
}

/// The caller is a manager when the call begins and none when it would write.
#[tokio::test(flavor = "multi_thread")]
async fn a_caller_demoted_while_the_call_waits_changes_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    for call in EACH {
        let (id, [boss, second, ann]) = with(&pool, &svc, ["manager", "manager", "buyer"]).await;
        ask(&svc, &boss, &id, &ann, Call::Limit(9)).await.unwrap();
        let before = one(&svc, &boss, &id, &ann).await;
        let mut operator = pool.begin().await.unwrap();
        let demoted = set_person(&mut operator, &id, &second, "buyer", None).await;
        assert_eq!(demoted, "changed");
        let release = async {
            someone_waits(&mut operator).await;
            operator.commit().await.unwrap();
        };
        let (late, ()) = tokio::join!(ask(&svc, &second, &id, &ann, call), release);
        assert_eq!(refused(late), (Status::Forbidden, NOT_A_MANAGER.into()), "{call:?}");
        assert_eq!(one(&svc, &boss, &id, &ann).await, before, "{call:?}");
        forget(&pool, &[&id], &[]).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_limit_set_while_the_buyer_becomes_a_manager_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    let (id, [boss, ann]) = with(&pool, &svc, ["manager", "buyer"]).await;
    let mut raising = pool.begin().await.unwrap();
    let raised = set_person(&mut raising, &id, &ann, "manager", None).await;
    assert_eq!(raised, "changed");
    let release = async {
        someone_waits(&mut raising).await;
        raising.commit().await.unwrap();
    };
    let (late, ()) = tokio::join!(ask(&svc, &boss, &id, &ann, Call::Limit(5)), release);
    assert_eq!(refused(late), (Status::Conflict, LIMIT_ONLY_FOR_BUYER.into()));
    ask(&svc, &boss, &id, &ann, Call::Role(CompanyRole::Buyer))
        .await
        .unwrap();
    assert_eq!(told_limit(&svc, &boss, &id, &ann).await, [None, None, None]);
    forget(&pool, &[&id], &[]).await;
}

/// On a pool of one a refusal that asked for a second connection while holding the first would wait out
/// `acquire_timeout` and answer an internal error.
#[tokio::test]
async fn a_refused_change_needs_one_connection_of_the_pool() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    let (id, [ann, bob]) = with(&pool, &svc, ["buyer", "buyer"]).await;
    let one = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(std::time::Duration::from_secs(5))
        .connect(&testdb::dsn())
        .await
        .unwrap();
    let small = Service::new(one);
    let stranger = uuid(&pool).await;
    for call in [Call::Role(CompanyRole::Manager), Call::Limit(5), Call::Remove] {
        let member = refused(ask(&small, &ann, &id, &bob, call).await);
        assert_eq!(member, (Status::Forbidden, NOT_A_MANAGER.into()), "{call:?}");
        assert_eq!(
            refused(ask(&small, &stranger, &id, &bob, call).await),
            outside(),
            "{call:?}"
        );
    }
    forget(&pool, &[&id], &[]).await;
}
