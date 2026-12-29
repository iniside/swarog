use giftcardsapi::Cards as _;

use super::*;
use crate::test_support::{
    add, admin, admin_of, coded, contact, mine, on_own_database, open, owned, panel, run, service, submit, wrong,
    zloty, ANN, BOB,
};

fn issue_to(form: &str, to: &str, value: &str, more: &[(&str, &str)]) -> InvokeCall {
    let mut input = vec![(FIELD_TO, to.to_owned()), zloty(value)];
    input.extend(more.iter().map(|(k, v)| (*k, (*v).to_owned())));
    submit(ISSUE, None, 0, form, &input)
}

#[tokio::test]
async fn of_two_operators_with_the_settings_open_only_the_first_changes_them() {
    on_own_database(async |pool| {
        run(&pool, "DELETE FROM giftcards.settings WHERE name = $1", "cards").await;
        let a = admin(&pool);
        let save = async |revision, on: &str| {
            let call = submit(CHANGE, None, revision, "", &[(FIELD_ENABLED, on.to_owned())]);
            a.invoke(call).await.unwrap()
        };
        assert_eq!(open(&a, CHANGE, None).await.revision, Some(0));
        let (one, other) = tokio::join!(save(0, "true"), save(0, "true"));
        let conflict = InvokeOutcome::Conflict { current_revision: 1 };
        let ok = |o: &InvokeOutcome| matches!(o, InvokeOutcome::Ok { .. });
        assert!(
            ok(&one) && other == conflict || ok(&other) && one == conflict,
            "{one:?} {other:?}"
        );
        assert_eq!(mine(&pool, ANN).await, []);

        let limits = "UPDATE giftcards.settings SET value = value || '{\"limit\": 5}' WHERE name = $1";
        run(&pool, limits, "cards").await;
        let form = open(&a, CHANGE, None).await;
        assert_eq!(
            (form.revision, form.fields[0].default.as_deref()),
            (Some(1), Some("true"))
        );
        assert!(ok(&save(1, "false").await));
        assert_eq!(save(1, "true").await, InvokeOutcome::Conflict { current_revision: 2 });
        assert_eq!(
            service(&pool)
                .my_cards(opsapi::Identity::user(ANN))
                .await
                .unwrap()
                .cards,
            None
        );
        let (value, by): (String, String) = sqlx::query_as("SELECT value::text, updated_by FROM giftcards.settings")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(
            (value.as_str(), by.as_str()),
            ("{\"limit\": 5, \"enabled\": false}", "ola")
        );
    })
    .await;
}

#[tokio::test]
async fn a_code_is_shown_once_and_opens_the_card() {
    on_own_database(async |pool| {
        let a = admin(&pool);
        assert!(open(&a, ISSUE, None)
            .await
            .fields
            .iter()
            .any(|f| f.kind == FieldKind::RequestId));
        let first = a.invoke(issue_to("f1", TO_CODE, "50.5", &[])).await.unwrap();
        let InvokeOutcome::Ok { message, reveal, .. } = &first else {
            panic!("{first:?}");
        };
        let code = reveal.as_ref().expect("the code").value.clone();
        assert!(!message.contains(&code) && !format!("{first:?}").contains(&code));

        let again = a.invoke(issue_to("f1", TO_CODE, "50.5", &[])).await.unwrap();
        assert!(
            matches!(&again, InvokeOutcome::NoOp { message } if !message.contains(&code)),
            "{again:?}"
        );
        let other = a.invoke(issue_to("f1", TO_CODE, "51", &[])).await.unwrap_err();
        assert_eq!(other.status, Status::Conflict);

        let card = add(&pool, ANN, &code).await.unwrap().card;
        assert_eq!((card.balance, card.value), (5_050, 5_050));
        let all: i64 = sqlx::query_scalar("SELECT count(*) FROM giftcards.cards")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(all, 1);
        let line: (String, String) = sqlx::query_as("SELECT reason, made_by FROM giftcards.movements")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(line, ("a complaint".into(), "ola".into()));

        for value in ["0", "-1", "1.005", "10000.01"] {
            let field = wrong(a.invoke(issue_to("f2", TO_CODE, value, &[])).await.unwrap()).0;
            assert_eq!(field, FIELD_VALUE, "{value}");
        }
        let mut silent = issue_to("f2", TO_CODE, "1", &[]);
        silent.reason = Some(" ".into());
        assert_eq!(wrong(a.invoke(silent).await.unwrap()).0, FIELD_REASON);
    })
    .await;
}

