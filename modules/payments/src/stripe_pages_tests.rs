use std::sync::atomic::{AtomicI32, Ordering};

use bus::Bus;
use opsapi::Status;
use outbound::testing::Reply;
use paymentsapi::{
    ChargeState as Stands, Charges, ClosePageAnswer, NewPage, Page, PageAnswer, PageState, Pages, RefundAnswer,
};
use serde_json::json;
use sqlx::PgPool;
use stripewire::form;
use testdb::test_pool;

use super::super::charges::tests::{intent, list, lost, ok, with, world, World};
use super::super::tests::*;
use super::*;
use crate::pages::Paging;
use crate::settings::save_setting;
use crate::webhooks::Received;

const CREATE: &str = "POST /v1/checkout/sessions";
const READ: &str = "GET /v1/checkout/sessions/cs_1?expand%5B%5D=payment_intent";
const EXPIRE: &str = "POST /v1/checkout/sessions/cs_1/expire";

fn request() -> PayPageRequest {
    PayPageRequest {
        page_id: "p-1".into(),
        amount: 1299,
        currency: "PLN".into(),
        title: "Karta podarunkowa".into(),
        email: "a@shop.test".into(),
        language: "pl".into(),
        return_url: "https://shop.test/cards?a=1#/x".into(),
        expires_at: 1_900_000_000,
    }
}

fn opened(url: &str) -> Value {
    json!({"id": "cs_1", "mode": "payment", "status": "open", "payment_intent": null, "url": url})
}

fn session(status: &str, payment: Value) -> Value {
    json!({"id": "cs_1", "mode": "payment", "status": status, "payment_intent": payment, "url": null})
}

fn paid() -> PayPageState {
    PayPageState::Paid(HeldCharge {
        payment_ref: "pi_1".into(),
        charge_id: Some("p-1".into()),
        amount: 1299,
        currency: "PLN".into(),
        state: ChargeState::Succeeded,
    })
}

#[tokio::test]
async fn a_page_is_the_same_marked_request_every_time_and_names_no_order() {
    let (rx, _, p) = double().await;
    assert!(p.offers_pages());
    for _ in 0..2 {
        answers(&rx, [opened(PAGE)]);
        let page = p.open_page(&request()).await.unwrap();
        assert_eq!((page.page_ref.as_str(), page.url.as_str()), ("cs_1", PAGE));
    }
    let back = request().return_url;
    let expected = [
        ("mode", "payment"),
        ("line_items[0][quantity]", "1"),
        ("line_items[0][price_data][currency]", "pln"),
        ("line_items[0][price_data][unit_amount]", "1299"),
        ("line_items[0][price_data][product_data][name]", "Karta podarunkowa"),
        ("customer_email", "a@shop.test"),
        ("locale", "pl"),
        ("success_url", &back),
        ("cancel_url", &back),
        ("expires_at", "1900000000"),
        ("adaptive_pricing[enabled]", "false"),
        ("metadata[payments_charge]", "p-1"),
        ("payment_intent_data[metadata][payments_charge]", "p-1"),
    ];
    let expected = form(&expected.map(|(key, value)| (key, value.to_owned())));
    assert_eq!(asked(&rx), [CREATE; 2]);
    for sent in rx.received() {
        assert_eq!(String::from_utf8(sent.body.clone()).unwrap(), expected);
        assert_eq!(sent.header("idempotency-key"), Some("payments-page-p-1"));
        assert_eq!(sent.header("stripe-version"), Some("2024-11-20.acacia"));
    }
}

#[tokio::test]
async fn a_page_that_is_not_opened_says_whether_the_request_is_worth_repeating() {
    let (rx, _, p) = double().await;
    let invalid = "invalid_request_error";
    let elsewhere = opened("https://pay.shop.test/c");
    for (what, reply, expected) in [
        ("too little", error(400, invalid, "amount_too_small"), "refused"),
        ("under half an hour is left", error(400, invalid, ""), "refused"),
        (
            "an email it does not take",
            error(400, invalid, "email_invalid"),
            "refused",
        ),
        ("another domain", ok(elsewhere), "refused"),
        ("no address", ok(json!({"id": "cs_1", "url": null})), "stuck"),
        ("an outage", error(500, "api_error", ""), "stuck"),
        ("lost", lost(), "unclear"),
        (
            "the first at work",
            error(409, invalid, "idempotency_key_in_use"),
            "unclear",
        ),
        ("too many", error(429, invalid, "rate_limit"), "not sent"),
        ("no right", error(403, invalid, ""), "not sent"),
    ] {
        rx.reply(reply);
        assert_eq!(class(p.open_page(&request()).await), expected, "{what}");
    }
    let before = rx.received().len();
    let other_units = PayPageRequest {
        currency: "ISK".into(),
        ..request()
    };
    assert_eq!(class(p.open_page(&other_units).await), "refused");
    assert_eq!(rx.received().len(), before, "nothing is sent");
}

