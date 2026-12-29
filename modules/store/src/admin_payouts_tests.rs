use opsapi::Status;
use paymentsapi::{Handed, HandedKind, PayoutLine, PayoutLineKind as Kind, PayoutReason, PayoutState, MAX_HANDED};

use super::*;
use crate::admin::tests::{admin, call, query, table};
use crate::delivery::tests::CURRENCY;
use crate::order_delivery::tests::UNIT;
use crate::order_tests::payment;
use crate::partial_refund_tests::{ask, asked};
use crate::partial_refund_worker_tests::{paid_at_fake, run};
use crate::payments::{PaymentProvider, RefundRequest};
use crate::payouts::tests::{charged, line, Desk, TOTAL};
use crate::{PaidOutcome, VerifiedPayment};

fn desk_admin(d: &Desk) -> StoreAdmin {
    admin(d.w.k.s.svc(), &d.w.k.pool, None)
}

fn of_payout(contribution: &str, id: &str, show: Option<&str>) -> PanelQuery {
    let mut q = query(contribution, None, None);
    q.entity = Some(payout_ref(id));
    q.params.extend(show.map(|s| (FILTER_SHOW.to_string(), s.to_string())));
    q
}

/// The first value of each cell of the column `at`.
fn cells(t: &DataTable, at: usize) -> Vec<&str> {
    t.rows.iter().map(|r| r.cells[at].value.as_str()).collect()
}

async fn press(a: &StoreAdmin, stray: &str) -> Result<InvokeOutcome, Error> {
    a.invoke(call(PRETEND_PAYOUT, None, &[(FIELD_STRAY, stray)])).await
}

fn nothing(outcome: InvokeOutcome) -> String {
    match outcome {
        InvokeOutcome::NoOp { message } => message,
        other => panic!("expected nothing to happen, got {other:?}"),
    }
}

fn row(state: Option<&str>, reason: Option<&str>, copied: bool) -> PayoutRow {
    PayoutRow {
        id: "p".into(),
        provider: "fake".into(),
        reference: None,
        currency: None,
        net: None,
        arrives: None,
        state: state.map(Into::into),
        reason: reason.map(Into::into),
        detail: Some("told so".into()),
        last_error: None,
        copied,
        lines: 0,
        differences: 0,
        payments: 0,
        refunds: 0,
        fees: 0,
        others: 0,
    }
}

#[test]
fn a_viewer_reads_the_page_and_an_operator_presses() {
    let m = manifest();
    assert!(m.pages.iter().any(|p| p.id == PAYOUTS_PAGE));
    let entry = m.entries.iter().find(|n| n.page == PAYOUTS_PAGE).unwrap();
    assert_eq!(entry.counter.as_deref(), Some(NAV_PAYOUTS));
    for id in [
        NAV_PAYOUTS,
        PAYOUTS,
        MISSING,
        PRETENDED,
        PAYOUT_HEADER,
        PAYOUT_FACTS,
        PAYOUT_LINES,
    ] {
        let shown = m.contributions.iter().find(|c| c.id == id).unwrap();
        assert_eq!(shown.min_role, Role::Viewer, "{id}");
    }
    for id in [CHECK_PAYOUTS, PRETEND_PAYOUT] {
        let pressed = m.actions.iter().find(|a| a.id == id).unwrap();
        assert_eq!(pressed.min_role, Role::Operator, "{id}");
    }
}