#[tokio::test]
async fn an_account_gets_a_card_at_once_unless_it_is_a_guest_or_gone() {
    on_own_database(async |pool| {
        let given = |form: &str, user: &str| issue_to(form, TO_ACCOUNT, "50", &[(FIELD_USER, user)]);
        let a = admin(&pool);
        let made = a.invoke(given("f1", &ANN.to_uppercase())).await.unwrap();
        assert!(matches!(&made, InvokeOutcome::Ok { reveal: None, .. }), "{made:?}");
        assert_eq!(mine(&pool, ANN).await.len(), 1);

        assert_eq!(wrong(a.invoke(given("f2", "ann")).await.unwrap()).0, FIELD_USER);
        for answer in [contact(Some(true)), accountsapi::UserContact::NoAddress] {
            let a = admin_of(&pool, Ok(answer), None);
            assert_eq!(wrong(a.invoke(given("f2", BOB)).await.unwrap()).0, FIELD_USER);
        }
        let silent = admin_of(&pool, Err(Error::unavailable("away")), None);
        assert_eq!(
            silent.invoke(given("f2", BOB)).await.unwrap_err().status,
            Status::Unavailable
        );
        run(&pool, "SELECT giftcards.close_cards($1)", BOB).await;
        assert_eq!(wrong(a.invoke(given("f2", BOB)).await.unwrap()).0, FIELD_USER);
    })
    .await;
}

#[tokio::test]
async fn the_list_finds_cards_by_state_number_and_owner() {
    on_own_database(async |pool| {
        let a = admin(&pool);
        let (waiting, _) = coded(&pool, "1", 100).await;
        let active = owned(&pool, "2", ANN, 100).await;
        let blocked = owned(&pool, "3", ANN, 100).await;
        let closed = owned(&pool, "4", BOB, 100).await;
        run(
            &pool,
            "UPDATE giftcards.cards SET blocked_at = now() WHERE id = $1",
            &blocked,
        )
        .await;
        run(&pool, "SELECT giftcards.close_cards($1)", BOB).await;
        let list = async |tab: Option<&str>, search: Option<&str>| {
            let query = PanelQuery {
                module: MODULE.into(),
                contribution: CARDS.into(),
                entity: None,
                search: search.map(Into::into),
                cursor: None,
                before: None,
                queue_state: tab.map(Into::into),
                range: None,
                params: Default::default(),
                refs: Vec::new(),
            };
            let Primitive::WorkQueue(queue) = a.panel(query).await.unwrap().primitive else {
                panic!("a list");
            };
            let counts: Vec<u64> = queue.states.iter().map(|s| s.count).collect();
            assert_eq!(counts, [1, 1, 1, 1, 4]);
            queue.items.into_iter().map(|i| i.id).collect::<Vec<_>>()
        };
        for (tab, id) in [
            ("active", &active),
            ("waiting", &waiting),
            ("blocked", &blocked),
            ("closed", &closed),
        ] {
            assert_eq!(list(Some(tab), None).await, std::slice::from_ref(id), "{tab}");
        }
        assert_eq!(list(None, None).await, std::slice::from_ref(&active));
        assert_eq!(list(None, Some(ANN)).await, [blocked.clone(), active]);
        let number: String = sqlx::query_scalar("SELECT number FROM giftcards.cards WHERE id = $1")
            .bind(&blocked)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(list(None, Some(&number)).await, [blocked]);
        let shown = panel(&a, SETTINGS, None, None).await;
        assert!(shown.banner.unwrap().text.contains(SHOP_BASE_URL_ENV));
    })
    .await;
}