#[tokio::test]
async fn a_page_tells_how_its_payment_stands() {
    use PayPageState::*;
    let (rx, _, p) = double().await;
    let declined = || {
        let error = json!({"code": "authentication_required"});
        with(
            intent("p-1", "requires_payment_method"),
            json!({ "last_payment_error": error }),
        )
    };
    for (what, session, expected) in [
        ("untouched", session("open", json!(null)), Open),
        ("a declined card", session("open", declined()), Open),
        ("at the bank", session("open", intent("p-1", "requires_action")), Open),
        ("paid just now", session("open", intent("p-1", "succeeded")), paid()),
        ("paid", session("complete", intent("p-1", "succeeded")), paid()),
        ("paid later", session("complete", intent("p-1", "processing")), Open),
        ("a later no", session("complete", declined()), Ended),
        ("cancelled", session("complete", intent("p-1", "canceled")), Ended),
        ("run out", session("expired", json!(null)), Ended),
        (
            "run out at the bank",
            session("expired", intent("p-1", "requires_action")),
            Ended,
        ),
        (
            "run out and paid",
            session("expired", intent("p-1", "succeeded")),
            paid(),
        ),
        (
            "run out undecided",
            session("expired", intent("p-1", "processing")),
            Open,
        ),
    ] {
        answers(&rx, [session]);
        assert_eq!(p.page_state("cs_1").await, Ok(expected), "{what}");
    }
    assert!(asked(&rx).iter().all(|a| a == READ), "{:?}", asked(&rx));
    let of_another = |key: &str, value: &str| with(session("open", json!(null)), json!({ key: value }));
    for unread in [
        session("complete", json!(null)),
        session("complete", json!("pi_1")),
        session("complete", intent("p-1", "paused")),
        session("paused", json!(null)),
        of_another("id", "cs_2"),
        of_another("mode", "setup"),
    ] {
        let told = unread.to_string();
        answers(&rx, [unread]);
        assert_eq!(class(p.page_state("cs_1").await), "unclear", "{told}");
    }
}

#[tokio::test]
async fn a_page_that_cannot_be_closed_tells_how_it_stands() {
    let (rx, _, p) = double().await;
    let refused = || error(400, "invalid_request_error", "");
    for (what, replies, expected) in [
        (
            "closed",
            vec![ok(session("expired", json!(null)))],
            Ok(PayPageState::Ended),
        ),
        (
            "closed before",
            vec![refused(), ok(session("expired", json!(null)))],
            Ok(PayPageState::Ended),
        ),
        (
            "being paid",
            vec![refused(), ok(session("complete", intent("p-1", "processing")))],
            Ok(PayPageState::Open),
        ),
        (
            "paid",
            vec![refused(), ok(session("complete", intent("p-1", "succeeded")))],
            Ok(paid()),
        ),
        ("in doubt", vec![refused(), Reply::status(500)], Err("unclear")),
        ("an outage", vec![Reply::status(500)], Err("unclear")),
        ("lost", vec![lost()], Err("unclear")),
    ] {
        replies.into_iter().for_each(|reply| rx.reply(reply));
        let answer = p.close_page("cs_1").await;
        assert_eq!(answer.map_err(|e| class::<()>(Err(e))), expected, "{what}");
    }
    let first = &rx.received()[0];
    assert_eq!(asked(&rx)[..3], [EXPIRE, EXPIRE, READ]);
    assert_eq!(first.header("idempotency-key"), None);
}

/// The pages of this module at the double, for the person of a [`World`].
struct Till {
    w: World,
    paging: Paging,
    events: AtomicI32,
}

async fn till(pool: &PgPool) -> Till {
    let w = world(pool).await;
    let registry = w.charging.registry.clone();
    for (name, value) in [
        (&registry.current_setting, json!(w.name)),
        (&registry.origins_setting, json!(["https://shop.test"])),
    ] {
        assert!(save_setting(pool, name, &value, None, "ann").await.unwrap());
    }
    let bus = Arc::new(Bus::with_transport(
        asyncevents::testing::transport(pool.clone()).handle(),
    ));
    Till {
        paging: Paging::new(registry, bus),
        w,
        events: AtomicI32::new(0),
    }
}

impl Till {
    async fn open(&self, reply: Reply) -> Result<Page, Status> {
        self.w.rx.reply(reply);
        let new = NewPage {
            caller: self.w.name.into(),
            key: "k".into(),
            user_id: self.w.user.clone(),
            amount: 1299,
            currency: "PLN".into(),
            title: "Gift card".into(),
            email: "a@shop.test".into(),
            language: "en".into(),
            return_url: "https://shop.test/cards".into(),
        };
        match self.paging.open_page(new).await.map_err(|e| e.status)? {
            PageAnswer::Page(page) => Ok(page),
            other => panic!("{other:?}"),
        }
    }

    async fn close(&self, replies: impl IntoIterator<Item = Reply>) -> ClosePageAnswer {
        replies.into_iter().for_each(|reply| self.w.rx.reply(reply));
        self.paging.close_page(self.w.name.into(), "k".into()).await.unwrap()
    }

    /// The job, when the page is due by itself or made due by a webhook; how many it asked about.
    async fn run(&self, reply: Option<Reply>) -> usize {
        reply.into_iter().for_each(|reply| self.w.rx.reply(reply));
        self.paging.ask_due().await.unwrap()
    }

