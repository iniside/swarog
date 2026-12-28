use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use companiesapi::CompanyRole;
use opsapi::{Error, Identity, Status};
use storeapi::{
    CompanyOrder, CompanyOrderPage, Order, OrderCompany, OrderState, COMPANY_NO_ANSWER, COMPANY_ORDERS_NOT_ALLOWED,
};

use crate::checkout_code_tests::over_edge;
use crate::company_prices::tests::{dead, Companies, COMPANY, OTHER};
use crate::order_company::tests::{bistro, keep};
use crate::order_delivery::tests::{request, PRICE};
use crate::order_tests::{payment, user};
use crate::partial_refund_tests::{ask, asked};
use crate::payments::VerifiedReversal;
use crate::refunds::ReversalOutcome;
use crate::service::Service;
use crate::vat::tests::Kit;

const MANAGER: &str = "maria";
const ACCOUNTANT: &str = "adam";
const NO_ORDER: &str = "00000000-0000-4000-8000-0000000000ff";

fn companies() -> Companies {
    let roles = [
        (MANAGER, CompanyRole::Manager),
        (ACCOUNTANT, CompanyRole::Accountant),
        ("bob", CompanyRole::Buyer),
    ];
    Companies {
        roles: Mutex::new(HashMap::from(roles)),
        ..Companies::default()
    }
}

async fn page(svc: &Service, who: &str, company: &str, cursor: &str, limit: i64) -> Result<CompanyOrderPage, Error> {
    svc.company_orders(Identity::user(who), company.into(), cursor.into(), limit)
        .await
}

async fn one(svc: &Service, who: &str, company: &str, order: &str) -> Result<CompanyOrder, Error> {
    svc.company_order(Identity::user(who), company.into(), order.into())
        .await
}

/// The status and the message both reads refuse with.
async fn refusal(svc: &Service, who: &str, company: &str) -> (Status, String) {
    let list = page(svc, who, company, "", 0).await.unwrap_err();
    let single = one(svc, who, company, NO_ORDER).await.unwrap_err();
    assert_eq!((list.status, &list.msg), (single.status, &single.msg));
    (list.status, list.msg)
}

/// A shop whose courier has a rate, one product, and the `companies` it asks.
async fn setup() -> Option<(Kit, Arc<Companies>, String)> {
    let k = Kit::new().await?;
    let asked = Arc::new(companies());
    let _ = k.s.svc().companies.set(asked.clone());
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    k.courier_rate(1, Some(2_300)).await;
    Some((k, asked, pan))
}

/// An order of somebody `companies` does not know, made for the company or for none.
async fn made(k: &Kit, pan: &str, company: Option<&str>) -> Order {
    let asked = request(pan, 2, Some(&k.s.courier), Some(2 * 1_230 + PRICE));
    let o = k.s.svc().checkout(user(), asked).await.unwrap();
    if let Some(id) = company {
        let company = OrderCompany {
            id: id.into(),
            ..bistro()
        };
        keep(k, &o.id, &company).await;
    }
    o
}

/// The database is out of reach, so whoever gets there gets `Internal`: the role is asked for before a connection.
#[tokio::test]
async fn only_a_manager_and_an_accountant_get_past_the_question() {
    let asked = Arc::new(companies());
    let svc = dead(None);
    let _ = svc.companies.set(asked.clone());
    for who in [MANAGER, ACCOUNTANT] {
        assert_eq!(refusal(&svc, who, COMPANY).await.0, Status::Internal, "{who}");
    }
    let stranger = refusal(&svc, "carl", COMPANY).await;
    assert_eq!(stranger.0, Status::Forbidden);
    assert!(stranger.1.starts_with(COMPANY_ORDERS_NOT_ALLOWED), "{}", stranger.1);
    assert_eq!(refusal(&svc, "bob", COMPANY).await, stranger, "a buyer");
    for company in [OTHER, "not-an-id", ""] {
        assert_eq!(refusal(&svc, MANAGER, company).await, stranger, "{company:?}");
    }
    asked.roles.lock().unwrap().remove(ACCOUNTANT);
    assert_eq!(refusal(&svc, ACCOUNTANT, COMPANY).await, stranger, "removed since");
    asked.roles.lock().unwrap().clear();
    assert_eq!(refusal(&svc, MANAGER, COMPANY).await, stranger, "switched off");

    // An older `companies` answers `NotFound` for a call it does not know.
    for e in [Error::not_found("unknown method"), Error::unavailable("down")] {
        *asked.fails.lock().unwrap() = Some(e);
        let (status, msg) = refusal(&svc, MANAGER, COMPANY).await;
        assert_eq!(status, Status::Unavailable);
        assert!(msg.starts_with(COMPANY_NO_ANSWER), "{msg}");
    }
    assert_eq!(refusal(&dead(None), MANAGER, COMPANY).await.0, Status::Unavailable);
    for (cursor, limit) in [("garbage", 0), ("", -1)] {
        let e = page(&svc, MANAGER, COMPANY, cursor, limit).await.unwrap_err();
        assert_eq!(e.status, Status::Invalid);
    }
}

