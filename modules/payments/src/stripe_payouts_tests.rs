use outbound::testing::Reply;
use serde_json::json;
use testdb::test_pool;

use super::super::charges::tests::*;
use super::super::tests::*;
use super::*;
use crate::webhooks::Received;

const LINES_OF: &str = "GET /v1/balance_transactions?payout=po_1&expand%5B%5D=data.source&limit=50";

/// The payout `po_1` of 1181 in PLN, made by the schedule and with its list ready.
fn payout(change: Value) -> Value {
    let payout = json!({"id": "po_1", "object": "payout", "amount": 1181, "arrival_date": 1_700_000_000, "automatic": true,
        "created": 1_699_900_000, "currency": "pln", "status": "paid", "reconciliation_status": "completed"});
    with(payout, change)
}

fn held(net: i64, state: PayoutState) -> HeldPayout {
    HeldPayout {
        payout_ref: "po_1".into(),
        net,
        currency: "PLN".into(),
        arrives_at: 1_700_000_000,
        state,
        by_hand: false,
    }
}

/// A movement of the balance that is paid out.
fn moved(id: &str, kind: &str, category: &str, (amount, fee): (i64, i64), source: Value) -> Value {
    json!({"id": id, "object": "balance_transaction", "amount": amount, "fee": fee, "net": amount - fee, "currency": "pln",
        "balance_type": "payments", "created": 1_699_000_000, "type": kind, "reporting_category": category,
        "description": "REFUND FOR CHARGE (a@shop.test)", "source": source})
}

/// A payment, refund or dispute of the payment `pi_1`.
fn of(object: &str, id: &str, amount: i64, currency: &str) -> Value {
    json!({"object": object, "id": id, "amount": amount, "currency": currency, "payment_intent": "pi_1", "metadata": {}})
}

fn whole(moved: &[Value]) -> Reply {
    ok(list(json!(moved), json!(false)))
}

#[tokio::test]
async fn the_payouts_of_the_last_days_are_listed_page_by_page() {
    use PayoutState::*;
    let (rx, _, p) = double().await;
    let first = json!([
        payout(json!({})),
        payout(json!({"status": "in_transit", "reconciliation_status": "in_progress"})),
        payout(json!({"status": "failed"})),
        payout(json!({"status": "canceled", "reconciliation_status": "not_applicable"})),
        payout(json!({"amount": -500, "currency": "eur"})),
    ]);
    let by_hand = payout(json!({"id": "po_2", "automatic": false, "reconciliation_status": "not_applicable"}));
    answers(&rx, [list(first, json!(true)), list(json!([by_hand]), json!(false))]);
    let page = p.list_payouts(1_690_000_000, None).await.unwrap();
    let in_euro = HeldPayout {
        currency: "EUR".into(),
        ..held(-500, Ready)
    };
    let expected = [
        held(1181, Ready),
        held(1181, NotReady),
        held(1181, Failed),
        held(1181, Failed),
        in_euro,
    ];
    assert_eq!((&*page.payouts, page.next.as_deref()), (&expected[..], Some("po_1")));
    let last = p.list_payouts(1_690_000_000, page.next.as_deref()).await.unwrap();
    assert!(last.payouts[0].by_hand && last.next.is_none());
    let asked_for = "GET /v1/payouts?created%5Bgte%5D=1690000000&limit=100";
    assert_eq!(
        asked(&rx),
        [asked_for.to_owned(), format!("{asked_for}&starting_after=po_1")]
    );

    use PayoutTrouble::{KeyRefused, NoAnswer, NoRight, Other};
    for (reply, expected, trouble) in [
        (whole(&[payout(json!({ "automatic": null }))]), "unclear", NoAnswer),
        (whole(&[payout(json!({ "amount": null }))]), "unclear", NoAnswer),
        (ok(list(json!([]), json!(null))), "unclear", NoAnswer),
        (error(401, "invalid_request_error", ""), "not sent", KeyRefused),
        (error(403, "invalid_request_error", ""), "not sent", NoRight),
        (error(429, "invalid_request_error", "rate_limit"), "not sent", NoAnswer),
        (invalid(), "refused", Other),
        (Reply::status(500), "unclear", NoAnswer),
        (lost(), "unclear", NoAnswer),
    ] {
        let told = format!("{reply:?}");
        rx.reply(reply);
        let none = p.list_payouts(0, None).await.unwrap_err();
        assert_eq!(none.trouble, trouble, "{told}");
        assert_eq!(class::<()>(Err(none.error)), expected, "{told}");
    }
}

