use bus::Bus;
use opsapi::Status;
use outbound::testing::{HttpsReceiver, Reply};
use paymentsapi::{
    CancelAnswer, Charge, ChargeAnswer, ChargeState as Stands, Charges, DeclineReason as Reason, NewCharge,
};
use serde_json::json;
use sqlx::PgPool;
use stripewire::form;
use testdb::test_pool;

use super::super::tests::*;
use super::*;
use crate::charges::Charging;
use crate::facts::{Facts, Taking};
use crate::payouts::Payouts;
use crate::registry::tests::{account, kek, KEK_A};
use crate::registry::Registry;
use crate::secrets::{save_secrets, Saved, OPEN_ELSEWHERE_SQL};
use crate::test_support::{bus, migrated, unique};
use crate::webhooks::{Received, Webhooks, HELD_CHARGE_SQL};

const PAYMENTS: &str = "/v1/payment_intents";

const LIST: &str = "GET /v1/payment_intents?customer=cus_1&limit=100";

fn request() -> ChargeRequest {
    ChargeRequest {
        charge_id: "c-1".into(),
        customer_ref: "cus_1".into(),
        method_ref: "pm_1".into(),
        amount: 1299,
        currency: "PLN".into(),
        statement: "SHOP 1".into(),
    }
}

/// The payment `pi_1` of the charge, made just now.
pub(in crate::stripe) fn intent(charge_id: &str, status: &str) -> Value {
    let received = if status == "succeeded" { 1299 } else { 0 };
    json!({"id": "pi_1", "status": status, "amount": 1299, "amount_received": received, "currency": "pln",
           "created": now_secs(), "last_payment_error": null, "metadata": {"payments_charge": charge_id}})
}

pub(in crate::stripe) fn with(mut value: Value, change: Value) -> Value {
    value
        .as_object_mut()
        .unwrap()
        .extend(change.as_object().unwrap().clone());
    value
}

fn failed(charge_id: &str, code: &str, decline_code: &str) -> Value {
    let error = json!({"type": "card_error", "code": code, "decline_code": decline_code});
    with(
        intent(charge_id, "requires_payment_method"),
        json!({ "last_payment_error": error }),
    )
}

/// The answer to a charge whose payment was made and then declined.
fn declined(charge_id: &str, code: &str, decline_code: &str) -> Reply {
    let payment = failed(charge_id, code, decline_code);
    let error = with(
        payment["last_payment_error"].clone(),
        json!({ "payment_intent": payment }),
    );
    Reply::status(402).body(json!({ "error": error }).to_string())
}

pub(in crate::stripe) fn list(data: Value, has_more: Value) -> Value {
    json!({"object": "list", "data": data, "has_more": has_more})
}

/// The request arrives and its answer breaks off.
pub(in crate::stripe) fn lost() -> Reply {
    Reply::status(200).header("content-length", "9")
}

fn held(state: ChargeState) -> HeldCharge {
    HeldCharge {
        payment_ref: "pi_1".into(),
        charge_id: Some("c-1".into()),
        amount: 1299,
        currency: "PLN".into(),
        state,
    }
}

#[tokio::test]
async fn a_charge_is_the_same_marked_request_every_time() {
    let (rx, _, p) = double().await;
    for _ in 0..2 {
        answers(&rx, [intent("c-1", "succeeded")]);
        assert_eq!(p.charge(&request()).await, Ok(held(ChargeState::Succeeded)));
    }
    let expected = [
        ("amount", "1299"),
        ("currency", "pln"),
        ("customer", "cus_1"),
        ("payment_method", "pm_1"),
        ("payment_method_types[0]", "card"),
        ("off_session", "true"),
        ("confirm", "true"),
        ("statement_descriptor_suffix", "SHOP 1"),
        ("metadata[payments_charge]", "c-1"),
    ];
    let expected = form(&expected.map(|(key, value)| (key, value.to_owned())));
    assert_eq!(asked(&rx), ["POST /v1/payment_intents"; 2]);
    for sent in rx.received() {
        assert_eq!(String::from_utf8(sent.body.clone()).unwrap(), expected);
        assert_eq!(sent.header("idempotency-key"), Some("payments-charge-c-1"));
        assert_eq!(sent.header("stripe-version"), Some("2024-10-28.acacia"));
    }
}

