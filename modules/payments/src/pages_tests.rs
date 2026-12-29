use std::sync::atomic::Ordering;

use paymentsapi::{ChargeAnswer, ChargeState as Stands, Charges, RefundAnswer};
use serde_json::json;
use sqlx::PgPool;
use testdb::test_pool;

use super::*;
use crate::border::{PaymentProvider, WebhookEvent, WebhookFact};
use crate::charges::tests::support::{world, Fate, World};
use crate::pretended::Card;
use crate::registry::tests::account;
use crate::secrets::Saved;
use crate::settings::save_setting;
use crate::test_support::unique;
use crate::webhooks::HELD_CHARGE_SQL;

const EMAIL: &str = "ann@mail.example";

struct Till {
    w: World,
    paging: Arc<Paging>,
}

/// A provider of its own that is the current one.
async fn till(pool: &PgPool) -> Till {
    let w = world(pool, Card::Good).await;
    let paging = w.paging();
    let r = &paging.registry;
    for (name, value) in [
        (&r.current_setting, json!(w.name)),
        (&r.origins_setting, json!(["https://shop.test"])),
    ] {
        assert!(save_setting(pool, name, &value, None, "ann").await.unwrap());
    }
    Till { w, paging }
}

impl Till {
    fn new_page(&self, key: &str) -> NewPage {
        NewPage {
            caller: self.w.name.into(),
            key: key.into(),
            user_id: self.w.user.clone(),
            amount: 1299,
            currency: "PLN".into(),
            title: "Gift card".into(),
            email: EMAIL.into(),
            language: "pl".into(),
            return_url: "https://shop.test/cards".into(),
        }
    }

    async fn ask(&self, key: &str) -> Page {
        match self.paging.open_page(self.new_page(key)).await.unwrap() {
            PageAnswer::Page(page) => page,
            other => panic!("{other:?}"),
        }
    }

    async fn no_answer(&self, key: &str, fate: Fate) {
        self.w.provider.page_fates.lock().unwrap().push_back(fate);
        let error = self.paging.open_page(self.new_page(key)).await.unwrap_err();
        assert_eq!(error.status, Status::Unavailable);
        assert!(!error.msg.starts_with(NO_PROVIDER));
    }

    async fn read(&self, key: &str) -> Page {
        let page = self.paging.page_by_key(self.w.name.into(), key.into()).await;
        page.unwrap().expect("a page under the key")
    }

    /// Whether it is certain, and how the page stands.
    async fn close(&self, key: &str) -> (bool, PageState) {
        match self.paging.close_page(self.w.name.into(), key.into()).await.unwrap() {
            ClosePageAnswer::Ended(page) => (true, page.state),
            ClosePageAnswer::Asked(page) => {
                assert!(page.closing && page.url.is_none(), "{page:?}");
                (false, page.state)
            }
            ClosePageAnswer::NoSuchPage => panic!("no page under {key}"),
        }
    }

    /// The person pays on the page; the payment, when the page took one.
    async fn pay(&self, page: &Page, card: Card) -> Option<HeldCharge> {
        let pay = "SELECT payments.fake_pay_page(ref, $2)::text FROM payments.fake_pages WHERE page_id = $1";
        let paid = sqlx::query(pay).bind(&page.id).bind(card.word());
        paid.execute(&self.w.pool).await.unwrap();
        let payment = "SELECT payment_ref FROM payments.fake_pages WHERE page_id = $1";
        let payment: Option<String> = sqlx::query_scalar(payment)
            .bind(&page.id)
            .fetch_one(&self.w.pool)
            .await
            .unwrap();
        let payment_ref = payment?;
        let query = crate::border::ChargeQuery::Payment { payment_ref };
        self.w.provider.fake.find_charge(&query).await.unwrap()
    }

    async fn change(&self, sql: &'static str, page: &Page) {
        sqlx::query(sql).bind(&page.id).execute(&self.w.pool).await.unwrap();
    }

    /// Half a minute later, for a payment that was undecided.
    async fn decided(&self, held: &HeldCharge) {
        self.w.provider.fake.age_payment(&held.payment_ref).await;
    }

    /// The job, with every page due that waits for anything; how many it asked about.
    async fn run(&self) -> usize {
        sqlx::query(
            "UPDATE payments.pages SET next_ask_at = now(), leased_until = '-infinity' \
              WHERE caller = $1 AND next_ask_at < 'infinity' AND state <> 'opening'",
        )
        .bind(self.w.name)
        .execute(&self.w.pool)
        .await
        .unwrap();
        self.paging.ask_due().await.unwrap()
    }