#[tokio::test]
async fn a_webhook_tells_when_a_payout_can_be_read_and_when_it_failed() {
    let (rx, _, p) = double().await;
    let told = |kind: &str, change: Value| read(&*p, HOOK, &event(kind, payout(change)).to_string());
    let fact = |net, state| Ok(Some(WebhookFact::Payout(held(net, state))));
    let completed = "payout.reconciliation_completed";
    assert_eq!(told(completed, json!({})), fact(1181, PayoutState::Ready));
    let taken_back = json!({"amount": -500, "status": "in_transit"});
    assert_eq!(told(completed, taken_back), fact(-500, PayoutState::Ready));
    for (kind, status) in [("payout.failed", "failed"), ("payout.canceled", "canceled")] {
        assert_eq!(told(kind, json!({ "status": status })), fact(1181, PayoutState::Failed));
    }
    for kind in ["payout.created", "payout.updated", "payout.paid"] {
        assert_eq!(told(kind, json!({})), Ok(None), "{kind}");
    }
    assert_eq!(class(told(completed, json!({ "status": null }))), "unclear");
    assert!(rx.received().is_empty(), "nobody is asked");
}

#[tokio::test]
async fn a_line_has_its_kind_by_the_category_and_then_by_the_type() {
    use PayoutLineKind::*;
    let (rx, _, p) = double().await;
    let charge = || of("charge", "ch_1", 1299, "pln");
    let refund = || of("refund", "re_1", 500, "pln");
    let dispute = || of("dispute", "du_1", 1299, "pln");
    let none = || json!(null);
    let cases = [
        ("charge", "charge", 1299, charge(), Payment),
        // BLIK.
        ("payment", "charge", 1299, charge(), Payment),
        ("payment_refund", "refund", -500, refund(), Refund),
        ("payment_refund", "refund_failure", 500, refund(), RefundFailed),
        ("refund", "refund", -500, refund(), Refund),
        ("refund_failure", "refund_failure", 500, refund(), RefundFailed),
        ("adjustment", "refund_failure", 500, refund(), RefundFailed),
        ("adjustment", "dispute", -1299, dispute(), Dispute),
        ("adjustment", "dispute_reversal", 1299, dispute(), DisputeReturned),
        ("adjustment", "fee", -30, none(), Fee),
        ("stripe_fee", "fee", -30, none(), Fee),
        ("tax_fee", "tax", -7, none(), Fee),
        ("refund", "partial_capture_reversal", -200, charge(), Other),
        ("payment_failure_refund", "charge_failure", -1299, charge(), Other),
        ("adjustment", "other_adjustment", -5, none(), Other),
        ("reserved_funds", "risk_reserved_funds", -900, none(), Other),
        (
            "payout_failure",
            "payout_reversal",
            1181,
            payout(json!({"id": "po_0"})),
            Other,
        ),
        // Without a category, or with one that has no word here.
        ("payment", "", 1299, charge(), Payment),
        ("payment_refund", "", -500, refund(), Refund),
        ("payment_refund", "", 500, refund(), RefundFailed),
        ("refund_failure", "", 500, refund(), RefundFailed),
        ("adjustment", "", 500, refund(), RefundFailed),
        ("adjustment", "", -1299, dispute(), Dispute),
        ("adjustment", "", 1299, dispute(), DisputeReturned),
        ("stripe_fx_fee", "new_word", -3, none(), Fee),
        ("new_type", "new_word", -3, none(), Other),
    ];
    let listed = cases
        .iter()
        .enumerate()
        .map(|(i, (kind, category, amount, source, _))| {
            moved(&format!("txn_{i}"), kind, category, (*amount, 0), source.clone())
        });
    rx.reply(whole(&listed.collect::<Vec<_>>()));
    let lines = p.payout_page("po_1", None).await.unwrap().lines;
    assert_eq!(lines.len(), cases.len());
    for (line, (kind, category, _, _, expected)) in lines.iter().zip(&cases) {
        assert_eq!(line.kind, *expected, "{kind} {category}");
        assert!(!line.provider_kind.contains('@'), "no words about a person");
    }
}

