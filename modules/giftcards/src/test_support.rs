use std::sync::Arc;

use accountsapi::{Contacts, UserContact};
use async_trait::async_trait;
use controlplane::{
    EntityRef, FormSpec, InvokeCall, InvokeOutcome, PanelBody, PanelQuery, PrepareCall, Provider, Then,
};
use giftcardsapi::{AddedCard, Card, Cards};
use opsapi::{Error, Identity};
use sqlx::PgPool;
use testdb::test_pool;

use crate::admin::{GiftcardsAdmin, FIELD_VALUE, MODULE};
use crate::making::{make_card, Making, NewCard, Origin};
use crate::Service;

pub(crate) const ANN: &str = "00000000-0000-4000-8000-00000000000a";
pub(crate) const BOB: &str = "00000000-0000-4000-8000-00000000000b";

/// An empty database with the tables of the module and gift cards switched on, dropped after the test.
pub(crate) async fn on_own_database(test: impl AsyncFnOnce(PgPool)) {
    let Some(shared) = test_pool().await else { return };
    let database: String = sqlx::query_scalar("SELECT 'giftcards_test_' || replace(gen_random_uuid()::text, '-', '')")
        .fetch_one(&shared)
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {database}")))
        .execute(&shared)
        .await
        .unwrap();
    let options = testdb::dsn().parse::<sqlx::postgres::PgConnectOptions>().unwrap();
    let own = sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .connect_with(options.database(&database))
        .await
        .unwrap();
    for _ in 0..2 {
        crate::schema::ddl(&own).run().await.unwrap();
    }
    switch(&own, true).await;
    test(own.clone()).await;
    own.close().await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP DATABASE {database}")))
        .execute(&shared)
        .await
        .unwrap();
}

pub(crate) async fn switch(pool: &PgPool, on: bool) {
    sqlx::query(
        "INSERT INTO giftcards.settings (name, value, updated_by) \
         VALUES ('cards', jsonb_build_object('enabled', $1::boolean), 'test') \
         ON CONFLICT (name) DO UPDATE SET value = EXCLUDED.value, version = settings.version + 1",
    )
    .bind(on)
    .execute(pool)
    .await
    .unwrap();
}

/// An `accounts` that gives everybody the same answer.
pub(crate) struct Everybody(pub Result<UserContact, Error>);

#[async_trait]
impl Contacts for Everybody {
    async fn contact_of(&self, _: String) -> Result<UserContact, Error> {
        self.0.clone()
    }
}

/// Somebody with an email address who did not prove it is theirs.
pub(crate) fn contact(guest: Option<bool>) -> UserContact {
    UserContact::Address {
        email: "a@shop.test".into(),
        verified: false,
        language: "pl".into(),
        guest,
    }
}

pub(crate) fn service_of(pool: &PgPool, answer: Result<UserContact, Error>) -> Service {
    let contacts: Arc<dyn Contacts> = Arc::new(Everybody(answer));
    let transport = asyncevents::testing::transport(pool.clone());
    Service {
        pool: pool.clone(),
        contacts: Arc::new(contacts.into()),
        pages: Default::default(),
        charges: Default::default(),
        bus: Arc::new(bus::Bus::with_transport(transport.handle())),
        shop: None,
    }
}

pub(crate) fn service(pool: &PgPool) -> Service {
    service_of(pool, Ok(contact(Some(false))))
}

pub(crate) fn issued<'a>(key: &'a str, user_id: Option<&'a str>, value: i64) -> NewCard<'a> {
    NewCard {
        key,
        user_id,
        origin: Origin::Issued,
        currency: "PLN",
        value,
        reason: Some("a complaint"),
        made_by: Some("an operator"),
    }
}

/// Makes the card and commits.
pub(crate) async fn make(pool: &PgPool, card: &NewCard<'_>) -> Making {
    let mut tx = pool.begin().await.unwrap();
    let made = make_card(&mut tx, card).await.unwrap();
    tx.commit().await.unwrap();
    made
}

/// The id and the code of a new card that waits for somebody.
pub(crate) async fn coded(pool: &PgPool, key: &str, value: i64) -> (String, String) {
    match make(pool, &issued(key, None, value)).await {
        Making::Made {
            card_id,
            code: Some(code),
        } => (card_id, code.text()),
        other => panic!("{other:?}"),
    }
}

/// The id of a new card of the account.
pub(crate) async fn owned(pool: &PgPool, key: &str, user: &str, value: i64) -> String {
    match make(pool, &issued(key, Some(user), value)).await {
        Making::Made { card_id, code: None } => card_id,
        other => panic!("{other:?}"),
    }
}

