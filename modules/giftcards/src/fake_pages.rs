//! The pages of `payments` as a test wants them, and a shop that sells cards on them.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use accountsapi::UserContact;
use async_trait::async_trait;
use giftcardsapi::{NewPurchase, Purchase, Sales as _};
use opsapi::{Error, Identity};
use paymentsapi::{Charges, ClosePageAnswer, NewPage, Page, PageAnswer, PageState, Pages};
use paymentsevents::{ChargeChange, ChargeChanged, ChargeReversed};
use sqlx::PgPool;

use crate::fake_charges::FakeCharges;
use crate::issuing::tests::{take_mails, with_log};
use crate::test_support::service_of;
use crate::Service;

pub(crate) const EVA: &str = "eva@mail.example";

#[derive(Default)]
pub(crate) struct FakePages {
    pages: Mutex<BTreeMap<String, Page>>,
    /// The page is opened and nobody hears of it.
    pub(crate) loses_answers: AtomicBool,
    /// What a call is answered without opening a page.
    pub(crate) refuses: Mutex<Option<Result<PageAnswer, Error>>>,
}

impl FakePages {
    pub(crate) fn becomes(&self, key: &str, state: PageState) {
        let mut pages = self.pages.lock().unwrap();
        let page = pages.get_mut(key).expect("a page");
        *page = Page {
            state,
            url: None,
            ..page.clone()
        };
    }

    pub(crate) fn keys(&self) -> Vec<String> {
        self.pages.lock().unwrap().keys().cloned().collect()
    }

    fn answer<T>(&self, answer: T) -> Result<T, Error> {
        match self.loses_answers.load(Ordering::SeqCst) {
            true => Err(Error::unavailable("lost")),
            false => Ok(answer),
        }
    }
}

#[async_trait]
impl Pages for FakePages {
    async fn open_page(&self, new: NewPage) -> Result<PageAnswer, Error> {
        assert_eq!(
            (new.caller.as_str(), new.email.as_str()),
            ("giftcards", "buyer@shop.test")
        );
        assert!(!new.title.contains(EVA), "{}", new.title);
        if let Some(refusal) = self.refuses.lock().unwrap().clone() {
            return refusal;
        }
        let page = Page {
            id: format!("charge of {}", new.key),
            state: PageState::Open,
            url: Some(format!("https://pay.example/{}", new.key)),
            closing: false,
            amount: new.amount,
            currency: new.currency,
            provider: "fake".into(),
        };
        let page = self.pages.lock().unwrap().entry(new.key).or_insert(page).clone();
        self.answer(PageAnswer::Page(page))
    }

    async fn page_by_key(&self, _: String, key: String) -> Result<Option<Page>, Error> {
        let page = self.pages.lock().unwrap().get(&key).cloned();
        self.answer(page)
    }

    async fn close_page(&self, _: String, _: String) -> Result<ClosePageAnswer, Error> {
        unreachable!("giftcards closes no page")
    }
}

pub(crate) struct Shop {
    pub(crate) svc: Service,
    pub(crate) pages: Arc<FakePages>,
    pub(crate) charges: Arc<FakeCharges>,
}

pub(crate) fn buyer(verified: bool) -> UserContact {
    UserContact::Address {
        email: "buyer@shop.test".into(),
        verified,
        language: "pl".into(),
        guest: Some(false),
    }
}

/// A shop that sells cards of 50 and 100 PLN and of anything from 10 to 20.
pub(crate) async fn shop(pool: &PgPool) -> Shop {
    with_log(pool).await;
    take_mails(pool).await;
    sqlx::query(
        "INSERT INTO giftcards.settings (name, value, updated_by) VALUES ('selling', \
         '{\"enabled\": true, \"amounts\": [5000, 10000], \"smallest\": 1000, \"largest\": 2000}', 'test')",
    )
    .execute(pool)
    .await
    .unwrap();
    let pages = Arc::new(FakePages::default());
    let wired: Arc<dyn Pages> = pages.clone();
    let charges = Arc::new(FakeCharges::default());
    let refunding: Arc<dyn Charges> = charges.clone();
    Shop {
        svc: Service {
            pages: Arc::new(wired.into()),
            charges: Arc::new(refunding.into()),
            shop: Some("https://shop.example/kovan".parse().unwrap()),
            ..service_of(pool, Ok(buyer(true)))
        },
        pages,
        charges,
    }
}

