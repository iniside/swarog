use outbound::testing::Reply;
use paymentsapi::{Charges, DisputeState as Disputed, RefundAnswer, RefundState as Refunded};
use serde_json::json;
use stripewire::form;
use testdb::test_pool;

use super::super::charges::tests::*;
use super::super::tests::*;
use super::*;
use crate::webhooks::Received;
use opsapi::Status;

const REFUNDS: &str = "/v1/refunds";

fn request() -> RefundRequest {
    RefundRequest {
        refund_id: "r-1".into(),
        payment_ref: "pi_1".into(),
        amount: 500,
        currency: "PLN".into(),
    }
}

/// The refund `re_1` of 5.00 of the payment `pi_1`, with our mark.
fn refund(refund_id: &str, status: &str) -> Value {
    json!({"id": "re_1", "object": "refund", "amount": 500, "currency": "pln", "payment_intent": "pi_1",
           "status": status, "metadata": {"payments_refund": refund_id}})
}

/// One made on Stripe's page has no mark.
fn outside(id: &str, amount: i64) -> Value {
    with(
        refund("", "succeeded"),
        json!({"id": id, "amount": amount, "metadata": {}}),
    )
}

/// The dispute `du_1` of the whole payment `pi_1`, with these movements of its money.
fn dispute(status: &str, moves: &[i64]) -> Value {
    let moves: Vec<Value> = moves.iter().map(|amount| json!({ "amount": amount })).collect();
    json!({"id": "du_1", "object": "dispute", "amount": 1299, "currency": "pln", "payment_intent": "pi_1",
           "status": status, "balance_transactions": moves})
}

fn whole(data: &[Value]) -> Reply {
    ok(list(json!(data), json!(false)))
}

fn held(state: RefundState) -> HeldRefund {
    HeldRefund {
        refund_ref: "re_1".into(),
        refund_id: Some("r-1".into()),
        payment_ref: "pi_1".into(),
        amount: 500,
        currency: "PLN".into(),
        state,
    }
}

fn disputed(state: DisputeState) -> HeldDispute {
    HeldDispute {
        dispute_ref: "du_1".into(),
        payment_ref: "pi_1".into(),
        amount: 1299,
        currency: "PLN".into(),
        state,
    }
}

#[tokio::test]
async fn a_refund_is_the_same_marked_request_every_time() {
    let (rx, _, p) = double().await;
    for _ in 0..2 {
        answers(&rx, [refund("r-1", "succeeded")]);
        assert_eq!(p.refund(&request()).await, Ok(held(RefundState::Made)));
    }
    let expected = [
        ("payment_intent", "pi_1"),
        ("amount", "500"),
        ("metadata[payments_refund]", "r-1"),
    ];
    let expected = form(&expected.map(|(key, value)| (key, value.to_owned())));
    assert_eq!(asked(&rx), ["POST /v1/refunds"; 2]);
    for sent in rx.received() {
        assert_eq!(String::from_utf8(sent.body.clone()).unwrap(), expected);
        assert_eq!(sent.header("idempotency-key"), Some("payments-refund-r-1"));
        assert_eq!(sent.header("stripe-version"), Some("2024-10-28.acacia"));
    }
}