    /// The charge under the key is the page, paid, and was told once.
    async fn is_charged(&self, key: &str, page: &Page) {
        let charge = self.w.read(key).await;
        assert_eq!((charge.state, &charge.id), (Stands::Succeeded, &page.id));
        assert_eq!((charge.method_id.as_str(), charge.amount), ("", 1299));
        assert_eq!(self.w.told(key).await, ["succeeded"]);
        assert_eq!(self.read(key).await.state, PageState::Paid);
    }

    async fn no_charge(&self, key: &str) {
        let charge = self.w.charging.charge_by_key(self.w.name.into(), key.into()).await;
        assert_eq!(charge.unwrap(), None);
        assert!(self.w.told(key).await.is_empty());
    }

    /// The word for the operator, and whether anything of the person is still kept.
    async fn kept(&self, key: &str) -> (Option<String>, bool) {
        sqlx::query_as(
            "SELECT attention, coalesce(email, return_url) IS NOT NULL FROM payments.pages WHERE caller = $1 AND key = $2",
        )
        .bind(self.w.name)
        .bind(key)
        .fetch_one(&self.w.pool)
        .await
        .unwrap()
    }

    async fn holds(&self, mark: &str, payment_ref: &str) -> bool {
        sqlx::query_scalar(HELD_CHARGE_SQL)
            .bind(self.w.name)
            .bind("a")
            .bind("test")
            .bind(mark)
            .bind(payment_ref)
            .fetch_one(&self.w.pool)
            .await
            .unwrap()
    }

    async fn keep(&self, fact: WebhookFact) {
        let event = WebhookEvent {
            event_id: unique(&self.w.pool).await,
            fact,
        };
        let kept = crate::facts::keep(&self.w.pool, self.w.name, &account("a", Mode::Test), &event).await;
        assert!(kept.unwrap());
    }
}

#[tokio::test]
async fn a_page_asked_for_twice_at_once_is_one_page_and_one_paid_charge() {
    let Some(pool) = test_pool().await else { return };
    let t = till(&pool).await;
    let (page, again) = tokio::join!(t.ask("k"), t.ask("k"));
    assert_eq!(page, again);
    assert_eq!((page.state, page.closing), (PageState::Open, false));
    let url = page.url.clone().unwrap();
    assert!(url.starts_with("/payments/pretended/ppag_"), "{url}");
    assert_eq!(t.kept("k").await, (None, false), "the email went to the provider");
    for change in [
        |p: &mut NewPage| p.amount = 1300,
        |p: &mut NewPage| p.currency = "EUR".into(),
        |p: &mut NewPage| p.user_id = "somebody".into(),
    ] {
        let mut other = t.new_page("k");
        change(&mut other);
        assert_eq!(t.paging.open_page(other).await.unwrap(), PageAnswer::OtherContents);
    }
    assert_eq!(t.read("k").await, page);
    t.no_charge("k").await;

    let held = t.pay(&page, Card::Good).await.unwrap();
    assert_eq!(held.charge_id.as_ref(), Some(&page.id), "marked from the start");
    let (paid, _, asked) = tokio::join!(t.read("k"), t.run(), t.read("k"));
    assert!([paid.state, asked.state].contains(&PageState::Paid));
    t.is_charged("k", &page).await;
    assert_eq!(t.run().await, 0, "nothing is asked about it any more");
    let after = t.ask("k").await;
    assert_eq!((after.state, after.url), (PageState::Paid, None));
    assert_eq!(t.close("k").await, (true, PageState::Paid));
    t.is_charged("k", &page).await;
}