/// Refused, so the charge ends as not made; as `NotSent` it would be tried again for days.
#[tokio::test]
async fn a_currency_stripe_reads_in_other_units_is_refused_before_anything_is_sent() {
    let (rx, _, p) = double().await;
    for currency in ["ISK", "UGX"] {
        let request = ChargeRequest {
            currency: currency.into(),
            ..request()
        };
        assert_eq!(class(p.charge(&request).await), "refused", "{currency}");
    }
    assert!(rx.received().is_empty());
}

#[tokio::test]
async fn an_answered_charge_tells_what_became_of_its_payment() {
    use ChargeState::*;
    let (rx, _, p) = double().await;
    let ok = |status: &str| Reply::status(200).body(intent("c-1", status).to_string());
    let no_funds = || Ok(held(Declined(DeclineReason::NoFunds)));
    let refused = || Ok(held(Declined(DeclineReason::Refused)));
    let with_payment = |status: u16, kind: &str| {
        let error = json!({"type": kind, "payment_intent": intent("c-1", "requires_payment_method")});
        Reply::status(status).body(json!({ "error": error }).to_string())
    };
    for (what, reply, expected) in [
        ("paid", ok("succeeded"), Ok(held(Succeeded))),
        ("processing", ok("processing"), Ok(held(Pending))),
        ("action", ok("requires_action"), Ok(held(NeedsCustomer))),
        ("cancelled", ok("canceled"), Ok(held(Cancelled))),
        ("never tried", ok("requires_confirmation"), refused()),
        (
            "funds",
            declined("c-1", "card_declined", "insufficient_funds"),
            no_funds(),
        ),
        (
            "limit",
            declined("c-1", "card_declined", "card_velocity_exceeded"),
            no_funds(),
        ),
        (
            "expired",
            declined("c-1", "expired_card", ""),
            Ok(held(Declined(DeclineReason::Expired))),
        ),
        ("no reason", declined("c-1", "card_declined", "do_not_honor"), refused()),
        (
            "authentication",
            declined("c-1", "authentication_required", "authentication_required"),
            Ok(held(NeedsCustomer)),
        ),
        (
            "authentication by the bank",
            declined("c-1", "card_declined", "authentication_required"),
            Ok(held(NeedsCustomer)),
        ),
        // Made, although the error alone says that nothing was.
        (
            "made and invalid",
            with_payment(400, "invalid_request_error"),
            refused(),
        ),
        (
            "made and limited",
            with_payment(429, "invalid_request_error"),
            refused(),
        ),
        (
            "still at work",
            with_payment(409, "invalid_request_error"),
            Err("unclear"),
        ),
        ("of another charge", declined("c-2", "card_declined", ""), Err("stuck")),
        ("unknown state", ok("paused"), Err("stuck")),
        ("not JSON", Reply::status(200).body("{"), Err("stuck")),
        (
            "a decline alone",
            error(402, "card_error", "card_declined"),
            Err("stuck"),
        ),
        ("invalid", invalid(), Err("refused")),
        ("no such method", missing(), Err("refused")),
        ("key", error(401, "invalid_request_error", ""), Err("not sent")),
        ("right", error(403, "invalid_request_error", ""), Err("not sent")),
        (
            "limit of requests",
            error(429, "invalid_request_error", "rate_limit"),
            Err("not sent"),
        ),
        (
            "lock",
            error(429, "invalid_request_error", "lock_timeout"),
            Err("not sent"),
        ),
        (
            "same key at work",
            error(409, "idempotency_error", "idempotency_key_in_use"),
            Err("unclear"),
        ),
        ("other contents", error(400, "idempotency_error", ""), Err("stuck")),
        ("dependency", error(424, "api_error", ""), Err("stuck")),
        ("outage", error(500, "api_error", ""), Err("stuck")),
        ("lost", lost(), Err("unclear")),
    ] {
        rx.reply(reply);
        let answer = p.charge(&request()).await;
        assert_eq!(answer.map_err(|e| class::<()>(Err(e))), expected, "{what}");
    }
}

