use std::sync::Arc;

use accountsapi::{Contacts, UserContact};
use async_trait::async_trait;
use giftcardsapi::{AddedCard, Card, Cards};
use opsapi::{Error, Identity};
use sqlx::PgPool;
use testdb::test_pool;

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
    Service {
        pool: pool.clone(),
        contacts: Arc::new(contacts.into()),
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
