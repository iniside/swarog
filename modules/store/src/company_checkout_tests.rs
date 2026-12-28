use std::sync::atomic::Ordering;
use std::sync::Arc;

use opsapi::{Error, Identity, Status};
use storeapi::{
    CartLine, CompanyQuote, Order, CHECKOUT_KEY_USED, CHECKOUT_SHOWN_TOTAL_MISSING, CHECKOUT_TOTAL_CHANGED,
    CODE_NOT_FOR_COMPANY, COMPANY_NOT_ALLOWED, COMPANY_NO_ANSWER, COMPANY_OVER_LIMIT, COMPANY_VAT_UNKNOWN,
};

use crate::checkout_code_tests::{cart, conflict, over_edge, refused};
use crate::company_prices::tests::{assign, feed, Companies, BUYER, COMPANY, OTHER};
use crate::delivery::tests::CURRENCY;
use crate::order_company::tests::bistro;
use crate::order_delivery::tests::{paid_event, PRICE};
use crate::order_tests::{line, payment};
use crate::orders::{CheckoutRequest, PaidOutcome};
use crate::partial_refund_tests::{ask, asked, status};
use crate::product_sets::tests as sets;
use crate::vat::tests::Kit;

/// A shop whose courier has a rate, and the `companies` it asks. `COMPANY` has the list "7".
pub(crate) async fn setup() -> Option<(Kit, Arc<Companies>)> {
    let k = Kit::new().await?;
    let companies = Arc::new(Companies::default());
    let _ = k.s.svc().companies.set(companies.clone());
    k.courier_rate(1, Some(2_300)).await;
    assign(&k.pool, Some("7")).await;
    Some((k, companies))
}

pub(crate) fn anna() -> Identity {
    Identity::user(BUYER)
}

impl Kit {
    pub(crate) fn for_company(&self, lines: &[CartLine], shown_total: i64) -> CheckoutRequest {
        CheckoutRequest {
            company_id: Some(COMPANY.into()),
            ..cart(lines, None, Some(&self.s.courier), shown_total)
        }
    }

    pub(crate) async fn company_quote(&self, lines: &[CartLine]) -> CompanyQuote {
        let method = Some(self.s.courier.clone());
        let quoted = self
            .s
            .svc()
            .quote_company_cart(anna(), COMPANY.into(), lines.to_vec(), None, method, None);
        quoted.await.unwrap()
    }

    pub(crate) async fn press(&self, request: &CheckoutRequest) -> Result<Order, Error> {
        self.s.svc().checkout(anna(), request.clone()).await
    }