#[tokio::test]
async fn a_payment_is_looked_up_by_its_id_whoever_made_it() {
    let (rx, _, p) = double().await;
    let query = ChargeQuery::Payment {
        payment_ref: "pi_1".into(),
    };
    let hour_ago = || json!({"created": now_secs() - 3700});
    let of_the_shop = with(intent("", "succeeded"), json!({"metadata": {"order_id": "o1"}}));
    for (answer, expected) in [
        (intent("c-1", "succeeded"), held(ChargeState::Succeeded)),
        (intent("c-1", "requires_capture"), held(ChargeState::Pending)),
        (intent("c-1", "requires_payment_method"), held(ChargeState::Pending)),
        (
            with(intent("c-1", "requires_payment_method"), hour_ago()),
            held(ChargeState::Declined(DeclineReason::Refused)),
        ),
        (
            of_the_shop,
            HeldCharge {
                charge_id: None,
                ..held(ChargeState::Succeeded)
            },
        ),
        (
            with(intent("c-1", "succeeded"), json!({"amount_received": 1000})),
            HeldCharge {
                amount: 1000,
                ..held(ChargeState::Succeeded)
            },
        ),
    ] {
        answers(&rx, [answer]);
        assert_eq!(p.find_charge(&query).await, Ok(Some(expected)));
    }
    assert!(asked(&rx).iter().all(|a| a == "GET /v1/payment_intents/pi_1"));
    rx.reply(missing());
    assert_eq!(p.find_charge(&query).await, Ok(None));
    for (reply, expected) in [
        (
            Reply::status(200).body(with(intent("c-1", "succeeded"), json!({"id": "pi_2"})).to_string()),
            "unclear",
        ),
        (Reply::status(200).body(intent("c-1", "paused").to_string()), "unclear"),
        (error(404, "invalid_request_error", "other"), "refused"),
        (error(403, "invalid_request_error", ""), "not sent"),
        (Reply::status(500), "unclear"),
    ] {
        rx.reply(reply);
        assert_eq!(class(p.find_charge(&query).await), expected);
    }
}

/// "None" has the charge sent again or ended, so it is said only after the whole list was read.
#[tokio::test]
async fn our_mark_is_looked_for_in_the_whole_list_of_the_customer() {
    let (rx, _, p) = double().await;
    let query = ChargeQuery::Mark {
        charge_id: "c-1".into(),
        customer_ref: "cus_1".into(),
    };
    let other = |id: &str| with(intent("c-2", "succeeded"), json!({ "id": id }));
    let unmarked = json!({"id": "pi_8", "status": "of a newer version", "metadata": {}});

    answers(
        &rx,
        [
            list(json!([other("pi_9"), unmarked]), json!(true)),
            list(json!([other("pi_7"), intent("c-1", "succeeded")]), json!(true)),
        ],
    );
    assert_eq!(p.find_charge(&query).await, Ok(Some(held(ChargeState::Succeeded))));
    assert_eq!(asked(&rx), [LIST.to_owned(), format!("{LIST}&starting_after=pi_8")]);

    answers(
        &rx,
        [list(json!([other("pi_9")]), json!(true)), list(json!([]), json!(false))],
    );
    assert_eq!(p.find_charge(&query).await, Ok(None));

    let cancelled = with(intent("c-1", "canceled"), json!({"id": "pi_2"}));
    answers(
        &rx,
        [list(json!([intent("c-1", "succeeded"), cancelled]), json!(false))],
    );
    assert_eq!(p.find_charge(&query).await, Ok(Some(held(ChargeState::Succeeded))));

    for unread in [
        json!({}),
        list(json!([]), json!(null)),
        list(json!([]), json!(true)),
        list(json!([intent("c-1", "paused")]), json!(false)),
    ] {
        answers(&rx, [unread]);
        assert_eq!(class(p.find_charge(&query).await), "unclear");
    }
    for (reply, expected) in [
        (missing(), "refused"),
        (error(403, "invalid_request_error", ""), "not sent"),
        (Reply::status(500), "unclear"),
    ] {
        rx.reply(reply);
        assert_eq!(class(p.find_charge(&query).await), expected);
    }
    let before = rx.received().len();
    answers(&rx, (0..MAX_PAGES).map(|_| list(json!([other("pi_9")]), json!(true))));
    assert_eq!(class(p.find_charge(&query).await), "unclear");
    assert_eq!(rx.received().len() - before, MAX_PAGES);
}

