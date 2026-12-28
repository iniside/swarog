use std::time::Duration;

use opsapi::{Identity, Status};
use storeapi::{
    ApprovalState, ApprovalVerdict, CartLine, CompanyQuote, Order, OrderState, VatBreakdown, CHECKOUT_KEY_USED,
    CHECKOUT_TOTAL_CHANGED, COMPANY_APPROVAL_CHANGED, COMPANY_NOT_ALLOWED, COMPANY_OVER_LIMIT,
};

use super::*;
use crate::checkout_code_tests::{conflict, over_edge, pid, refused, wait_blocked_by};
use crate::company_approval_decisions::tests::{decide, give_roles, MANAGER};
use crate::company_approvals::changes_tests::wait_queued;
use crate::company_approvals::tests::setup;
use crate::company_checkout::tests::anna;
use crate::company_prices::tests::{told, COMPANY, OTHER};
use crate::delivery::tests::{settings as method_settings, CURRENCY};
use crate::delivery::MethodSettings;
use crate::order_delivery::tests::PRICE;
use crate::order_tests::{line, payment};
use crate::orders::CheckoutRequest;
use crate::vat::tests::Kit;
use crate::PaidOutcome;

impl Kit {
    /// A request for the lines that stands as approved.
    async fn approved(&self, lines: &[CartLine]) -> String {
        let id = self.ask(&self.over(lines).await).await.unwrap().id;
        self.put(&id, "approved", 3_600.0).await;
        id
    }

    async fn quote_with(&self, lines: &[CartLine], method: &str, id: &str) -> CompanyQuote {
        let (lines, method) = (lines.to_vec(), Some(method.to_owned()));
        let svc = self.s.svc();
        svc.quote_company_cart(anna(), COMPANY.into(), lines, None, method, Some(id.into()))
            .await
            .unwrap()
    }

    /// A fresh checkout of the lines, by courier at what they cost now.
    async fn with(&self, lines: &[CartLine], id: &str) -> CheckoutRequest {
        CheckoutRequest {
            approval_id: Some(id.into()),
            ..self.for_company(lines, self.company_quote(lines).await.total)
        }
    }

    fn pressed(&self, request: &CheckoutRequest) -> tokio::task::JoinHandle<Result<Order, Error>> {
        let (svc, request) = (self.s.svc().clone(), request.clone());
        tokio::spawn(async move { svc.checkout(anna(), request).await })
    }

    async fn cancel(&self, order: &Order) {
        self.s.svc().cancel_order(anna(), order.id.clone()).await.unwrap();
    }

    async fn pay(&self, order: &Order) -> PaidOutcome {
        self.s.svc().mark_paid(payment(order)).await.unwrap()
    }

    async fn standing(&self, id: &str) -> (ApprovalState, Option<String>) {
        let now = self.one(COMPANY, id).await.unwrap();
        (now.state, now.order_id)
    }
}