pub(crate) async fn add(pool: &PgPool, user: &str, code: &str) -> Result<AddedCard, Error> {
    service(pool).add_card(Identity::user(user), code.into()).await
}

/// The word a refusal starts with.
pub(crate) fn word<T: std::fmt::Debug>(answer: Result<T, Error>) -> String {
    let refusal = answer.unwrap_err();
    refusal.msg.split(':').next().unwrap().to_owned()
}

pub(crate) async fn mine(pool: &PgPool, user: &str) -> Vec<Card> {
    let mine = service(pool).my_cards(Identity::user(user)).await.unwrap();
    mine.cards.expect("switched on")
}

pub(crate) async fn run(pool: &PgPool, sql: &'static str, card: &str) {
    sqlx::query(sql).bind(card).execute(pool).await.unwrap();
}

/// Adds a line to the ledger as an order does.
pub(crate) async fn movement(pool: &PgPool, card: &str, key: &str, amount: i64, order: Option<&str>) -> bool {
    sqlx::query("SELECT giftcards.add_movement($1, $2, 'paid', $3, $4, NULL, NULL)")
        .bind(card)
        .bind(key)
        .bind(amount)
        .bind(order)
        .execute(pool)
        .await
        .is_ok()
}

/// What is on the card, after checking that its ledger adds up to it.
pub(crate) async fn balance(pool: &PgPool, card: &str) -> i64 {
    let (balance, sum): (i64, i64) = sqlx::query_as(
        "SELECT c.balance, (SELECT COALESCE(sum(m.amount), 0)::bigint FROM giftcards.movements m WHERE m.card_id = c.id) \
           FROM giftcards.cards c WHERE c.id = $1",
    )
    .bind(card)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(balance, sum, "the ledger of {card}");
    balance
}

pub(crate) fn admin_of(pool: &PgPool, answer: Result<UserContact, Error>, shop: Option<&str>) -> GiftcardsAdmin {
    let svc = service_of(pool, answer);
    GiftcardsAdmin {
        pool: svc.pool,
        contacts: svc.contacts,
        bus: svc.bus,
        shop: shop.map(|shop| shop.parse().unwrap()),
    }
}

pub(crate) fn admin(pool: &PgPool) -> GiftcardsAdmin {
    admin_of(pool, Ok(contact(Some(false))), None)
}

pub(crate) fn zloty(amount: &str) -> (&'static str, String) {
    let value = serde_json::json!({ "amount": amount, "currency": "PLN" });
    (FIELD_VALUE, value.to_string())
}

/// The submit of a form that was opened at `revision`; `form` is the id of the form.
pub(crate) fn submit(
    action: &str,
    item: Option<&str>,
    revision: u64,
    form: &str,
    input: &[(&str, String)],
) -> InvokeCall {
    InvokeCall {
        module: MODULE.into(),
        action: action.into(),
        entity: None,
        input: input.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect(),
        expected_revision: Some(revision),
        reason: Some("a complaint".into()),
        operator: "ola".into(),
        item: item.map(Into::into),
        items: Vec::new(),
        request_id: Some(form.into()),
    }
}

/// The form an operator opens.
pub(crate) async fn open(admin: &GiftcardsAdmin, action: &str, item: Option<&str>) -> FormSpec {
    let call = PrepareCall {
        module: MODULE.into(),
        action: action.into(),
        entity: None,
        item: item.map(Into::into),
        items: Vec::new(),
        operator: "ola".into(),
    };
    let Then::Form(form) = admin.prepare(call).await.unwrap() else {
        panic!("{action} opens a form");
    };
    assert_eq!(controlplane::form_spec_errors(&form), [""; 0]);
    form
}

/// A panel of the page of the card, or of the list without one.
pub(crate) async fn panel(admin: &GiftcardsAdmin, id: &str, card: Option<&str>, search: Option<&str>) -> PanelBody {
    let query = PanelQuery {
        module: MODULE.into(),
        contribution: id.into(),
        entity: card.map(|id| EntityRef {
            kind: "gift_card".into(),
            id: id.into(),
        }),
        search: search.map(Into::into),
        cursor: None,
        before: None,
        queue_state: None,
        range: None,
        params: Default::default(),
        refs: Vec::new(),
    };
    admin.panel(query).await.unwrap()
}

/// The field a form was refused for, with why.
pub(crate) fn wrong(outcome: InvokeOutcome) -> (String, String) {
    match outcome {
        InvokeOutcome::FieldErrors(errors) if errors.len() == 1 => errors.into_iter().next().unwrap(),
        other => panic!("expected one field error, got {other:?}"),
    }
}