#[tokio::test]
async fn a_cancellation_tells_how_the_payment_stands_then() {
    let (rx, _, p) = double().await;
    let ok = |body: Value| Reply::status(200).body(body.to_string());
    let unexpected = || error(400, "invalid_request_error", "payment_intent_unexpected_state");
    let still = held(ChargeState::Declined(DeclineReason::NoFunds));
    for (replies, expected) in [
        (vec![ok(intent("c-1", "canceled"))], Ok(held(ChargeState::Cancelled))),
        (
            vec![unexpected(), ok(intent("c-1", "succeeded"))],
            Ok(held(ChargeState::Succeeded)),
        ),
        (
            vec![unexpected(), ok(intent("c-1", "canceled"))],
            Ok(held(ChargeState::Cancelled)),
        ),
        (
            vec![unexpected(), ok(failed("c-1", "card_declined", "insufficient_funds"))],
            Ok(still),
        ),
        (vec![unexpected(), Reply::status(500)], Err("unclear")),
        (vec![missing(), missing()], Err("refused")),
        (vec![Reply::status(500)], Err("unclear")),
        (vec![lost()], Err("unclear")),
        (
            vec![error(429, "invalid_request_error", "lock_timeout")],
            Err("not sent"),
        ),
    ] {
        replies.into_iter().for_each(|reply| rx.reply(reply));
        let answer = p.cancel_charge("pi_1").await;
        assert_eq!(answer.map_err(|e| class::<()>(Err(e))), expected);
    }
    let first = &rx.received()[0];
    assert_eq!(
        (&*first.method, &*first.path),
        ("POST", "/v1/payment_intents/pi_1/cancel")
    );
    assert_eq!(first.header("idempotency-key"), None);
}

#[tokio::test]
async fn a_webhook_tells_of_our_payments_and_passes_over_those_of_the_shop() {
    let (rx, _, p) = double().await;
    let told = |kind: &str, object: Value| read(&*p, HOOK, &event(kind, object).to_string());
    let charge = |state| Ok(Some(WebhookFact::Charge(held(state))));
    assert_eq!(
        told("payment_intent.succeeded", intent("c-1", "succeeded")),
        charge(ChargeState::Succeeded)
    );
    assert_eq!(
        told("payment_intent.payment_failed", failed("c-1", "expired_card", "")),
        charge(ChargeState::Declined(DeclineReason::Expired))
    );
    assert_eq!(
        told("payment_intent.requires_action", intent("c-1", "requires_action")),
        charge(ChargeState::NeedsCustomer)
    );
    assert_eq!(
        told("payment_intent.canceled", intent("c-1", "canceled")),
        charge(ChargeState::Cancelled)
    );
    let of_the_shop = with(intent("", "succeeded"), json!({"metadata": {"order_id": "o1"}}));
    assert_eq!(told("payment_intent.succeeded", of_the_shop), Ok(None));
    assert_eq!(
        told("payment_intent.created", intent("c-1", "requires_confirmation")),
        Ok(None)
    );
    assert_eq!(told("charge.refunded", intent("c-1", "succeeded")), Ok(None));
    let unread = with(intent("c-1", "succeeded"), json!({"currency": null}));
    assert_eq!(
        class(told("payment_intent.succeeded", unread)),
        "unclear",
        "it is sent again"
    );
    assert!(rx.received().is_empty(), "nobody is asked");
}