#[tokio::test(start_paused = true)]
async fn a_companies_that_never_answers_is_no_refusal() {
    let svc = dead(Some(Companies {
        hangs: true,
        ..companies()
    }));
    let (status, msg) = refusal(&svc, MANAGER, COMPANY).await;
    assert_eq!(status, Status::Unavailable);
    assert!(msg.starts_with(COMPANY_NO_ANSWER), "{msg}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_pages_hold_every_order_of_the_company_once_and_no_other() {
    let Some((k, _, pan)) = setup().await else { return };
    let svc = k.s.svc();
    let mut ids = Vec::new();
    for _ in 0..5 {
        ids.push(made(&k, &pan, Some(COMPANY)).await.id);
        made(&k, &pan, None).await;
    }
    let theirs = made(&k, &pan, Some(OTHER)).await;
    // Three of one instant, across the end of the first page.
    sqlx::query(
        "UPDATE store.orders SET created_at = (SELECT created_at FROM store.orders WHERE id = $1) WHERE id = ANY ($2)",
    )
    .bind(&ids[2])
    .bind(&ids[1..4])
    .execute(&k.pool)
    .await
    .unwrap();
    ids[1..4].sort();
    ids.reverse();

    let first = page(svc, MANAGER, COMPANY, "", 2).await.unwrap();
    let newer = made(&k, &pan, Some(COMPANY)).await.id;
    let mut seen: Vec<String> = first.items.into_iter().map(|o| o.id).collect();
    let mut cursor = first.next_cursor;
    while !cursor.is_empty() {
        let next = page(svc, ACCOUNTANT, COMPANY, &cursor, 2).await.unwrap();
        seen.extend(next.items.into_iter().map(|o| o.id));
        cursor = next.next_cursor;
    }
    assert_eq!(seen, ids);

    let again = page(svc, MANAGER, &COMPANY.to_uppercase(), "", 0).await.unwrap();
    assert_eq!((again.items.len(), &again.items[0].id), (6, &newer));
    let foreign = page(svc, MANAGER, COMPANY, &theirs.id, 0).await.unwrap();
    assert_eq!(
        foreign.items,
        [],
        "the order of another company is no place in the list"
    );
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn one_order_tells_its_amounts_and_nothing_private() {
    let Some((k, _, pan)) = setup().await else { return };
    let plane = asyncevents::Plane::new(k.pool.clone(), testdb::dsn().to_string()).unwrap();
    plane.migrate().await.unwrap();
    let svc = k.s.svc();
    let o = made(&k, &pan, Some(COMPANY)).await;
    let paid = payment(&o);
    svc.mark_paid(paid.clone()).await.unwrap();

    for hidden in [
        made(&k, &pan, None).await.id,
        made(&k, &pan, Some(OTHER)).await.id,
        NO_ORDER.into(),
        "x".into(),
    ] {
        let e = one(svc, MANAGER, COMPANY, &hidden).await.unwrap_err();
        assert_eq!((e.status, e.msg.as_str()), (Status::NotFound, "no such order"));
    }

    let (front, _, running) = over_edge(svc).await;
    let accountant = Identity::user(ACCOUNTANT);
    let got = front.company_order(accountant, COMPANY.into(), o.id.clone());
    let got = got.await.unwrap();
    running.close();
    let mine = svc.load_order(&o.id).await.unwrap().unwrap();
    let want = CompanyOrder {
        id: o.id.clone(),
        number: o.number.clone(),
        user_id: o.user_id.clone(),
        state: OrderState::Paid,
        created_at: o.created_at.clone(),
        currency: o.currency.clone(),
        lines: mine.lines,
        products_total: 2 * 1_230,
        delivery: Some(PRICE),
        delivery_net: Some(1_545),
        total: 2 * 1_230 + PRICE,
        vat: o.vat.clone(),
        approval_id: None,
        refunded: None,
    };
    assert_eq!(got, want);
    assert_eq!(
        (got.lines[0].net_price, got.lines[0].net_total),
        (Some(1_000), Some(2_000))
    );
    assert_eq!(page(svc, MANAGER, COMPANY, "", 0).await.unwrap().items, [want]);

    let wire = serde_json::to_value(&got).unwrap();
    let fields: BTreeSet<&str> = wire.as_object().unwrap().keys().map(String::as_str).collect();
    let public = [
        "id",
        "number",
        "user_id",
        "state",
        "created_at",
        "currency",
        "lines",
        "products_total",
        "delivery",
        "delivery_net",
        "total",
        "vat",
    ];
    assert_eq!(fields, BTreeSet::from(public));
    let text = wire.to_string();
    for private in [paid.payment_ref.as_str(), "fake", "Prosta", "phone", "email", "address"] {
        assert!(!text.contains(private), "{private}: {text}");
    }

    let part = asked(&k.s, &ask(&o, &[(0, 1)], 1_230, 0)).await;
    assert_eq!(
        one(svc, MANAGER, COMPANY, &o.id).await.unwrap().refunded,
        None,
        "not made yet"
    );
    sqlx::query("UPDATE store.partial_refunds SET state = 'done' WHERE id = $1")
        .bind(&part.id)
        .execute(&k.pool)
        .await
        .unwrap();
    assert_eq!(one(svc, MANAGER, COMPANY, &o.id).await.unwrap().refunded, Some(1_230));

    let reversed = [
        (storeevents::RefundReason::Refund, OrderState::Refunded, Some(o.total)),
        (storeevents::RefundReason::Chargeback, OrderState::Chargeback, None),
    ];
    for (reason, state, refunded) in reversed {
        let whole = made(&k, &pan, Some(COMPANY)).await;
        let paid = payment(&whole);
        svc.mark_paid(paid.clone()).await.unwrap();
        let back = VerifiedReversal {
            order_id: whole.id.clone(),
            provider: paid.provider,
            payment_ref: paid.payment_ref,
            reversal_ref: "re_1".into(),
            reason,
        };
        assert_eq!(svc.apply_reversal(&back).await.unwrap(), ReversalOutcome::Reversed);
        let got = one(svc, MANAGER, COMPANY, &whole.id).await.unwrap();
        assert_eq!((got.state, got.refunded), (state, refunded));
    }
    k.close().await;
}