    /// A webhook under an id of its own.
    async fn told(&self, kind: &str, object: Value) -> Result<Received, Status> {
        let id = format!("evt_{}", self.events.fetch_add(1, Ordering::SeqCst));
        self.w.post(with(event(kind, object), json!({ "id": id }))).await
    }
}

#[tokio::test]
async fn a_page_with_a_lost_answer_is_paid_once_and_its_charge_is_refunded() {
    let Some(pool) = test_pool().await else { return };
    let t = till(&pool).await;
    assert_eq!(t.open(lost()).await, Err(Status::Unavailable));
    let page = t.open(ok(opened(PAGE))).await.unwrap();
    assert_eq!((page.state, page.url.as_deref()), (PageState::Open, Some(PAGE)));
    let sent = t.w.rx.received();
    assert_eq!(asked(&t.w.rx), [CREATE; 2]);
    assert_eq!(sent[0].body, sent[1].body);
    let key = format!("payments-page-{}", page.id);
    assert_eq!(t.w.keys("/v1/checkout/sessions"), [key.clone(), key]);

    // The page itself, a page of the shop and a payment of another installation are received and not kept.
    let done = session("complete", json!("pi_1"));
    for (kind, foreign) in [
        (
            "checkout.session.completed",
            with(done.clone(), json!({"metadata": {"payments_charge": page.id}})),
        ),
        (
            "checkout.session.completed",
            with(done, json!({"metadata": {"order_id": "o1"}})),
        ),
        ("payment_intent.succeeded", intent("p-elsewhere", "succeeded")),
    ] {
        assert_eq!(t.told(kind, foreign).await, Ok(Received::NotOurs));
    }
    assert_eq!(t.run(None).await, 0, "it is not due yet");
    let payment = intent(&page.id, "succeeded");
    assert_eq!(
        t.told("payment_intent.succeeded", payment.clone()).await,
        Ok(Received::Kept)
    );
    assert_eq!(t.run(Some(ok(session("complete", payment)))).await, 1);
    let charge = t.w.read().await;
    assert_eq!((charge.state, &charge.id), (Stands::Succeeded, &page.id));
    assert_eq!(charge.payment_ref.as_deref(), Some("pi_1"));

    let none = || ok(list(json!([]), json!(false)));
    let refund =
        t.w.charging
            .refund_charge(t.w.name.into(), "k".into(), "back".into(), 1299);
    let RefundAnswer::Refund(refund) = refund.await.unwrap() else {
        panic!("it is a paid charge")
    };
    [none(), none()].into_iter().for_each(|reply| t.w.rx.reply(reply));
    let id: String = sqlx::query_scalar("SELECT id FROM payments.refunds WHERE charge_id = $1")
        .bind(&page.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    t.w.rx.reply(ok(json!({
        "id": "re_1", "status": "succeeded", "payment_intent": "pi_1", "amount": 1299, "currency": "pln",
        "metadata": {"payments_refund": id}
    })));
    while t.w.charging.next_return().await.unwrap() {}
    assert_eq!(t.w.read().await.returned, Some(1299), "{refund:?}");
}

/// A repeat so late that Stripe opens no page any more ends it, and one without an email leaves none here.
#[tokio::test]
async fn a_page_refused_because_too_little_time_is_left_ends_as_not_opened() {
    let Some(pool) = test_pool().await else { return };
    let t = till(&pool).await;
    assert_eq!(t.open(Reply::status(429)).await, Err(Status::Unavailable));
    let late = t.open(error(400, "invalid_request_error", "")).await.unwrap();
    assert_eq!((late.state, late.url), (PageState::NotOpened, None));
    let kept: Option<String> = sqlx::query_scalar("SELECT email FROM payments.pages WHERE id = $1")
        .bind(&late.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(kept, None);
}

#[tokio::test]
async fn a_page_closed_while_a_bank_decides_is_still_paid_and_one_nobody_pays_is_closed() {
    let Some(pool) = test_pool().await else { return };
    for is_paid in [true, false] {
        let t = till(&pool).await;
        let page = t.open(ok(opened(PAGE))).await.unwrap();
        let refused = error(400, "invalid_request_error", "");
        let undecided = ok(session("complete", intent(&page.id, "processing")));
        let asked_for = t.close([refused, undecided]).await;
        assert!(
            matches!(&asked_for, ClosePageAnswer::Asked(p) if p.closing && p.url.is_none()),
            "{asked_for:?}"
        );
        if is_paid {
            let payment = intent(&page.id, "succeeded");
            t.told("payment_intent.succeeded", payment.clone()).await.unwrap();
            let refused = error(400, "invalid_request_error", "");
            t.w.rx.reply(refused);
            assert_eq!(t.run(Some(ok(session("complete", payment)))).await, 1);
            assert_eq!(t.w.read().await.id, page.id);
            continue;
        }
        let ended = t.close([ok(session("expired", json!(null)))]).await;
        assert!(
            matches!(&ended, ClosePageAnswer::Ended(p) if p.state == PageState::Closed),
            "{ended:?}"
        );
        assert_eq!(t.run(None).await, 0, "nobody is asked any more");
    }
}