/// Only what surely did nothing is told as refused or not sent: after it the money is free for another refund.
#[tokio::test]
async fn an_answered_refund_tells_how_it_stands() {
    use RefundState::*;
    let (rx, _, p) = double().await;
    let invalid = "invalid_request_error";
    let changed = |change: Value| ok(with(refund("r-1", "succeeded"), change));
    for (what, reply, expected) in [
        ("made", ok(refund("r-1", "succeeded")), Ok(held(Made))),
        ("pending", ok(refund("r-1", "pending")), Ok(held(Pending))),
        ("action", ok(refund("r-1", "requires_action")), Ok(held(Pending))),
        ("failed", ok(refund("r-1", "failed")), Ok(held(Failed))),
        ("cancelled", ok(refund("r-1", "canceled")), Ok(held(Failed))),
        ("unknown state", ok(refund("r-1", "paused")), Err("stuck")),
        ("no state", changed(json!({ "status": null })), Err("stuck")),
        ("of another refund", ok(refund("r-2", "succeeded")), Err("stuck")),
        (
            "of another payment",
            changed(json!({"payment_intent": "pi_2"})),
            Err("stuck"),
        ),
        ("without an amount", changed(json!({ "amount": null })), Err("stuck")),
        (
            "refunded",
            error(400, invalid, "charge_already_refunded"),
            Err("refused"),
        ),
        ("disputed", error(400, invalid, "charge_disputed"), Err("refused")),
        (
            "dispute",
            error(400, invalid, "refund_disputed_payment"),
            Err("refused"),
        ),
        // More than is left has no code of its own.
        ("too much", error(400, invalid, ""), Err("refused")),
        ("no such payment", missing(), Err("refused")),
        ("right", error(403, invalid, ""), Err("not sent")),
        ("limit", error(429, invalid, "rate_limit"), Err("not sent")),
        ("lock", error(429, invalid, "lock_timeout"), Err("not sent")),
        (
            "key at work",
            error(409, "idempotency_error", "idempotency_key_in_use"),
            Err("unclear"),
        ),
        ("other contents", error(400, "idempotency_error", ""), Err("stuck")),
        ("outage", error(500, "api_error", ""), Err("stuck")),
        ("lost", lost(), Err("unclear")),
    ] {
        rx.reply(reply);
        let answer = p.refund(&request()).await;
        assert_eq!(answer.map_err(|e| class::<()>(Err(e))), expected, "{what}");
    }
}

/// What a list leaves out is sent again or counted as money that is still there, so it is told only when it is whole.
#[tokio::test]
async fn refunds_and_disputes_are_told_only_after_the_whole_list() {
    let (rx, _, p) = double().await;
    answers(
        &rx,
        [
            list(json!([outside("re_9", 100)]), json!(true)),
            list(json!([refund("r-1", "pending")]), json!(false)),
        ],
    );
    let of_the_page = HeldRefund {
        refund_ref: "re_9".into(),
        refund_id: None,
        amount: 100,
        ..held(RefundState::Made)
    };
    assert_eq!(
        p.refunds_of("pi_1").await,
        Ok(vec![of_the_page, held(RefundState::Pending)])
    );
    answers(&rx, [list(json!([]), json!(false)), list(json!([]), json!(false))]);
    assert_eq!(p.refunds_of("pi_1").await, Ok(vec![]));
    assert_eq!(p.disputes_of("pi_1").await, Ok(vec![]));
    let first = "GET /v1/refunds?payment_intent=pi_1&limit=100";
    let calls = [
        first.to_owned(),
        format!("{first}&starting_after=re_9"),
        first.to_owned(),
        "GET /v1/disputes?payment_intent=pi_1&limit=100".to_owned(),
    ];
    assert_eq!(asked(&rx), calls);

    let one = || refund("r-1", "succeeded");
    for (what, reply, expected) in [
        ("no list", ok(json!({})), "unclear"),
        ("no word on more", ok(list(json!([one()]), json!(null))), "unclear"),
        ("more after nothing", ok(list(json!([]), json!(true))), "unclear"),
        ("unknown state", whole(&[one(), refund("r-2", "paused")]), "unclear"),
        (
            "another payment",
            whole(&[with(one(), json!({"payment_intent": "pi_2"}))]),
            "unclear",
        ),
        ("no right", error(403, "invalid_request_error", ""), "not sent"),
        ("no payment", missing(), "refused"),
        ("outage", Reply::status(500), "unclear"),
    ] {
        rx.reply(reply);
        assert_eq!(class(p.refunds_of("pi_1").await), expected, "{what}");
    }
    let before = rx.received().len();
    answers(&rx, (0..MAX_PAGES).map(|_| list(json!([one()]), json!(true))));
    assert_eq!(class(p.refunds_of("pi_1").await), "unclear");
    assert_eq!(rx.received().len() - before, MAX_PAGES);
}