#[tokio::test]
async fn a_line_names_its_payment_and_keeps_both_currencies_apart() {
    let (rx, _, p) = double().await;
    let mut in_euro = of("charge", "ch_1", 1000, "eur");
    in_euro["metadata"] = json!({"payments_charge": "c-1"});
    rx.reply(whole(&[
        moved("txn_1", "charge", "charge", (4300, 100), in_euro),
        moved(
            "txn_2",
            "payment_refund",
            "refund",
            (-500, 0),
            of("refund", "re_1", 500, "pln"),
        ),
        moved(
            "txn_3",
            "adjustment",
            "dispute",
            (-1299, 8000),
            of("dispute", "du_1", 1299, "pln"),
        ),
        moved("txn_4", "stripe_fee", "fee", (-30, 0), json!(null)),
    ]));
    let line = |line_ref: &str, kind, provider_kind: &str, amount, fee, own_amount| PayoutLine {
        line_ref: line_ref.into(),
        kind,
        provider_kind: provider_kind.into(),
        amount,
        fee,
        net: amount - fee,
        own_amount: Some(own_amount),
        own_currency: Some("PLN".into()),
        payment_ref: Some("pi_1".into()),
        refund_ref: None,
        charge_id: None,
        made_at: 1_699_000_000,
    };
    let expected = [
        PayoutLine {
            own_currency: Some("EUR".into()),
            charge_id: Some("c-1".into()),
            ..line("txn_1", PayoutLineKind::Payment, "charge (charge)", 4300, 100, 1000)
        },
        PayoutLine {
            refund_ref: Some("re_1".into()),
            ..line("txn_2", PayoutLineKind::Refund, "payment_refund (refund)", -500, 0, 500)
        },
        // The fee of the dispute is in its line.
        line(
            "txn_3",
            PayoutLineKind::Dispute,
            "adjustment (dispute)",
            -1299,
            8000,
            1299,
        ),
        PayoutLine {
            own_amount: None,
            own_currency: None,
            payment_ref: None,
            ..line("txn_4", PayoutLineKind::Fee, "stripe_fee (fee)", -30, 0, 0)
        },
    ];
    assert_eq!(p.payout_page("po_1", None).await.unwrap().lines, expected);
}

/// The store compares it with what its order was worth, so the direction is told by `amount` alone.
#[tokio::test]
async fn the_own_amount_of_a_line_is_never_negative() {
    let (rx, _, p) = double().await;
    let mut listed = Vec::new();
    for (object, kind, category) in [
        ("charge", "charge", "charge"),
        ("refund", "refund", "refund"),
        ("refund", "adjustment", "refund_failure"),
        ("dispute", "adjustment", "dispute"),
        ("dispute", "adjustment", "dispute_reversal"),
    ] {
        for (amount, own) in [(700, 700), (-700, 700), (700, -700), (-700, -700)] {
            let id = format!("txn_{}", listed.len());
            listed.push(moved(&id, kind, category, (amount, 0), of(object, "x_1", own, "pln")));
        }
    }
    rx.reply(whole(&listed));
    let lines = p.payout_page("po_1", None).await.unwrap().lines;
    assert_eq!(lines.len(), listed.len());
    for (line, moved) in lines.iter().zip(&listed) {
        assert_eq!(line.own_amount, Some(700), "{moved}");
        assert_eq!(Some(line.amount), moved["amount"].as_i64());
    }
}