/// The charges of this module at the double, with one saved card of somebody.
pub(in crate::stripe) struct World {
    pub(in crate::stripe) pool: PgPool,
    pub(in crate::stripe) rx: HttpsReceiver,
    pub(in crate::stripe) charging: Charging,
    webhooks: Webhooks,
    facts: Facts,
    pub(in crate::stripe) name: &'static str,
    pub(in crate::stripe) user: String,
    method: String,
}

pub(in crate::stripe) async fn world(pool: &PgPool) -> World {
    let plane = asyncevents::Plane::new(pool.clone(), testdb::dsn()).unwrap();
    plane.migrate().await.unwrap();
    migrated(pool).await;
    let name: &'static str = Box::leak(unique(pool).await.into_boxed_str());
    let (rx, stripe, _) = double().await;
    let registry = Arc::new(Registry {
        kinds: vec![Arc::new(Renamed(name, stripe))],
        current_setting: format!("{name}/current"),
        origins_setting: format!("{name}/origins"),
        ..Registry::built_in(pool.clone(), Some(kek(KEK_A)))
    });
    let set = sealed();
    let saved = save_secrets(pool, &kek(KEK_A), name, &set, None, "ann", OPEN_ELSEWHERE_SQL).await;
    assert_eq!(saved.unwrap(), Saved::Done);
    let user = unique(pool).await;
    let method = sqlx::query_scalar(
        "INSERT INTO payments.methods (user_id, customer_id, saving_id, provider, account, mode, customer_ref, \
                                       method_ref, expiry_month, expiry_year, state) \
         VALUES ($1, 'c', 's', $2, $3, 'test', 'cus_1', 'pm_1', 8, 2099, 'active') RETURNING id",
    )
    .bind(&user)
    .bind(name)
    .bind(&account("acct_1", Mode::Test).id)
    .fetch_one(pool)
    .await
    .unwrap();
    let bus = Arc::new(Bus::with_transport(
        asyncevents::testing::transport(pool.clone()).handle(),
    ));
    World {
        pool: pool.clone(),
        rx,
        charging: Charging::new(registry.clone(), bus.clone()),
        webhooks: Webhooks {
            registry,
            held_charge: HELD_CHARGE_SQL,
        },
        facts: Facts {
            pool: pool.clone(),
            providers: vec![name],
            taking: Arc::new(Taking { bus }),
        },
        name,
        user,
        method,
    }
}

impl World {
    /// A new charge that was not sent yet; its id.
    pub(in crate::stripe) async fn charge(&self) -> String {
        let new = NewCharge {
            caller: self.name.into(),
            key: "k".into(),
            user_id: self.user.clone(),
            method_id: self.method.clone(),
            amount: 1299,
            currency: "PLN".into(),
            statement: "SHOP 1".into(),
        };
        match self.charging.charge(new).await.unwrap() {
            ChargeAnswer::Charge(charge) => charge.id,
            other => panic!("{other:?}"),
        }
    }

    /// Answers with `replies` what is asked while the charge, now that many hours older, is taken one step.
    pub(in crate::stripe) async fn step(&self, hours: i32, replies: impl IntoIterator<Item = Reply>) -> Charge {
        replies.into_iter().for_each(|reply| self.rx.reply(reply));
        sqlx::query(
            "UPDATE payments.charges SET next_at = now(), leased_until = '-infinity', \
                    first_sent_at = first_sent_at - make_interval(hours => $2) WHERE user_id = $1",
        )
        .bind(&self.user)
        .bind(hours)
        .execute(&self.pool)
        .await
        .unwrap();
        assert!(self.charging.next().await.unwrap(), "the charge was due");
        self.read().await
    }