#[tokio::test]
async fn a_dispute_counts_from_when_it_takes_money() {
    use DisputeState::*;
    let (rx, _, p) = double().await;
    for (status, moves, expected) in [
        ("warning_needs_response", &[][..], None),
        ("warning_under_review", &[], None),
        ("warning_closed", &[], None),
        ("needs_response", &[-1299], Some(Opened)),
        ("under_review", &[-1299], Some(Opened)),
        ("appeal_needs_response", &[-1299], Some(Opened)),
        ("appeal_under_review", &[-1299], Some(Opened)),
        ("won", &[-1299, 1299], Some(Won)),
        ("lost", &[-1299], Some(Lost)),
        ("prevented", &[], None),
        ("prevented", &[-1299], Some(Lost)),
        ("prevented", &[-1299, 1299], Some(Won)),
    ] {
        let expected = expected.map(disputed);
        answers(&rx, [list(json!([dispute(status, moves)]), json!(false))]);
        let listed = p.disputes_of("pi_1").await.unwrap();
        assert_eq!(listed, Vec::from_iter(expected.clone()), "{status}");
        let told = event("charge.dispute.updated", dispute(status, moves)).to_string();
        assert_eq!(
            read(&*p, HOOK, &told),
            Ok(expected.map(WebhookFact::Dispute)),
            "{status}"
        );
    }
    for unread in [
        dispute("paused", &[]),
        with(dispute("lost", &[]), json!({ "amount": null })),
        with(dispute("prevented", &[]), json!({ "balance_transactions": null })),
    ] {
        answers(&rx, [list(json!([unread]), json!(false))]);
        assert_eq!(class(p.disputes_of("pi_1").await), "unclear");
    }
}

#[tokio::test]
async fn a_webhook_tells_of_refunds_and_disputes_whoever_made_them() {
    let (rx, _, p) = double().await;
    let told = |kind: &str, object: Value| read(&*p, HOOK, &event(kind, object).to_string());
    for (kind, status, state) in [
        ("refund.created", "pending", RefundState::Pending),
        ("refund.updated", "succeeded", RefundState::Made),
        ("charge.refund.updated", "canceled", RefundState::Failed),
        ("refund.failed", "failed", RefundState::Failed),
    ] {
        let fact = Ok(Some(WebhookFact::Refund(held(state))));
        assert_eq!(told(kind, refund("r-1", status)), fact, "{kind}");
    }
    let by_hand = told("refund.created", outside("re_1", 500));
    let unmarked = HeldRefund {
        refund_id: None,
        ..held(RefundState::Made)
    };
    assert_eq!(by_hand, Ok(Some(WebhookFact::Refund(unmarked))));
    for kind in ["created", "closed", "funds_withdrawn", "funds_reinstated"] {
        let fact = Ok(Some(WebhookFact::Dispute(disputed(DisputeState::Lost))));
        let kind = format!("charge.dispute.{kind}");
        assert_eq!(told(&kind, dispute("lost", &[-1299])), fact, "{kind}");
    }
    let no_payment = json!({ "payment_intent": null });
    let of_a_charge = with(outside("re_1", 500), no_payment.clone());
    assert_eq!(
        told("refund.created", of_a_charge),
        Ok(None),
        "every payment here has an intent"
    );
    let of_a_charge = with(dispute("lost", &[]), no_payment.clone());
    assert_eq!(told("charge.dispute.created", of_a_charge), Ok(None));
    for (kind, unread) in [
        ("refund.updated", refund("r-1", "paused")),
        ("refund.updated", with(refund("r-1", "succeeded"), no_payment)),
        ("charge.dispute.updated", dispute("paused", &[])),
    ] {
        assert_eq!(class(told(kind, unread)), "unclear", "it is sent again");
    }
    assert!(rx.received().is_empty(), "nobody is asked");
}

/// A world whose charge of 12.99 was paid with `pi_1`; its requests so far are left out by `since`.
struct Paid {
    w: World,
    before: usize,
}

async fn paid(pool: &sqlx::PgPool) -> Paid {
    let w = world(pool).await;
    let id = w.charge().await;
    w.step(0, [ok(intent(&id, "succeeded"))]).await;
    let before = w.rx.received().len();
    Paid { w, before }
}