    /// The orders of `BUYER` and the pieces held for them.
    pub(crate) async fn made(&self) -> (i64, i64) {
        sqlx::query_as(
            "SELECT count(*), COALESCE((SELECT sum(r.quantity) FROM store.reservations r), 0)::bigint \
               FROM store.orders WHERE user_id = $1",
        )
        .bind(BUYER)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_for_a_company_is_the_quote_it_was_shown() {
    let Some((k, _)) = setup().await else { return };
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    let lid = k.product("lid", 500, Some(800)).await;
    let pin = k.product("pin", 150, Some(2_300)).await;
    let rows = [("pan", 5, 1_107), ("lid", 1, 900), ("pin", 1, 1)];
    feed(k.s.svc(), 1, "7", CURRENCY, &rows).await;
    // It lowers a cart of both for everybody else.
    sets::add(k.s.svc(), &sets::settings(10, &[&[&pan], &[&lid]])).await;

    let carts = [
        (vec![line(&pan, 4), line(&lid, 1)], 4 * 1_230 + 500, PRICE),
        // The break counts all pieces of the product, also those of another line.
        (
            vec![line(&pan, 3), line(&lid, 1), line(&pan, 2)],
            5 * 1_107 + 500,
            PRICE,
        ),
        // Free from 20000 at the prices of the company, not at the public ones.
        (vec![line(&pan, 17)], 17 * 1_107, PRICE),
        (vec![line(&pan, 19)], 19 * 1_107, 0),
    ];
    for (lines, products, delivery) in carts {
        let quote = k.company_quote(&lines).await;
        assert_eq!((quote.products_total, quote.delivery), (products, Some(delivery)));
        let o = k.press(&k.for_company(&lines, quote.total)).await.unwrap();
        assert_eq!((o.total, &o.vat), (quote.total, &quote.vat));
        assert_eq!((&o.company, o.sets.len()), (&Some(bistro()), 0));
        let kept: Vec<_> = o
            .lines
            .iter()
            .map(|l| {
                (
                    l.product_id.as_str(),
                    l.quantity,
                    l.unit_price,
                    l.net_price,
                    l.net_total,
                )
            })
            .collect();
        let shown: Vec<_> = quote
            .lines
            .iter()
            .map(|l| {
                (
                    l.product_id.as_str(),
                    l.quantity,
                    l.unit_price,
                    l.net_price,
                    l.net_total,
                )
            })
            .collect();
        assert_eq!(kept, shown);
        let kept = o.delivery.as_ref().unwrap();
        assert_eq!((Some(kept.price), kept.net_price), (quote.delivery, quote.delivery_net));
        let sum: i64 = o.lines.iter().map(|l| l.unit_price * l.quantity).sum();
        assert_eq!(sum + kept.price, o.total);
    }

    // Without a method the list would take the pin below the smallest payable total. The public price counts.
    sqlx::query("UPDATE store.delivery_methods SET active = false")
        .execute(&k.pool)
        .await
        .unwrap();
    let pins = [line(&pin, 1)];
    let quoted =
        k.s.svc()
            .quote_company_cart(anna(), COMPANY.into(), pins.to_vec(), None, None, None);
    assert_eq!(quoted.await.unwrap().total, 150);
    let request = CheckoutRequest {
        delivery_method: None,
        ..k.for_company(&pins, 150)
    };
    assert_eq!(k.press(&request).await.unwrap().total, 150);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_checkout_for_a_company_makes_no_order() {
    let Some((k, companies)) = setup().await else { return };
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    let lid = k.product("lid", 500, None).await;
    feed(k.s.svc(), 1, "7", CURRENCY, &[("pan", 1, 1_107)]).await;
    let one = [line(&pan, 1)];
    let shown = k.company_quote(&one).await.total;
    assert_eq!(shown, 1_107 + PRICE);
    let good = k.for_company(&one, shown);

    let unseen = CheckoutRequest {
        shown_total: None,
        ..good.clone()
    };
    let missing = (Status::Invalid, CHECKOUT_SHOWN_TOTAL_MISSING.to_owned());
    assert_eq!(refused(k.press(&unseen).await), missing);
    let coded = CheckoutRequest {
        code: Some("TENTH".into()),
        ..good.clone()
    };
    assert_eq!(refused(k.press(&coded).await), conflict(CODE_NOT_FOR_COMPANY));
    let public = k.for_company(&one, 1_230 + PRICE);
    assert_eq!(refused(k.press(&public).await), conflict(CHECKOUT_TOTAL_CHANGED));

    let unrated = [line(&pan, 1), line(&lid, 2)];
    let total = k.company_quote(&unrated).await.total;
    let e = k.press(&k.for_company(&unrated, total)).await.unwrap_err();
    assert!(
        e.msg.contains("the lines 1 (counted from 0)") && !e.msg.contains("delivery"),
        "{}",
        e.msg
    );
    assert_eq!(refused(Err(e)), conflict(COMPANY_VAT_UNKNOWN));
    k.courier_rate(2, None).await;
    assert_eq!(
        refused(k.press(&good).await),
        conflict(COMPANY_VAT_UNKNOWN),
        "the paid delivery"
    );

    let not_allowed = (Status::Forbidden, COMPANY_NOT_ALLOWED.to_owned());
    for company in [OTHER, "not-an-id", ""] {
        let other = CheckoutRequest {
            company_id: Some(company.into()),
            ..good.clone()
        };
        assert_eq!(refused(k.press(&other).await), not_allowed, "{company:?}");
    }
    let stranger = k.s.svc().checkout(Identity::user("bob"), good.clone()).await;
    assert_eq!(refused(stranger), not_allowed);
    *companies.fails.lock().unwrap() = Some(Error::not_found("no such method"));
    let no_answer = (Status::Unavailable, COMPANY_NO_ANSWER.to_owned());
    assert_eq!(refused(k.press(&good).await), no_answer);
    assert_eq!(k.made().await, (0, 0), "nothing was made and nothing is held");

    let private = cart(&one, None, Some(&k.s.courier), 1_230 + PRICE);
    let private = k.press(&private).await.unwrap();
    assert_eq!((private.total, private.company), (1_230 + PRICE, None), "it never asks");

    // The same key works once everything in its way is gone.
    *companies.fails.lock().unwrap() = None;
    k.courier_rate(3, Some(2_300)).await;
    feed(k.s.svc(), 2, "7", CURRENCY, &[("pan", 1, 984)]).await;
    assert_eq!(
        refused(k.press(&good).await),
        conflict(CHECKOUT_TOTAL_CHANGED),
        "a new list came"
    );
    let again = CheckoutRequest {
        shown_total: Some(k.company_quote(&one).await.total),
        ..good
    };
    assert_eq!(k.press(&again).await.unwrap().total, 984 + PRICE);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_checkout_over_the_limit_the_buyer_has_now_is_refused() {
    let Some((k, companies)) = setup().await else { return };
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    let one = [line(&pan, 1)];
    let shown = k.company_quote(&one).await;
    let net = shown.vat.as_ref().unwrap().net;
    let fresh = || k.for_company(&one, shown.total);

    companies.limit(Some((net, CURRENCY)));
    assert_eq!(k.company_quote(&one).await.obstacle, None);
    let request = fresh();
    let made = k.press(&request).await.unwrap();
    assert_eq!(made.vat.as_ref().unwrap().net, net, "at the limit");

    // Lowered after the quote.
    companies.limit(Some((net - 1, CURRENCY)));
    let lowered = fresh();
    let e = k.press(&lowered).await.unwrap_err();
    let start = format!("{COMPANY_OVER_LIMIT}: {} {CURRENCY}: ", net - 1);
    assert!(e.msg.starts_with(&start), "{}", e.msg);
    assert_eq!(refused(Err(e)), conflict(COMPANY_OVER_LIMIT));
    assert_eq!(k.press(&request).await.unwrap(), made, "a repeat is not judged again");
    assert_eq!(k.made().await, (1, 1), "nothing more was made or held");

    companies.limit(Some((1_000_000, "EUR")));
    assert_eq!(refused(k.press(&lowered).await), conflict(COMPANY_OVER_LIMIT));
    let private = cart(&one, None, Some(&k.s.courier), shown.total);
    assert_eq!(k.press(&private).await.unwrap().company, None, "no limit of a company");

    // The products alone are under it, the delivery crosses it.
    companies.limit(Some((1_000, CURRENCY)));
    assert_eq!(refused(k.press(&lowered).await), conflict(COMPANY_OVER_LIMIT));

    companies.limit(None);
    assert_eq!(
        k.press(&lowered).await.unwrap().total,
        shown.total,
        "the same key works"
    );
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_answers_its_order_and_never_one_of_another_buyer() {
    let Some((k, companies)) = setup().await else { return };
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    let one = [line(&pan, 1)];
    // No list is fed, so an order for the company costs the same as a private one.
    let total = 1_230 + PRICE;
    let request = k.for_company(&one, total);
    let as_company = |company: Option<&str>, r: &CheckoutRequest| CheckoutRequest {
        company_id: company.map(Into::into),
        ..r.clone()
    };
    let made = k.press(&request).await.unwrap();
    let private = as_company(None, &k.for_company(&one, total));
    let private_order = k.press(&private).await.unwrap();
    assert_eq!(private_order.company, None);

    let differs = [
        as_company(None, &request),
        as_company(Some(OTHER), &request),
        as_company(Some(COMPANY), &private),
    ];
    let removed = |gone: bool| companies.removed.store(gone, Ordering::SeqCst);
    for state in ["he buys", "removed", "no answer"] {
        removed(state == "removed");
        *companies.fails.lock().unwrap() = (state == "no answer").then(|| Error::unavailable("down"));
        assert_eq!(k.press(&request).await.unwrap(), made, "{state}");
        let upper = as_company(Some(&COMPANY.to_uppercase()), &request);
        assert_eq!(k.press(&upper).await.unwrap(), made, "{state}");
        for r in &differs {
            assert_eq!(refused(k.press(r).await), conflict(CHECKOUT_KEY_USED), "{state}: {r:?}");
        }
    }
    *companies.fails.lock().unwrap() = None;
    removed(true);
    let fresh = k.for_company(&one, total);
    let not_allowed = (Status::Forbidden, COMPANY_NOT_ALLOWED.to_owned());
    assert_eq!(refused(k.press(&fresh).await), not_allowed, "removed after the quote");
    assert_eq!(k.made().await.0, 2);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_company_gets_back_what_it_paid_and_its_order_crosses_the_edge() {
    let Some((k, _)) = setup().await else { return };
    let plane = asyncevents::Plane::new(k.pool.clone(), testdb::dsn().to_string()).unwrap();
    plane.migrate().await.unwrap();
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    feed(k.s.svc(), 1, "7", CURRENCY, &[("pan", 5, 1_107)]).await;
    let total = 5 * 1_107 + PRICE;
    let (front, orders, running) = over_edge(k.s.svc()).await;
    let r = k.for_company(&[line(&pan, 5)], total);
    let pressed = front.start_checkout(
        anna(),
        r.lines,
        r.key,
        r.delivery_method,
        r.shown_total,
        None,
        r.company_id,
        None,
    );
    let o = pressed.await.unwrap();
    assert_eq!((o.total, &o.company), (total, &Some(bistro())));
    assert_eq!(orders.find_order(o.id.clone()).await.unwrap().as_ref(), Some(&o));
    running.close();

    assert_eq!(k.s.svc().mark_paid(payment(&o)).await.unwrap(), PaidOutcome::Paid);
    let paid = paid_event(&k.pool, &o.id).await;
    assert_eq!((paid.total, paid.lines[0].unit_price), (total, 1_107));
    assert_eq!(paid.company_id.as_deref(), Some(COMPANY));

    let refuse = |lines_amount, delivery| {
        let r = ask(&o, &[(0, 2)], lines_amount, delivery);
        async { status(k.s.svc().request_partial_refund(&{ r }).await) }
    };
    assert_eq!(
        refuse(2 * 1_107 + 1, 0).await,
        Status::Conflict,
        "the public price was not paid"
    );
    assert_eq!(refuse(2 * 1_107, PRICE + 1).await, Status::Conflict);
    asked(&k.s, &ask(&o, &[(0, 2)], 2 * 1_107, 0)).await;
    asked(&k.s, &ask(&o, &[(0, 3)], 3 * 1_107, PRICE)).await;
    let more = k.s.svc().request_partial_refund(&ask(&o, &[], 1, 0)).await;
    assert_eq!(status(more), Status::Conflict, "the whole total is given back");
    k.close().await;
}