#[test]
fn a_payout_that_is_not_complete_says_why() {
    let seen = |state, reason, copied| {
        let (word, _, words) = standing(&row(state, reason, copied));
        (word, words.unwrap_or_default())
    };
    assert_eq!(seen(Some("closed"), None, true), ("complete", String::new()));
    assert_eq!(seen(Some("closed"), None, false).0, "being copied");
    let failed = |lines, copied| {
        let p = PayoutRow {
            lines,
            ..row(Some("failed"), None, copied)
        };
        let (word, _, words) = standing(&p);
        assert_eq!(word, "failed");
        words.unwrap()
    };
    let (read, part, unread) = (failed(3, true), failed(3, false), failed(0, false));
    for words in [&read, &part, &unread] {
        assert!(words.contains("sends this money again in another payout"), "{words}");
    }
    for words in [&read, &part] {
        assert!(
            words.contains("more than 14 days after it was paid appears under"),
            "{words}"
        );
    }
    assert!(read.contains("Its orders are among its lines."), "{read}");
    assert!(part.contains("Not all its lines are here"), "{part}");
    assert!(
        unread.contains("its orders are not known") && !unread.contains("in no payout"),
        "{unread}"
    );
    assert_eq!(seen(None, None, false).0, "announced");
    assert_eq!(seen(Some("reading"), None, false).0, "being read");
    for (reason, word) in [
        ("no_key", "waits for a key"),
        ("not_adding_up", "does not add up"),
        ("no_answer", "not read yet"),
        ("no_end", "not read yet"),
    ] {
        let (shown, words) = seen(Some("reading"), Some(reason), false);
        assert_eq!(shown, word);
        assert!(words.ends_with("Last answer: told so"), "{words}");
    }
    assert_eq!(seen(Some("word of a newer version"), None, false).0, "unknown");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_payout_shows_its_sums_its_orders_and_what_does_not_fit() {
    let Some(d) = Desk::new().await else { return };
    let a = desk_admin(&d);
    assert!(matches!(
        a.panel(query(PAYOUTS, None, None)).await.unwrap().primitive,
        Primitive::Empty { .. }
    ));
    let (good, paid) = d.paid().await;
    let second = VerifiedPayment {
        payment_ref: "second".into(),
        ..payment(&good)
    };
    assert_eq!(d.w.svc().mark_paid(second).await.unwrap(), PaidOutcome::Mismatch);
    let sent_back = PayoutLine {
        refund_ref: Some("by hand".into()),
        ..line("back", Kind::Refund, 100, &paid)
    };
    let fee = PayoutLine {
        payment_ref: None,
        amount: -50,
        fee: 0,
        net: -50,
        ..line("fee", Kind::Fee, 50, "")
    };
    d.till.pays(
        "bad",
        vec![
            line("fits", Kind::Payment, TOTAL, &paid),
            line("less", Kind::Payment, TOTAL - 5, &paid),
            PayoutLine {
                own_amount: None,
                own_currency: None,
                ..line("untold", Kind::Payment, 0, &paid)
            },
            line("nobody", Kind::Payment, 1_000, "nobody"),
            line("second", Kind::Payment, TOTAL, "second"),
            sent_back,
            fee,
            charged(line("gift", Kind::Payment, 700, "ch"), "giftcards", "k"),
        ],
    );
    d.till.pays("fine", vec![line("again", Kind::Payment, TOTAL, &paid)]);
    d.till.put("fine", |p| p.arrives_on = "2027-02-28".into());
    d.told("bad").await;
    d.told("fine").await;
    d.till.pays("untold", Vec::new());
    d.till.put("untold", |p| {
        (p.state, p.closed_at, p.reason) = (PayoutState::Reading, None, Some(PayoutReason::NoKey));
        p.arrives_on = "2027-01-01".into();
    });
    d.told("untold").await;

    let listed = table(a.panel(query(PAYOUTS, None, None)).await.unwrap());
    assert_eq!(cells(&listed, 0), ["2027-02-28", "2027-01-31", "2027-01-01"]);
    assert_eq!(cells(&listed, 4), ["0", "5", "0"]);
    assert_eq!(cells(&listed, 5), ["complete", "complete", "waits for a key"]);
    let net = 3 * TOTAL - 5 + 1_000 - 100 + 700 - 50 - 7 * 3;
    assert_eq!(listed.rows[1].cells[2].value, money(net, "PLN"));
    assert_eq!(listed.rows[1].cells[3].value, money(-50 - 7 * 3, "PLN"));
    assert_eq!(listed.rows[1].cells[0].link, Some(Link::Entity(payout_ref("bad"))));

    let mut after = query(PAYOUTS, None, None);
    after.cursor = Some("fine".into());
    assert_eq!(
        cells(&table(a.panel(after).await.unwrap()), 0),
        ["2027-01-31", "2027-01-01"]
    );
    let mut differing = query(PAYOUTS, None, None);
    differing.params.insert(FILTER_SHOW.into(), ONLY_DIFFERENCES.into());
    assert_eq!(cells(&table(a.panel(differing).await.unwrap()), 0), ["2027-01-31"]);

    let facts = a.panel(of_payout(PAYOUT_FACTS, "bad", None)).await.unwrap();
    let Primitive::PropertyList(facts) = facts.primitive else {
        panic!("the facts are a list");
    };
    let fact = |label: &str| facts.items.iter().find(|(k, _)| k == label).unwrap().1.value.clone();
    assert_eq!(fact("Payments"), money(3 * TOTAL - 5 + 1_000 + 700, "PLN"));
    assert_eq!(fact("Refunds"), money(-100, "PLN"));
    assert_eq!(fact("Fees of the provider"), money(-50 - 7 * 3, "PLN"));
    assert_eq!(fact("To the bank"), money(net, "PLN"));

    let lines = table(a.panel(of_payout(PAYOUT_LINES, "bad", None)).await.unwrap());
    assert_eq!(
        cells(&lines, 5),
        [
            "fits",
            "other amount",
            "other amount",
            "no order",
            "did not pay the order",
            "unknown refund",
            "needs no order",
            "not of the shop: charged for giftcards"
        ]
    );
    assert_eq!(lines.page.total, Some(8));
    let words = &lines.rows[2].cells[5].more[0].value;
    assert!(
        words.starts_with("The provider did not say how much this payment was."),
        "{words}"
    );
    let words = &lines.rows[1].cells[5].more[0].value;
    assert!(
        words.contains(&money(TOTAL - 5, CURRENCY)) && words.contains(&money(TOTAL, CURRENCY)),
        "{words}"
    );
    let number = good.number.clone().unwrap();
    let to_order = &lines.rows[0].cells[1];
    assert_eq!(to_order.value, number);
    let Some(Link::Page { page, params, .. }) = &to_order.link else {
        panic!("the line leads to its order");
    };
    let followed = query(
        ORDERS,
        Some(&params[PAGE_PARAM_SEARCH]),
        Some(&params[PAGE_PARAM_QUEUE_STATE]),
    );
    assert_eq!(page, ORDERS_PAGE);
    let Primitive::WorkQueue(found) = a.panel(followed).await.unwrap().primitive else {
        panic!("the orders are a queue");
    };
    assert_eq!(found.items.len(), 1, "the link shows the order");
    assert_eq!(lines.rows[3].cells[1].value, dash().value);

    let only = table(
        a.panel(of_payout(PAYOUT_LINES, "bad", Some(ONLY_DIFFERENCES)))
            .await
            .unwrap(),
    );
    assert_eq!((only.rows.len(), only.page.total), (5, Some(5)));
    let unread = a.panel(of_payout(PAYOUT_FACTS, "untold", None)).await.unwrap();
    let Primitive::PropertyList(unread) = unread.primitive else {
        panic!("the facts are a list");
    };
    for (label, cell) in &unread.items[..3] {
        assert_eq!(cell.value, dash().value, "{label}");
    }
    let unknown = a.panel(of_payout(PAYOUT_LINES, "no such", None)).await;
    assert_eq!(unknown.unwrap_err().status, Status::NotFound);
    d.w.k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paid_order_in_no_payout_is_listed_and_counted() {
    let Some(d) = Desk::new().await else { return };
    let a = desk_admin(&d);
    let counter = || a.panel(query(NAV_PAYOUTS, None, None));
    assert!(matches!(counter().await.unwrap().primitive, Primitive::Empty { .. }));
    let (newer, _) = d.paid().await;
    let (older, paid) = d.paid().await;
    let (asked_for, _) = d.paid().await;
    d.till.pays("p", vec![line("l", Kind::Payment, TOTAL, &paid)]);
    d.till.put("p", |p| p.state = PayoutState::Failed);
    d.told("p").await;
    for (o, days, provider) in [
        (&newer, 15, Some("fake")),
        (&older, 20, Some("fake")),
        (&asked_for, 30, None),
    ] {
        sqlx::query("UPDATE store.orders SET paid_at = now() - make_interval(days => $2) WHERE id = $1")
            .bind(&o.id)
            .bind(days)
            .execute(&d.w.k.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO store.payout_missing (order_id, paid_at, provider) SELECT id, paid_at, $2 FROM store.orders WHERE id = $1 \
             ON CONFLICT (order_id) DO UPDATE SET paid_at = excluded.paid_at",
        )
        .bind(&o.id)
        .bind(provider)
        .execute(&d.w.k.pool)
        .await
        .unwrap();
    }
    let number = |o: &storeapi::Order| o.number.clone().unwrap();
    let missing = table(a.panel(query(MISSING, None, None)).await.unwrap());
    assert_eq!(cells(&missing, 0), [number(&older), number(&newer)]);
    assert_eq!(cells(&missing, 4), ["20", "15"]);
    assert_eq!(cells(&missing, 5), ["its payout failed", "no payout has it"]);
    assert_eq!(missing.page.total, Some(2));
    let mut after = query(MISSING, None, None);
    after.cursor = Some(older.id.clone());
    assert_eq!(cells(&table(a.panel(after).await.unwrap()), 0), [number(&newer)]);
    let Primitive::Cell(count) = counter().await.unwrap().primitive else {
        panic!("the menu shows a count");
    };
    assert_eq!(count.value, "2");
    d.w.k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn check_again_starts_a_check_of_everything() {
    let Some(d) = Desk::new().await else { return };
    let a = desk_admin(&d);
    d.till.pays("p", vec![line("l", Kind::Payment, 5, "nobody")]);
    d.told("p").await;
    let meta = || async { a.panel(query(PAYOUTS, None, None)).await.unwrap().meta.unwrap() };
    assert_eq!(meta().await, "not checked again yet");
    let pressed = a.invoke(call(CHECK_PAYOUTS, None, &[])).await.unwrap();
    assert!(matches!(pressed, InvokeOutcome::Ok { .. }), "{pressed:?}");
    assert_eq!(meta().await, "being checked again now");
    d.w.svc().payouts_pass(50).await.unwrap();
    assert!(meta().await.starts_with("last checked again "));
    d.w.k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_press_pays_nothing_twice() {
    let Some(d) = Desk::new().await else { return };
    let a = desk_admin(&d);
    assert!(nothing(press(&a, NO).await.unwrap()).starts_with("Nothing new"));
    let (part, part_paid) = paid_at_fake(&d.w.k.s, &d.w.fake).await;
    asked(&d.w.k.s, &ask(&part, &[(0, 1)], UNIT, 0)).await;
    run(&d.w.k.s, &d.w.k.pool, &part.id).await;
    let (_, whole) = paid_at_fake(&d.w.k.s, &d.w.fake).await;
    let request = RefundRequest {
        order_id: whole.order_id.clone(),
        payment_ref: whole.payment_ref.clone(),
        amount: whole.amount,
        currency: whole.currency.clone(),
        idempotency_key: "whole".into(),
    };
    let reversal = d.w.fake.refund(&request).await.unwrap();

    let pressed = press(&a, YES).await.unwrap();
    assert!(matches!(pressed, InvokeOutcome::Ok { .. }), "{pressed:?}");
    let (handed, stray) = d.till.pressed.lock().unwrap().last().cloned().unwrap();
    assert!(stray);
    let seen: Vec<_> = handed
        .iter()
        .map(|h| (h.kind, h.payment_ref.as_str(), h.amount))
        .collect();
    let (part_ref, whole_ref) = (part_paid.payment_ref.as_str(), whole.payment_ref.as_str());
    assert_eq!(
        seen,
        [
            (HandedKind::Payment, part_ref, part_paid.amount),
            (HandedKind::Refund, part_ref, UNIT),
            (HandedKind::Payment, whole_ref, whole.amount),
            (HandedKind::Refund, whole_ref, whole.amount),
        ]
    );
    assert_eq!(handed[3].refund_ref, Some(reversal));

    // The copy is not here yet, so all of it is handed over again and `payments` leaves it out.
    assert!(nothing(press(&a, NO).await.unwrap()).starts_with("Nothing new"));
    let as_line = |(n, h): (usize, &Handed)| {
        let kind = if h.refund_ref.is_some() {
            Kind::Refund
        } else {
            Kind::Payment
        };
        PayoutLine {
            refund_ref: h.refund_ref.clone(),
            ..line(&n.to_string(), kind, h.amount, &h.payment_ref)
        }
    };
    d.till.pays("p", handed.iter().enumerate().map(as_line).collect());
    d.told("p").await;
    assert!(nothing(press(&a, NO).await.unwrap()).starts_with("Nothing new"));
    assert_eq!(d.till.pressed.lock().unwrap().last().unwrap().0, Vec::<Handed>::new());
    let lines = table(a.panel(of_payout(PAYOUT_LINES, "p", None)).await.unwrap());
    assert_eq!(
        cells(&lines, 5)[..3],
        ["fits"; 3],
        "what is handed over fits its orders"
    );
    d.w.k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_press_hands_over_the_oldest_and_says_that_more_is_left() {
    let Some(d) = Desk::new().await else { return };
    d.run(
        "INSERT INTO store.fake_sessions (id, order_id, amount, currency, expires_at, state, created_at) \
         SELECT 's' || n, 'o' || n, 100, 'PLN', now(), CASE n WHEN 1 THEN 'chargeback' WHEN 2 THEN 'open' ELSE 'paid' END, \
                now() + make_interval(secs => n) FROM generate_series(1, 202) n",
    )
    .await;
    let a = desk_admin(&d);
    let InvokeOutcome::Ok { message, .. } = press(&a, NO).await.unwrap() else {
        panic!("a payout is made");
    };
    assert!(message.contains("press again"), "{message}");
    let (handed, _) = d.till.pressed.lock().unwrap().last().cloned().unwrap();
    assert_eq!(handed.len(), MAX_HANDED);
    let ends = (handed[0].payment_ref.as_str(), handed[199].payment_ref.as_str());
    assert_eq!(ends, ("fp_s1", "fp_s201"));
    assert!(handed.iter().all(|h| h.kind == HandedKind::Payment));

    // That payout is never read, so its payments stay the oldest; the one after them still gets its turn.
    assert!(matches!(press(&a, NO).await.unwrap(), InvokeOutcome::Ok { .. }));
    {
        let pressed = d.till.pressed.lock().unwrap();
        let (last, _) = pressed.last().unwrap();
        assert_eq!((pressed.len(), last.len()), (3, 1));
        assert_eq!(last[0].payment_ref, "fp_s202");
    }
    assert!(nothing(press(&a, NO).await.unwrap()).starts_with("Nothing new"));
    d.w.k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_press_that_cannot_make_a_payout_says_why() {
    let Some(d) = Desk::new().await else { return };
    let a = desk_admin(&d);
    let fails = |e: Error| *d.till.fails.lock().unwrap() = Some(e);
    fails(Error::unavailable(paymentsapi::NO_PROVIDER));
    assert!(nothing(press(&a, NO).await.unwrap()).contains("no secret yet"));
    fails(Error::not_found("no handler for method payments.pretend"));
    assert!(nothing(press(&a, NO).await.unwrap()).contains("older version"));
    fails(Error::unavailable("no answer"));
    let lost = press(&a, NO).await.unwrap_err();
    assert_eq!(lost.status, Status::Unavailable);
    assert!(lost.msg.contains("press again"), "{}", lost.msg);
    let odd = press(&a, "maybe").await.unwrap();
    assert!(matches!(odd, InvokeOutcome::FieldErrors(_)), "{odd:?}");
    d.w.k.close().await;

    let Some(k) = crate::vat::tests::Kit::new().await else {
        return;
    };
    let off = admin(k.s.svc(), &k.pool, None);
    let panel = off.panel(query(PRETENDED, None, None)).await.unwrap();
    assert!(matches!(panel.primitive, Primitive::Empty { .. }));
    assert!(nothing(press(&off, NO).await.unwrap()).contains("is off"));
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_with_a_gift_card_is_shown_with_what_its_payment_was_to_be() {
    let Some(d) = Desk::new().await else { return };
    let a = desk_admin(&d);
    let o = d.w.open().await;
    sqlx::query(
        "INSERT INTO store.order_cards (order_id, user_id, card_id, currency, state, at_most, least_left, amount) \
         VALUES ($1, 'u', 'c', $2, 'held', 100, 0, 100)",
    )
    .bind(&o.id)
    .bind(CURRENCY)
    .execute(&d.w.k.pool)
    .await
    .unwrap();
    let fact = VerifiedPayment {
        amount: TOTAL - 100,
        ..payment(&o)
    };
    let paid = fact.payment_ref.clone();
    assert_eq!(d.w.svc().mark_paid(fact).await.unwrap(), PaidOutcome::Paid);
    d.till.pays("p", vec![line("l", Kind::Payment, TOTAL - 5, &paid)]);
    d.told("p").await;
    d.run(
        "INSERT INTO store.payout_missing (order_id, paid_at, provider) \
         SELECT id, paid_at, 'fake' FROM store.orders WHERE paid_at IS NOT NULL",
    )
    .await;
    let rest = money(TOTAL - 100, CURRENCY);
    let lines = table(a.panel(of_payout(PAYOUT_LINES, "p", None)).await.unwrap());
    let words = &lines.rows[0].cells[5].more[0].value;
    assert!(words.contains(&format!("was to be {rest}")), "{words}");
    let missing = table(a.panel(query(MISSING, None, None)).await.unwrap());
    assert_eq!(cells(&missing, 2), [rest]);
    d.w.k.close().await;
}