impl Paid {
    /// Asks for 5.00 back; the id of the refund.
    async fn refund(&self) -> String {
        let name = self.w.name.to_owned();
        let asked = self.w.charging.refund_charge(name, "k".into(), "r".into(), 500);
        match asked.await.unwrap() {
            RefundAnswer::Refund(refund) => refund.id,
            other => panic!("{other:?}"),
        }
    }

    /// Answers with `replies` what is asked while the money that goes back, now that many hours older, is taken a step.
    async fn step(&self, hours: i32, replies: impl IntoIterator<Item = Reply>) {
        for older in [
            "UPDATE payments.refunds SET last_sent_at = last_sent_at - make_interval(hours => $2) \
              WHERE charge_id IN (SELECT id FROM payments.charges WHERE caller = $1)",
            "UPDATE payments.charge_returns SET next_at = now(), leased_until = '-infinity', \
                    due_since = due_since - make_interval(hours => $2) \
              WHERE charge_id IN (SELECT id FROM payments.charges WHERE caller = $1)",
        ] {
            let older = sqlx::query(older).bind(self.w.name).bind(hours);
            older.execute(&self.w.pool).await.unwrap();
        }
        self.due(replies).await;
    }

    /// The same for what a webhook made due.
    async fn due(&self, replies: impl IntoIterator<Item = Reply>) {
        replies.into_iter().for_each(|reply| self.w.rx.reply(reply));
        assert!(self.w.charging.next_return().await.unwrap(), "the charge was due");
    }

    /// What is gone, the refunds and the disputes.
    async fn back(&self) -> (i64, Vec<(i64, Refunded)>, Vec<Disputed>) {
        let charge = self.w.read().await;
        let refunds = charge.refunds.unwrap().into_iter().map(|r| (r.amount, r.state));
        let disputes = charge.disputes.unwrap().into_iter().map(|d| d.state);
        (charge.returned.unwrap(), refunds.collect(), disputes.collect())
    }

    fn asked(&self) -> Vec<String> {
        asked(&self.w.rx).split_off(self.before)
    }
}

const LOOKED_UP: [&str; 2] = [
    "GET /v1/refunds?payment_intent=pi_1&limit=100",
    "GET /v1/disputes?payment_intent=pi_1&limit=100",
];

#[tokio::test]
async fn a_refund_with_a_lost_answer_is_found_and_never_made_twice() {
    let Some(pool) = test_pool().await else { return };
    let none = || whole(&[]);
    for answer in [lost, || Reply::status(500)] {
        let p = paid(&pool).await;
        let id = p.refund().await;
        p.step(0, [none(), none(), answer()]).await;
        assert_eq!(p.back().await, (0, vec![(500, Refunded::Waiting)], vec![]));
        p.step(2, [whole(&[refund(&id, "succeeded")]), none()]).await;
        assert_eq!(p.back().await, (500, vec![(500, Refunded::Made)], vec![]));
        let calls = [&LOOKED_UP[..], &["POST /v1/refunds"], &LOOKED_UP].concat();
        assert_eq!(p.asked(), calls);
    }
    // It never arrived: the same key again, but only when no request can be on its way and the lookup is answered.
    let p = paid(&pool).await;
    let id = p.refund().await;
    p.step(0, [none(), none(), lost()]).await;
    p.step(0, [none(), none()]).await;
    p.step(2, [Reply::status(500)]).await;
    assert_eq!(p.w.keys(REFUNDS).len(), 1);
    // Meanwhile it was made after all, which is why this one is refused.
    let refused = error(400, "invalid_request_error", "charge_already_refunded");
    let found = whole(&[refund(&id, "succeeded")]);
    p.step(0, [none(), none(), refused, found, none()]).await;
    assert_eq!(p.back().await, (500, vec![(500, Refunded::Made)], vec![]));
    assert_eq!(p.w.keys(REFUNDS), vec![format!("payments-refund-{id}"); 2]);
}