    pub(in crate::stripe) async fn read(&self) -> Charge {
        let read = self.charging.charge_by_key(self.name.into(), "k".into()).await;
        read.unwrap().unwrap()
    }

    pub(in crate::stripe) async fn post(&self, body: Value) -> Result<Received, Status> {
        let body = body.to_string();
        let headers = signed(HOOK, &body);
        let received = self.webhooks.receive(self.name, &headers, body.as_bytes()).await;
        let received = received.map_err(|e| e.status);
        self.facts.work_off(10).await.unwrap();
        received
    }

    pub(in crate::stripe) async fn payouts(&self) -> Payouts {
        Payouts {
            registry: self.webhooks.registry.clone(),
            bus: bus(&self.pool).await,
        }
    }

    /// The keys of the requests that would make a payment, or a refund.
    pub(in crate::stripe) fn keys(&self, path: &str) -> Vec<String> {
        let sent = self.rx.received().into_iter().filter(|r| r.path == path);
        sent.filter_map(|r| r.header("idempotency-key").map(str::to_owned))
            .collect()
    }
}

pub(in crate::stripe) fn ok(body: Value) -> Reply {
    Reply::status(200).body(body.to_string())
}

#[tokio::test]
async fn a_lost_answer_is_looked_up_and_never_takes_the_money_twice() {
    let Some(pool) = test_pool().await else { return };
    // Lost on its way back, or an outage after the payment was made: it is found and not sent again.
    for answer in [lost, || Reply::status(500)] {
        let w = world(&pool).await;
        let id = w.charge().await;
        assert_eq!(w.step(0, [answer()]).await.state, Stands::Waiting);
        let found = list(json!([intent(&id, "succeeded")]), json!(false));
        let paid = w.step(0, [ok(found)]).await;
        assert_eq!(
            (paid.state, paid.payment_ref.as_deref()),
            (Stands::Succeeded, Some("pi_1"))
        );
        assert_eq!(asked(&w.rx), ["POST /v1/payment_intents", LIST]);
    }
    // Never made: sent again under the same key, and not after 23 hours.
    let none = || ok(list(json!([]), json!(false)));
    for (hours, sent, state) in [(1, 2, Stands::Succeeded), (24, 1, Stands::Waiting)] {
        let w = world(&pool).await;
        let id = w.charge().await;
        w.step(0, [lost()]).await;
        assert_eq!(w.step(0, [Reply::status(500)]).await.state, Stands::Waiting);
        assert_eq!(w.keys(PAYMENTS).len(), 1, "without a lookup nothing is sent");
        let charge = w.step(hours, [none(), ok(intent(&id, "succeeded"))]).await;
        assert_eq!(charge.state, state, "after {hours} hours");
        assert_eq!(w.keys(PAYMENTS), vec![format!("payments-charge-{id}"); sent]);
    }
}

/// Stripe would let a declined payment be paid later, so the end waits for its cancellation, whose answer can be lost too.
#[tokio::test]
async fn a_declined_payment_is_cancelled_before_the_charge_ends() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    let id = w.charge().await;
    let decline = declined(&id, "card_declined", "insufficient_funds");
    let waiting = w.step(0, [decline, lost()]).await;
    assert_eq!((waiting.state, waiting.decline_reason), (Stands::Waiting, None));
    let ended = w.step(0, [ok(intent(&id, "canceled"))]).await;
    assert_eq!(
        (ended.state, ended.decline_reason),
        (Stands::Declined, Some(Reason::NoFunds))
    );
    let calls = [
        "POST /v1/payment_intents",
        "POST /v1/payment_intents/pi_1/cancel",
        "GET /v1/payment_intents/pi_1",
    ];
    assert_eq!(asked(&w.rx), calls);
}