/// The day so many days from today, as the shop writes it.
pub(crate) async fn day(pool: &PgPool, ahead: i32) -> String {
    sqlx::query_scalar("SELECT to_char((now() AT TIME ZONE 'Europe/Warsaw')::date + $1, 'YYYY-MM-DD')")
        .bind(ahead)
        .fetch_one(pool)
        .await
        .unwrap()
}

pub(crate) fn key(n: u8) -> String {
    format!("00000000-0000-4000-8000-0000000001{n:02}")
}

pub(crate) async fn for_eva(pool: &PgPool, ahead: i32) -> NewPurchase {
    NewPurchase {
        amount: 5_000,
        currency: "PLN".into(),
        recipient_email: " Eva@mail.example".into(),
        recipient_name: "Eva".into(),
        message: "All the best!\r\nAnn".into(),
        day: day(pool, ahead).await,
        language: "pl".into(),
        return_url: "https://shop.example/back".into(),
    }
}

impl Shop {
    pub(crate) async fn buy(&self, user: &str, n: u8, purchase: &NewPurchase) -> Result<Purchase, Error> {
        self.svc.buy_card(Identity::user(user), key(n), purchase.clone()).await
    }

    pub(crate) async fn one(&self, user: &str, id: &str) -> Option<Purchase> {
        let found = self.svc.purchase(Identity::user(user), id.into()).await;
        found.unwrap().purchase
    }

    /// The payment of a purchase of 50 PLN is told.
    pub(crate) async fn paid(&self, id: &str) {
        self.told(&charge(id)).await;
    }

    pub(crate) async fn told(&self, change: &ChargeChanged) {
        let mut tx = self.svc.pool.begin().await.unwrap();
        crate::selling::charge_changed(&mut tx, change).await.unwrap();
        tx.commit().await.unwrap();
    }

    pub(crate) async fn deleted(&self, user: &str) {
        let mut tx = self.svc.pool.begin().await.unwrap();
        crate::selling::forget_purchases(&mut tx, user).await.unwrap();
        tx.commit().await.unwrap();
    }

    pub(crate) async fn money_told(&self, change: &ChargeReversed) {
        let mut tx = self.svc.pool.begin().await.unwrap();
        crate::returning::charge_reversed(&mut tx, change).await.unwrap();
        tx.commit().await.unwrap();
    }

    /// Bought, paid and sent; the id.
    pub(crate) async fn sent(&self, user: &str, n: u8) -> String {
        let id = self.bought(user, n, 0).await;
        self.due(&id).await;
        self.svc.send_due().await.unwrap();
        id
    }

    pub(crate) async fn card_of(&self, id: &str) -> String {
        let card = sqlx::query_scalar("SELECT card_id FROM giftcards.purchases WHERE id = $1").bind(id);
        card.fetch_one(&self.svc.pool).await.unwrap()
    }

    /// The job asks `payments` about the money of every sale that was taken back.
    pub(crate) async fn returns_pass(&self) -> Result<(), Error> {
        let sql = "UPDATE giftcards.sale_returns SET due_at = now() WHERE state = 'waiting' AND $1 <> ''";
        crate::test_support::run(&self.svc.pool, sql, "all").await;
        self.svc.give_money_back().await
    }

    /// The state and the last error of the return of a sale.
    pub(crate) async fn money(&self, id: &str) -> (String, Option<String>) {
        let sql = "SELECT state, last_error FROM giftcards.sale_returns WHERE purchase_id = $1";
        sqlx::query_as(sql).bind(id).fetch_one(&self.svc.pool).await.unwrap()
    }

    /// Bought and paid for a day so far ahead; the id.
    pub(crate) async fn bought(&self, user: &str, n: u8, ahead: i32) -> String {
        let id = self
            .buy(user, n, &for_eva(&self.svc.pool, ahead).await)
            .await
            .unwrap()
            .id;
        self.paid(&id).await;
        id
    }

    /// The time of the job for the purchase has come.
    pub(crate) async fn due(&self, id: &str) {
        let sql = "UPDATE giftcards.purchases SET due_at = now() - interval '1 minute' WHERE id = $1";
        crate::test_support::run(&self.svc.pool, sql, id).await;
    }
}

pub(crate) fn charge(id: &str) -> ChargeChanged {
    ChargeChanged {
        charge_id: format!("charge of {id}"),
        caller: "giftcards".into(),
        key: id.into(),
        user_id: "whoever".into(),
        change: ChargeChange::Succeeded,
        provider: "fake".into(),
        amount: 5_000,
        currency: "PLN".into(),
    }
}