#[tokio::test]
async fn a_page_whose_answer_was_lost_is_opened_by_the_same_request_again() {
    let Some(pool) = test_pool().await else { return };
    let t = till(&pool).await;
    t.no_answer("k", Fate::RequestLost).await;
    t.no_answer("k", Fate::AnswerLost).await;
    let waiting = t.read("k").await;
    assert_eq!((waiting.state, waiting.url), (PageState::Open, None));
    let page = t.ask("k").await;
    assert!(page.url.is_some());
    {
        let sent = t.w.provider.pages_sent.lock().unwrap();
        assert!(sent.len() == 3 && sent.iter().all(|request| *request == sent[0]));
        assert_eq!((sent[0].email.as_str(), &sent[0].page_id), (EMAIL, &page.id));
    }
    let there: i64 = sqlx::query_scalar("SELECT count(*) FROM payments.fake_pages WHERE page_id = $1")
        .bind(&page.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(there, 1);

    t.w.provider.page_fates.lock().unwrap().push_back(Fate::Refused);
    assert_eq!(t.ask("refused").await.state, PageState::NotOpened);
    assert_eq!(t.ask("refused").await.state, PageState::NotOpened, "it stays so");
    assert_eq!(t.kept("refused").await, (None, false));

    t.no_answer("late", Fate::NotSent).await;
    let late = t.read("late").await;
    t.change("UPDATE payments.pages SET next_ask_at = now() WHERE id = $1", &late)
        .await;
    t.run().await;
    assert_eq!(
        t.read("late").await.state,
        PageState::NotOpened,
        "nobody asked again in time"
    );
    assert_eq!(t.kept("late").await, (None, false));
}

#[tokio::test]
async fn a_closed_page_takes_no_payment_and_one_being_paid_still_becomes_a_charge() {
    let Some(pool) = test_pool().await else { return };
    let t = till(&pool).await;
    let page = t.ask("closed").await;
    assert_eq!(t.close("closed").await, (true, PageState::Closed));
    assert_eq!(t.pay(&page, Card::Good).await, None);
    assert_eq!(t.ask("closed").await.state, PageState::Closed);
    t.no_charge("closed").await;
    let nobody = t.paging.close_page(t.w.name.into(), "none".into()).await.unwrap();
    assert_eq!(nobody, ClosePageAnswer::NoSuchPage);

    let page = t.ask("paying").await;
    let held = t.pay(&page, Card::PendingFirst).await.unwrap();
    assert_eq!(t.close("paying").await, (false, PageState::Open));
    assert_eq!(t.run().await, 1);
    t.no_charge("paying").await;
    t.decided(&held).await;
    t.run().await;
    t.is_charged("paying", &page).await;

    let page = t.ask("away").await;
    t.w.provider.away.store(true, Ordering::SeqCst);
    assert_eq!(t.close("away").await, (false, PageState::Open));
    t.w.provider.away.store(false, Ordering::SeqCst);
    t.run().await;
    assert_eq!(t.pay(&page, Card::Good).await, None);
    assert_eq!(t.close("away").await, (true, PageState::Closed));
}

/// Closed while the provider opens it: nobody gets the address, and it is closed there too.
#[tokio::test]
async fn a_page_closed_while_it_is_opened_is_given_to_nobody() {
    let Some(pool) = test_pool().await else { return };
    let t = till(&pool).await;
    t.w.provider.holds.store(true, Ordering::SeqCst);
    let (opened, ()) = tokio::join!(t.ask("k"), async {
        t.w.provider.made.notified().await;
        assert_eq!(t.close("k").await, (true, PageState::Closed));
        t.w.provider.answer.notify_one();
    });
    assert_eq!((opened.state, &opened.url), (PageState::Closed, &None));
    assert_eq!(t.run().await, 1);
    assert_eq!(t.pay(&opened, Card::Good).await, None, "it is closed at the provider");
    assert_eq!(t.run().await, 0);
}

/// Money that comes after the page ended here counts, also when nobody but a webhook tells of it.
#[tokio::test]
async fn a_page_runs_out_and_one_paid_after_its_end_becomes_a_charge() {
    let Some(pool) = test_pool().await else { return };
    let t = till(&pool).await;
    let page = t.ask("k").await;
    t.change(
        "UPDATE payments.fake_pages SET expires_at = now() WHERE page_id = $1",
        &page,
    )
    .await;
    t.run().await;
    let ended = t.read("k").await;
    assert_eq!((ended.state, ended.url), (PageState::Expired, None));
    assert_eq!(t.pay(&page, Card::Good).await, None);
    t.no_charge("k").await;

    t.change(
        "UPDATE payments.fake_pages SET state = 'open', expires_at = now() + interval '1 hour' WHERE page_id = $1",
        &page,
    )
    .await;
    let held = t.pay(&page, Card::Good).await.unwrap();
    assert_eq!(t.run().await, 0, "it is over here");
    t.w.webhook(&held).await;
    assert_eq!(t.w.give_facts().await, 1, "the fact waits for the charge");
    assert_eq!(t.run().await, 1);
    t.is_charged("k", &page).await;
    assert_eq!(t.w.give_facts().await, 0);
}

#[tokio::test]
async fn the_pages_of_a_deleted_account_are_closed_and_a_paid_one_is_still_told() {
    let Some(pool) = test_pool().await else { return };
    let t = till(&pool).await;
    let (open, paying) = (t.ask("open").await, t.ask("paying").await);
    let held = t.pay(&paying, Card::PendingFirst).await.unwrap();
    t.no_answer("opening", Fate::RequestLost).await;
    assert!(t.kept("opening").await.1);
    for _ in 0..2 {
        let mut tx = pool.begin().await.unwrap();
        forget_person(&mut tx, &t.w.user).await.unwrap();
        tx.commit().await.unwrap();
    }
    assert_eq!(t.kept("opening").await, (None, false));
    assert_eq!(t.read("opening").await.state, PageState::Closed);
    t.run().await;
    assert_eq!(t.read("open").await.state, PageState::Closed);
    assert_eq!(t.pay(&open, Card::Good).await, None);
    let new = t.paging.open_page(t.new_page("new")).await.unwrap();
    assert_eq!(new, PageAnswer::AccountDeleted);

    t.decided(&held).await;
    t.run().await;
    t.is_charged("paying", &paying).await;
}

#[tokio::test]
async fn a_payment_of_another_amount_makes_no_charge_and_is_shown_to_the_operator() {
    let Some(pool) = test_pool().await else { return };
    let t = till(&pool).await;
    let page = t.ask("k").await;
    t.change("UPDATE payments.fake_pages SET amount = 5 WHERE page_id = $1", &page)
        .await;
    let held = t.pay(&page, Card::Good).await.unwrap();
    t.w.webhook(&held).await;
    t.run().await;
    t.no_charge("k").await;
    assert_eq!(t.read("k").await.state, PageState::Open);
    assert_eq!(t.kept("k").await.0.as_deref(), Some("other_payment"));
    assert_eq!(t.w.give_facts().await, 1, "the trace of the money stays");
}

/// Settled by the operator: nobody asks about it any more, whatever was under way or is told again.
#[tokio::test]
async fn a_page_whose_money_was_given_back_is_settled_for_good() {
    let Some(pool) = test_pool().await else { return };
    let t = till(&pool).await;
    let page = t.ask("k").await;
    assert!(!settle(&pool, &page.id, "ann").await.unwrap(), "it needs nobody");
    t.change("UPDATE payments.fake_pages SET amount = 5 WHERE page_id = $1", &page)
        .await;
    let held = t.pay(&page, Card::Good).await.unwrap();
    t.w.webhook(&held).await;
    t.run().await;
    let under_way = t.paging.by_key(t.w.name, "k").await.unwrap().unwrap();
    assert!(settle(&pool, &page.id, "ann").await.unwrap());
    assert!(!settle(&pool, &page.id, "ann").await.unwrap(), "once");
    t.paging.ask(&under_way).await.unwrap();
    assert_eq!(t.kept("k").await.0, None);
    assert_eq!(t.w.give_facts().await, 0, "the trace of the money is done with");
    t.w.webhook(&held).await;
    assert_eq!(t.w.give_facts().await, 0);
    assert_eq!(t.run().await, 0);
    assert_eq!(t.read("k").await.state, PageState::Closed);
    assert_eq!(t.close("k").await, (true, PageState::Closed));
    t.no_charge("k").await;
    assert_eq!(t.w.save_key("b", Some(1)).await, Saved::Done, "it holds no account");
}

/// The refund and the dispute are told first; both count once the charge is there, and it is refunded as any other.
#[tokio::test]
async fn a_refund_and_a_dispute_told_before_the_charge_count_when_it_is_made() {
    let Some(pool) = test_pool().await else { return };
    let t = till(&pool).await;
    let page = t.ask("k").await;
    let held = t.pay(&page, Card::Good).await.unwrap();
    let there = &t.w.provider.fake;
    let refund = there.refund_outside(&held.payment_ref, 100, "PLN").await;
    let dispute = there.open_dispute(&held.payment_ref, 200).await;
    assert!(t.holds(&page.id, &held.payment_ref).await, "ours by the mark");
    assert!(!t.holds("another", &held.payment_ref).await);
    t.keep(WebhookFact::Refund(refund)).await;
    t.keep(WebhookFact::Dispute(dispute.clone())).await;
    assert_eq!(t.w.give_facts().await, 2);

    t.run().await;
    let returns = async || while t.w.charging.next_return().await.unwrap() {};
    returns().await;
    assert_eq!(t.w.read("k").await.returned, Some(300));
    assert_eq!(t.w.give_facts().await, 0);
    returns().await;

    there
        .move_dispute(&dispute.dispute_ref, crate::border::DisputeState::Won)
        .await;
    let refund = |amount| {
        t.w.charging
            .refund_charge(t.w.name.into(), "k".into(), "back".into(), amount)
    };
    assert!(matches!(refund(1199).await.unwrap(), RefundAnswer::TooMuch { .. }));
    assert!(matches!(refund(900).await.unwrap(), RefundAnswer::Refund(_)));
    returns().await;
    assert_eq!(t.w.read("k").await.returned, Some(1000));
}

#[tokio::test]
async fn a_key_is_a_page_or_an_ordinary_charge_whichever_came_first() {
    let Some(pool) = test_pool().await else { return };
    let t = till(&pool).await;
    t.w.charge("charge").await;
    let page = t.paging.open_page(t.new_page("charge")).await.unwrap();
    assert_eq!(page, PageAnswer::OtherContents);
    t.ask("page").await;
    let charge = t.w.ask(t.w.new_charge("page")).await.unwrap();
    assert_eq!(charge, ChargeAnswer::OtherContents);
    for n in 0..8 {
        let key = format!("both-{n}");
        let (page, charge) = tokio::join!(t.paging.open_page(t.new_page(&key)), t.w.ask(t.w.new_charge(&key)));
        let made = (
            matches!(page.unwrap(), PageAnswer::Page(_)),
            matches!(charge.unwrap(), ChargeAnswer::Charge(_)),
        );
        assert!(made.0 != made.1, "{key}: {made:?}");
    }

    // An older process looks at no page.
    let page = t.ask("taken").await;
    sqlx::query("SELECT payments.make_charge_once($1, 'taken', $2, $3, 1299, 'PLN', 'SHOP 1', 1)")
        .bind(t.w.name)
        .bind(&t.w.user)
        .bind(&t.w.method)
        .execute(&pool)
        .await
        .unwrap();
    t.pay(&page, Card::Good).await.unwrap();
    t.run().await;
    assert_eq!(t.kept("taken").await.0.as_deref(), Some("key_taken"));
    assert_ne!(t.w.read("taken").await.id, page.id);
    assert!(t.w.told("taken").await.is_empty());
}

#[tokio::test]
async fn a_provider_without_pages_and_none_at_all_are_told_and_nothing_is_kept() {
    let Some(pool) = test_pool().await else { return };
    let t = till(&pool).await;
    let old = t.ask("old").await;
    t.w.provider.no_pages.store(true, Ordering::SeqCst);
    let ask = |key: &str| t.paging.open_page(t.new_page(key));
    assert_eq!(ask("k").await.unwrap(), PageAnswer::NotOffered);
    assert_eq!(t.ask("old").await, old, "one that is there is answered");
    let none = save_setting(&pool, &t.paging.registry.current_setting, &json!(null), Some(1), "ann");
    assert!(none.await.unwrap());
    let error = ask("k").await.unwrap_err();
    assert_eq!(error.status, Status::Unavailable);
    assert!(error.msg.starts_with(NO_PROVIDER), "{}", error.msg);
    let kept = t.paging.page_by_key(t.w.name.into(), "k".into()).await;
    assert_eq!(kept.unwrap(), None);
    let mut elsewhere = t.new_page("k");
    elsewhere.return_url = "https://evil.test/".into();
    let error = t.paging.open_page(elsewhere).await.unwrap_err();
    assert_eq!(error.status, Status::Invalid);
}

#[tokio::test]
async fn the_account_is_not_replaced_while_a_page_is_open_under_it() {
    let Some(pool) = test_pool().await else { return };
    let t = till(&pool).await;
    t.ask("k").await;
    let open = Saved::StillOpen("a payment page that has not ended".into());
    assert_eq!(t.w.save_key("b", Some(1)).await, open);
    assert_eq!(t.close("k").await, (true, PageState::Closed));
    assert_eq!(t.w.save_key("b", Some(1)).await, Saved::Done);
}