/// Stripe made the payment and never tried it, as in an outage: after an hour nothing works on it any more.
#[tokio::test]
async fn a_payment_that_was_never_tried_is_cancelled_after_an_hour_and_ends_its_charge() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    let id = w.charge().await;
    w.step(0, [lost()]).await;
    let made = |secs: u64| {
        let payment = intent(&id, "requires_payment_method");
        with(payment, json!({ "created": now_secs() - secs }))
    };
    let young = w.step(0, [ok(list(json!([made(60)]), json!(false)))]).await;
    assert_eq!(young.state, Stands::Waiting);
    let ended = w.step(1, [ok(made(3700)), ok(intent(&id, "canceled"))]).await;
    assert_eq!(
        (ended.state, ended.decline_reason),
        (Stands::Declined, Some(Reason::Refused))
    );
    assert_eq!(w.keys(PAYMENTS).len(), 1);
    assert_eq!(
        asked(&w.rx).last().unwrap(),
        "POST /v1/payment_intents/pi_1/cancel",
        "no end before the cancellation"
    );
}

#[tokio::test]
async fn a_payment_that_needs_the_customer_is_cancelled_or_was_paid_meanwhile() {
    let Some(pool) = test_pool().await else { return };
    for paid_meanwhile in [false, true] {
        let w = world(&pool).await;
        let id = w.charge().await;
        let needed = || failed(&id, "authentication_required", "authentication_required");
        let decline = declined(&id, "authentication_required", "authentication_required");
        assert_eq!(w.step(0, [decline]).await.state, Stands::NeedsCustomer);
        let asked_for = w.charging.cancel_charge(w.name.into(), "k".into()).await.unwrap();
        assert!(matches!(asked_for, CancelAnswer::Asked(_)), "{asked_for:?}");
        if paid_meanwhile {
            let refused = error(400, "invalid_request_error", "payment_intent_unexpected_state");
            let paid = w.step(0, [ok(needed()), refused, ok(intent(&id, "succeeded"))]).await;
            assert_eq!((paid.state, paid.paid_late), (Stands::Succeeded, false));
            continue;
        }
        let cancelled = w.step(0, [ok(needed()), ok(intent(&id, "canceled"))]).await;
        assert_eq!((cancelled.state, cancelled.paid_late), (Stands::Cancelled, false));
        let late = w
            .post(event("payment_intent.succeeded", intent(&id, "succeeded")))
            .await;
        assert_eq!(late, Ok(Received::Kept));
        let late = w.read().await;
        assert_eq!(
            (late.state, late.paid_late),
            (Stands::Cancelled, true),
            "told apart from the end"
        );
    }
}

/// A webhook overtakes the answer; one of the shop's checkout or of another installation is received and not kept.
#[tokio::test]
async fn a_webhook_has_its_charge_looked_up_by_the_payment_it_names() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    let id = w.charge().await;
    w.step(0, [lost()]).await;
    let of_the_shop = with(intent("", "succeeded"), json!({"metadata": {"order_id": "o1"}}));
    for foreign in [
        of_the_shop,
        with(intent("c-elsewhere", "succeeded"), json!({"id": "pi_5"})),
    ] {
        let answer = w.post(event("payment_intent.succeeded", foreign)).await;
        assert_eq!(answer, Ok(Received::NotOurs));
    }
    let paid = event("payment_intent.succeeded", intent(&id, "succeeded"));
    let of_the_other_mode = with(paid.clone(), json!({"id": "evt_2", "livemode": true}));
    assert_eq!(w.post(of_the_other_mode).await, Err(Status::Invalid));
    assert_eq!(w.post(paid.clone()).await, Ok(Received::Kept));
    assert_eq!(w.post(paid).await, Ok(Received::Again));
    let ended = w.step(0, [ok(intent(&id, "succeeded"))]).await;
    assert_eq!((ended.state, ended.paid_late), (Stands::Succeeded, false));
    assert_eq!(
        asked(&w.rx),
        ["POST /v1/payment_intents", "GET /v1/payment_intents/pi_1"]
    );
}