/// More was given back on Stripe's page between the lookup and the request.
#[tokio::test]
async fn a_refund_of_more_than_is_left_fails() {
    let Some(pool) = test_pool().await else { return };
    let p = paid(&pool).await;
    p.refund().await;
    let refused = error(400, "invalid_request_error", "");
    let by_hand = || whole(&[outside("re_9", 1000)]);
    p.step(0, [whole(&[]), whole(&[]), refused, by_hand(), whole(&[])])
        .await;
    let (returned, mut refunds, _) = p.back().await;
    refunds.sort_by_key(|(amount, _)| *amount);
    assert_eq!(
        (returned, refunds),
        (1000, vec![(500, Refunded::Failed), (1000, Refunded::Made)])
    );
}

#[tokio::test]
async fn a_question_of_the_bank_holds_no_refund_and_a_dispute_does_until_it_is_won() {
    let Some(pool) = test_pool().await else { return };
    let p = paid(&pool).await;
    let id = p.refund().await;
    let refused = error(400, "invalid_request_error", "charge_disputed");
    let opened = || whole(&[dispute("needs_response", &[-1299])]);
    p.step(0, [whole(&[]), whole(&[]), refused, whole(&[]), opened()]).await;
    let waits = (1299, vec![(500, Refunded::Waiting)], vec![Disputed::Opened]);
    assert_eq!(p.back().await, waits);
    p.step(2, [whole(&[]), opened()]).await;
    assert_eq!(p.w.keys(REFUNDS).len(), 1, "nothing is sent while it is open");
    let won = event("charge.dispute.closed", dispute("won", &[-1299, 1299]));
    assert_eq!(p.w.post(won).await, Ok(Received::Kept));
    let won = whole(&[dispute("won", &[-1299, 1299])]);
    p.due([whole(&[]), won, ok(refund(&id, "succeeded"))]).await;
    assert_eq!(p.back().await, (500, vec![(500, Refunded::Made)], vec![Disputed::Won]));

    let p = paid(&pool).await;
    let id = p.refund().await;
    let question = whole(&[dispute("warning_needs_response", &[])]);
    p.step(0, [whole(&[]), question, ok(refund(&id, "succeeded"))]).await;
    assert_eq!(p.back().await, (500, vec![(500, Refunded::Made)], vec![]));
}

/// The webhook only has the payment looked up, so what the lookup says counts. What went back of the shop's payments is
/// received and not kept, and in doubt Stripe sends it again.
#[tokio::test]
async fn a_webhook_has_the_money_that_went_back_looked_up() {
    let Some(pool) = test_pool().await else { return };
    let p = paid(&pool).await;
    let id = p.refund().await;
    p.step(0, [whole(&[]), whole(&[]), ok(refund(&id, "pending"))]).await;
    assert_eq!(p.back().await, (0, vec![(500, Refunded::Waiting)], vec![]));
    let by_hand = || outside("re_9", 799);
    for (event_id, kind, ours, returned, state) in [
        ("evt_1", "refund.updated", "succeeded", 1299, Refunded::Made),
        ("evt_2", "refund.failed", "failed", 799, Refunded::Failed),
    ] {
        let told = with(event(kind, refund(&id, ours)), json!({ "id": event_id }));
        assert_eq!(p.w.post(told).await, Ok(Received::Kept));
        p.due([whole(&[by_hand(), refund(&id, ours)]), whole(&[])]).await;
        assert_eq!(
            p.back().await,
            (returned, vec![(500, state), (799, Refunded::Made)], vec![])
        );
    }
    assert_eq!(p.w.keys(REFUNDS).len(), 1);

    let of_another = |object: Value| with(object, json!({"payment_intent": "pi_7"}));
    let of_the_shop = json!({"id": "pi_7", "metadata": {"order_id": "o1"}});
    for (reply, expected) in [
        (ok(with(intent("", "succeeded"), of_the_shop)), Ok(Received::NotOurs)),
        (missing(), Err(Status::Unavailable)),
        (Reply::status(500), Err(Status::Unavailable)),
    ] {
        for (kind, object) in [
            ("refund.created", outside("re_7", 100)),
            ("charge.dispute.created", dispute("needs_response", &[-1299])),
        ] {
            p.w.rx.reply(reply.clone());
            assert_eq!(p.w.post(event(kind, of_another(object))).await, expected);
        }
    }
}