#[tokio::test]
async fn the_payout_itself_and_the_other_side_of_a_reserve_are_no_lines() {
    let (rx, _, p) = double().await;
    let reserve = |id: &str, kind: &str, balance: Value| {
        let side = moved(id, kind, kind, (900, 0), json!(null));
        with(side, json!({ "balance_type": balance }))
    };
    let earlier = payout(json!({"id": "po_0", "automatic": false}));
    let itself = |source| moved("txn_0", "payout", "payout", (-1181, 0), source);
    let first = [
        itself(payout(json!({}))),
        itself(json!("po_1")),
        itself(json!(null)),
        reserve("txn_1", "reserve_hold", json!("risk_reserved")),
        reserve("txn_2", "reserve_release", json!(null)),
        reserve("txn_3", "topup", json!("refund_and_dispute_prefunding")),
    ];
    answers(
        &rx,
        [
            list(json!(first), json!(true)),
            list(
                json!([
                    reserve("txn_4", "reserved_funds", json!("payments")),
                    moved("txn_5", "payout", "payout", (-300, 0), earlier),
                ]),
                json!(false),
            ),
        ],
    );
    let page = p.payout_page("po_1", None).await.unwrap();
    assert_eq!((page.lines, page.next.as_deref()), (vec![], Some("txn_3")));
    let last = p.payout_page("po_1", Some("txn_3")).await.unwrap();
    let refs: Vec<&str> = last.lines.iter().map(|l| l.line_ref.as_str()).collect();
    assert_eq!((refs, last.next), (vec!["txn_4", "txn_5"], None));
    assert_eq!(
        asked(&rx),
        [LINES_OF.to_owned(), format!("{LINES_OF}&starting_after=txn_3")]
    );
    let version = rx.received()[0].header("stripe-version").map(str::to_owned);
    assert_eq!(version.as_deref(), Some("2026-01-28.clover"));
}

#[tokio::test]
async fn a_page_of_lines_that_cannot_be_read_whole_is_no_answer() {
    let (rx, _, p) = double().await;
    let charge = |change: Value| {
        let line = moved(
            "txn_1",
            "charge",
            "charge",
            (1299, 30),
            of("charge", "ch_1", 1299, "pln"),
        );
        whole(&[with(line, change)])
    };
    let unlinked = |source: &str| {
        let change =
            json!({"type": "payment_failure_refund", "reporting_category": "charge_failure", "source": source});
        charge(change)
    };
    rx.reply(unlinked("tr_1"));
    let transfer = p.payout_page("po_1", None).await.unwrap().lines.remove(0);
    assert_eq!((transfer.kind, transfer.payment_ref), (PayoutLineKind::Other, None));
    for (what, reply, expected) in [
        ("without its payment", charge(json!({"source": "ch_1"})), "no right"),
        ("of another kind and without its payment", unlinked("py_1"), "no right"),
        ("no net", charge(json!({ "net": null })), "unclear"),
        ("no fee", charge(json!({ "fee": null })), "unclear"),
        ("no id", charge(json!({"id": ""})), "unclear"),
        ("no word on more", ok(list(json!([]), json!(null))), "unclear"),
        ("no right", error(403, "invalid_request_error", ""), "no right"),
        ("limit", error(429, "invalid_request_error", "rate_limit"), "not sent"),
        ("no such payout or place", missing(), "refused"),
        ("outage", Reply::status(500), "unclear"),
        ("lost", lost(), "unclear"),
    ] {
        rx.reply(reply);
        let none = p.payout_page("po_1", None).await.unwrap_err();
        let told = class::<()>(Err(none.error));
        let told = if none.trouble == PayoutTrouble::NoRight {
            "no right"
        } else {
            told
        };
        assert_eq!(told, expected, "{what}");
    }
}