#[test]
fn an_approval_counts_for_the_same_goods_at_the_same_or_a_lower_price() {
    let terms = Terms {
        standing: "approved".into(),
        order_id: None,
        currency: "PLN".into(),
        total: 1_000,
        net_total: 800,
        delivery_key: Some("courier".into()),
        product_ids: vec!["a".into(), "b".into()],
        quantities: vec![3, 1],
    };
    let vat = |net| VatBreakdown {
        net,
        vat: 0,
        gross: net,
        rates: Vec::new(),
    };
    let lines = [line("a", 1), line("b", 1), line("a", 2)];
    let judge = |lines: &[CartLine], left_out: &[u32], currency, method, total, net: Option<i64>| {
        let vat = net.map(vat);
        let cart = Priced {
            lines,
            left_out,
            currency,
            method,
            total,
            vat: vat.as_ref(),
        };
        misfit(Some(&terms), &cart)
    };
    let courier = Some("courier");
    for (total, net) in [(1_000, Some(800)), (1, Some(1)), (1_000, None)] {
        assert_eq!(judge(&lines, &[], "PLN", courier, total, net), None);
    }
    let higher = Some(Misfit::HigherTotal);
    assert_eq!(judge(&lines, &[], "PLN", courier, 1_001, Some(800)), higher);
    assert_eq!(
        judge(&lines, &[], "PLN", courier, 1_000, Some(801)),
        higher,
        "another rate"
    );
    assert_eq!(judge(&lines, &[], "EUR", courier, 1, Some(1)), higher);
    for method in [None, Some("locker")] {
        let judged = judge(&lines, &[], "PLN", method, 1, Some(1));
        assert_eq!(judged, Some(Misfit::OtherDelivery));
    }
    let others = |lines: &[CartLine], left_out: &[u32], at: &[u32], missing: &[&str]| {
        let want = Misfit::OtherLines {
            lines: at.to_vec(),
            missing: missing.iter().map(|id| id.to_string()).collect(),
        };
        assert_eq!(judge(lines, left_out, "PLN", courier, 1, Some(1)), Some(want));
    };
    others(&[line("a", 2), line("b", 1), line("a", 2)], &[], &[0, 2], &[]);
    others(&[line("a", 2), line("b", 1)], &[], &[0], &[]);
    others(&[line("a", 3)], &[], &[], &["b"]);
    others(&[line("a", 3), line("c", 1), line("b", 1)], &[], &[1], &[]);
    others(&lines, &[1], &[1], &[]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approved_order_is_made_once_whatever_the_limit_is_now() {
    let Some((k, companies)) = setup().await else { return };
    give_roles(&companies);
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    let lines = [line(&pan, 3)];
    companies.limit(Some((2_000, CURRENCY)));
    let asked = k.ask(&k.over(&lines).await).await.unwrap();
    let id = asked.id.clone();
    decide(k.s.svc(), MANAGER, &id, 1, ApprovalVerdict::Approved, None)
        .await
        .unwrap();
    companies.limit(Some((1, CURRENCY)));

    let (front, _, running) = over_edge(k.s.svc()).await;
    let method = Some(k.s.courier.clone());
    let quote = front.quote_company_cart(anna(), COMPANY.into(), lines.to_vec(), None, method, Some(id.clone()));
    let quote = quote.await.unwrap();
    assert_eq!(
        (&quote.obstacle, &quote.approval),
        (&None, &Some(ApprovalFit::default()))
    );
    let plain = k.company_quote(&lines).await;
    assert_eq!(
        (plain.obstacle.unwrap().reason.as_str(), plain.approval),
        (COMPANY_OVER_LIMIT, None)
    );

    let r = k.with(&lines, &id).await;
    let press = |r: CheckoutRequest| {
        front.start_checkout(
            anna(),
            r.lines,
            r.key,
            r.delivery_method,
            r.shown_total,
            r.code,
            r.company_id,
            r.approval_id,
        )
    };
    let o = press(r.clone()).await.unwrap();
    assert_eq!((o.total, o.approval_id.as_ref()), (asked.total, Some(&id)));
    let of_company = front.company_order(Identity::user(MANAGER), COMPANY.into(), o.id.clone());
    assert_eq!(of_company.await.unwrap().approval_id.as_ref(), Some(&id));
    running.close();
    assert_eq!(k.standing(&id).await, (ApprovalState::Ordered, Some(o.id.clone())));

    // The key names the request too, and answers its order however the request stands.
    k.put(&id, "approved", -1.0).await;
    assert_eq!(k.press(&r).await.unwrap(), o);
    let second = k.approved(&lines).await;
    for other in [None, Some(second.clone())] {
        let other = CheckoutRequest {
            approval_id: other,
            ..r.clone()
        };
        assert_eq!(refused(k.press(&other).await), conflict(CHECKOUT_KEY_USED));
    }

    let fresh = k.with(&lines, &id).await;
    assert_eq!(refused(k.press(&fresh).await), conflict(COMPANY_APPROVAL_USED));
    let quote = k.quote_with(&lines, &k.s.courier, &id).await;
    assert_eq!(quote.obstacle.unwrap().reason, COMPANY_OVER_LIMIT);
    let fit = quote.approval.unwrap();
    assert_eq!(
        (fit.reason.as_deref(), fit.order_id),
        (Some(COMPANY_APPROVAL_USED), Some(o.id))
    );
    let without = CheckoutRequest {
        approval_id: None,
        ..fresh
    };
    assert_eq!(refused(k.press(&without).await), conflict(COMPANY_OVER_LIMIT));

    // The approval gives no right to buy and does not change what was shown.
    let good = k.with(&lines, &second).await;
    let private = CheckoutRequest {
        company_id: None,
        ..good.clone()
    };
    assert_eq!(k.press(&private).await.unwrap_err().status, Status::Invalid);
    let unseen = CheckoutRequest {
        shown_total: Some(1),
        ..good.clone()
    };
    assert_eq!(refused(k.press(&unseen).await), conflict(CHECKOUT_TOTAL_CHANGED));
    companies.removed.store(true, std::sync::atomic::Ordering::SeqCst);
    let not_allowed = (Status::Forbidden, COMPANY_NOT_ALLOWED.to_owned());
    assert_eq!(refused(k.press(&good).await), not_allowed);
    assert_eq!(k.made().await, (1, 3), "nothing more was made or held");
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approval_that_does_not_fit_is_refused_over_the_limit_and_under_it() {
    let Some((k, companies)) = setup().await else { return };
    companies.limit(Some((1, CURRENCY)));
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    let lid = k.product("lid", 500, Some(800)).await;
    let rated = MethodSettings {
        vat_rate_bp: Some(2_300),
        ..method_settings(PRICE)
    };
    let another = k.s.add(&rated).await;
    let good = [line(&pan, 2), line(&lid, 1)];
    let id = k.approved(&good).await;
    let (theirs, elsewhere) = (k.approved(&good).await, k.approved(&good).await);
    sqlx::query(
        "UPDATE store.company_approvals SET user_id = CASE WHEN id = $1 THEN 'bob' ELSE user_id END, \
                company_id = CASE WHEN id = $2 THEN $3 ELSE company_id END",
    )
    .bind(&theirs)
    .bind(&elsewhere)
    .bind(OTHER)
    .execute(&k.pool)
    .await
    .unwrap();

    let refuses = async |lines: &[CartLine], method: &str, id: &str, want: ApprovalFit| {
        let word = want.reason.clone().unwrap();
        for limit in [Some((1, CURRENCY)), None] {
            companies.limit(limit);
            let quote = k.quote_with(lines, method, id).await;
            assert_eq!(quote.approval.as_ref(), Some(&want), "{limit:?}");
            assert_eq!(quote.obstacle.is_some(), limit.is_some(), "{word}: the limit counts");
            let request = CheckoutRequest {
                approval_id: Some(id.into()),
                delivery_method: Some(method.into()),
                ..k.for_company(lines, quote.total)
            };
            assert_eq!(refused(k.press(&request).await), conflict(&word), "{limit:?}");
        }
    };
    let courier = k.s.courier.as_str();
    let why = |word: &str| ApprovalFit {
        reason: Some(word.into()),
        ..ApprovalFit::default()
    };
    for hidden in [theirs.as_str(), &elsewhere, OTHER, "x", "a\0b"] {
        refuses(&good, courier, hidden, why(COMPANY_APPROVAL_UNKNOWN)).await;
    }
    for state in ["waiting", "changes_wanted", "rejected", "withdrawn"] {
        k.put(&id, state, 3_600.0).await;
        refuses(&good, courier, &id, why(COMPANY_APPROVAL_NOT_APPROVED)).await;
    }
    k.put(&id, "approved", -1.0).await;
    refuses(&good, courier, &id, why(COMPANY_APPROVAL_EXPIRED)).await;
    k.put(&id, "approved", 3_600.0).await;
    let other_lines = ApprovalFit {
        lines: vec![0],
        missing: vec![lid.clone()],
        ..why(COMPANY_APPROVAL_OTHER_LINES)
    };
    refuses(&[line(&pan, 1)], courier, &id, other_lines).await;
    refuses(&good, &another, &id, why(COMPANY_APPROVAL_OTHER_DELIVERY)).await;
    k.product("pan", 1_231, Some(2_300)).await;
    refuses(&good, courier, &id, why(COMPANY_APPROVAL_HIGHER_TOTAL)).await;
    // The same gross total at a lower rate is a higher net one.
    k.product("pan", 1_230, Some(800)).await;
    refuses(&good, courier, &id, why(COMPANY_APPROVAL_HIGHER_TOTAL)).await;
    assert_eq!(k.made().await, (0, 0), "nothing was made and nothing is held");
    assert_eq!(k.standing(&id).await, (ApprovalState::Approved, None));

    // A lower price and lines in another order need no new approval, and an order under the limit uses it up.
    k.product("pan", 1_000, Some(2_300)).await;
    companies.limit(None);
    let request = k.with(&[line(&lid, 1), line(&pan, 1), line(&pan, 1)], &id).await;
    let o = k.press(&request).await.unwrap();
    assert_eq!((o.total, o.approval_id.as_ref()), (2_500 + PRICE, Some(&id)));
    let again = k.with(&good, &id).await;
    assert_eq!(refused(k.press(&again).await), conflict(COMPANY_APPROVAL_USED));
    let without = CheckoutRequest {
        approval_id: None,
        ..again
    };
    assert_eq!(k.press(&without).await.unwrap().approval_id, None, "as today");
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_order_gives_the_approval_back_and_a_payment_does_not() {
    let Some((k, companies)) = setup().await else { return };
    companies.limit(Some((1, CURRENCY)));
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    let lines = [line(&pan, 1)];
    let id = k.approved(&lines).await;
    let first = k.press(&k.with(&lines, &id).await).await.unwrap();
    k.cancel(&first).await;
    assert_eq!(k.standing(&id).await, (ApprovalState::Approved, None));
    let second = k.press(&k.with(&lines, &id).await).await.unwrap();

    // The late payment is for the operator, and the order made since can still be paid.
    assert_eq!(k.pay(&first).await, PaidOutcome::PaidAfterCancel);
    let late = k.s.svc().load_order(&first.id).await.unwrap().unwrap();
    assert_eq!((late.state, late.attention.len()), (OrderState::Paid, 1));
    assert_eq!(k.standing(&id).await, (ApprovalState::Ordered, Some(second.id.clone())));
    assert_eq!(k.pay(&second).await, PaidOutcome::Paid);
    let third = k.with(&lines, &id).await;
    assert_eq!(refused(k.press(&third).await), conflict(COMPANY_APPROVAL_USED), "paid");

    // Paid late while the next checkout waits for the products: it sees the payment.
    let id = k.approved(&lines).await;
    let first = k.press(&k.with(&lines, &id).await).await.unwrap();
    k.cancel(&first).await;
    let next = k.with(&lines, &id).await;
    let mut tx = k.pool.begin().await.unwrap();
    let holder = pid(&mut tx).await;
    let paid = k.s.svc().mark_paid_on(&mut tx, &payment(&first)).await.unwrap();
    assert_eq!(paid, PaidOutcome::PaidAfterCancel);
    let waiting = k.pressed(&next);
    wait_blocked_by(&k.pool, holder).await;
    tx.commit().await.unwrap();
    assert_eq!(refused(waiting.await.unwrap()), conflict(COMPANY_APPROVAL_USED));
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn of_two_at_once_with_one_approval_the_first_counts() {
    let Some((k, companies)) = setup().await else { return };
    companies.limit(Some((1, CURRENCY)));
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    let lines = [line(&pan, 1)];
    let hold = async |id: &str| {
        let mut tx = k.pool.begin().await.unwrap();
        let holder = pid(&mut tx).await;
        sqlx::query("SELECT 1 FROM store.company_approvals WHERE id = $1 FOR UPDATE")
            .bind(id)
            .execute(&mut *tx)
            .await
            .unwrap();
        (tx, holder)
    };
    for same_key in [false, true] {
        let id = k.approved(&lines).await;
        let one = k.with(&lines, &id).await;
        let two = if same_key {
            one.clone()
        } else {
            k.with(&lines, &id).await
        };
        let (tx, holder) = hold(&id).await;
        let one = k.pressed(&one);
        wait_blocked_by(&k.pool, holder).await;
        let two = k.pressed(&two);
        wait_queued(&k, 2).await;
        tx.commit().await.unwrap();
        let (one, two) = (one.await.unwrap().unwrap(), two.await.unwrap());
        if same_key {
            assert_eq!(two.unwrap(), one);
        } else {
            assert_eq!(refused(two), conflict(COMPANY_APPROVAL_USED));
        }
        assert_eq!(k.standing(&id).await, (ApprovalState::Ordered, Some(one.id)));
    }

    for order_first in [true, false] {
        let id = k.approved(&lines).await;
        let request = k.with(&lines, &id).await;
        let withdraw = || {
            let (svc, id) = (k.s.svc().clone(), id.clone());
            let seen = Some(ApprovalState::Approved);
            tokio::spawn(async move { svc.withdraw_company_approval(anna(), COMPANY.into(), id, seen, 1).await })
        };
        let (tx, holder) = hold(&id).await;
        let (order, withdrawn);
        if order_first {
            order = k.pressed(&request);
            wait_blocked_by(&k.pool, holder).await;
            withdrawn = withdraw();
        } else {
            withdrawn = withdraw();
            wait_blocked_by(&k.pool, holder).await;
            order = k.pressed(&request);
        }
        wait_queued(&k, 2).await;
        tx.commit().await.unwrap();
        let (order, withdrawn) = (order.await.unwrap(), withdrawn.await.unwrap());
        if order_first {
            order.unwrap();
            assert_eq!(told(withdrawn), conflict(COMPANY_APPROVAL_CHANGED));
        } else {
            withdrawn.unwrap();
            assert_eq!(refused(order), conflict(COMPANY_APPROVAL_NOT_APPROVED));
        }
    }

    // It runs out while the checkout, which began in time, waits for it.
    let id = k.approved(&lines).await;
    let request = k.with(&lines, &id).await;
    k.put(&id, "approved", 2.0).await;
    let (tx, holder) = hold(&id).await;
    let late = k.pressed(&request);
    wait_blocked_by(&k.pool, holder).await;
    tokio::time::sleep(Duration::from_millis(2_100)).await;
    tx.commit().await.unwrap();
    assert_eq!(refused(late.await.unwrap()), conflict(COMPANY_APPROVAL_EXPIRED));
    k.close().await;
}