/// From the webhook to the lines: an answer is lost between two pages, the payout closes when its lines add up, and fails
/// later. The next payout has the money of the failed one as one sum, without its payments.
#[tokio::test]
async fn a_payout_is_read_to_its_end_and_a_later_one_carries_the_sum_of_a_failed_one() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    let charge = w.charge().await;
    w.step(0, [ok(intent(&charge, "succeeded"))]).await;
    let payouts = w.payouts().await;
    let stands = async |payout_ref: &str| {
        let sql = "SELECT state, reason FROM payments.payouts WHERE provider = $1 AND payout_ref = $2";
        let stands = sqlx::query_as::<_, (String, Option<String>)>(sql)
            .bind(w.name)
            .bind(payout_ref);
        stands.fetch_one(&pool).await.unwrap()
    };
    let completed = "payout.reconciliation_completed";
    assert_eq!(w.post(event(completed, payout(json!({})))).await, Ok(Received::Kept));
    let itself = moved("txn_0", "payout", "payout", (-1181, 0), payout(json!({})));
    let paid = moved(
        "txn_1",
        "charge",
        "charge",
        (1299, 38),
        of("charge", "ch_1", 1299, "pln"),
    );
    let fee = moved("txn_2", "stripe_fee", "fee", (-80, 0), json!(null));
    w.rx.reply(ok(list(json!([itself, paid]), json!(true))));
    w.rx.reply(lost());
    assert_eq!(payouts.read_due(10).await.unwrap(), 2);
    assert_eq!(stands("po_1").await, ("reading".into(), Some("no_answer".into())));
    let due = "UPDATE payments.payouts SET next_attempt_at = now() WHERE provider = $1";
    sqlx::query(due).bind(w.name).execute(&pool).await.unwrap();
    w.rx.reply(whole(&[fee]));
    assert_eq!(payouts.read_due(10).await.unwrap(), 1);
    assert_eq!(stands("po_1").await, ("closed".into(), None));
    let on = format!("{LINES_OF}&starting_after=txn_1");
    assert!(asked(&w.rx).ends_with(&[LINES_OF.to_owned(), on.clone(), on]));

    let failed = with(
        event("payout.failed", payout(json!({"status": "failed"}))),
        json!({"id": "evt_2"}),
    );
    assert_eq!(w.post(failed).await, Ok(Received::Kept));
    assert_eq!(stands("po_1").await, ("failed".into(), None));
    let next = with(event(completed, payout(json!({"id": "po_2"}))), json!({"id": "evt_3"}));
    assert_eq!(w.post(next).await, Ok(Received::Kept));
    let back = payout(json!({"status": "failed"}));
    w.rx.reply(whole(&[moved(
        "txn_3",
        "payout_failure",
        "payout_reversal",
        (1181, 0),
        back,
    )]));
    assert_eq!(payouts.read_due(10).await.unwrap(), 1);
    assert_eq!(stands("po_2").await, ("closed".into(), None));
    let lines: Vec<(String, String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT p.payout_ref, l.kind, l.payment_ref, l.charge_id FROM payments.payout_lines l \
           JOIN payments.payouts p ON p.id = l.payout_id WHERE p.provider = $1 ORDER BY 1, l.seq",
    )
    .bind(w.name)
    .fetch_all(&pool)
    .await
    .unwrap();
    let line = |payout: &str, kind: &str, payment: Option<&str>, charge: Option<&str>| {
        let own = |s: &str| s.to_owned();
        (own(payout), own(kind), payment.map(own), charge.map(own))
    };
    let expected = [
        line("po_1", "payment", Some("pi_1"), Some(&charge)),
        line("po_1", "fee", None, None),
        line("po_2", "other", None, None),
    ];
    assert_eq!(lines, expected);
}
