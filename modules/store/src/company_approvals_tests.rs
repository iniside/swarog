use std::sync::atomic::Ordering;
use std::sync::Arc;

use opsapi::{Error, Identity, Status};
use storeapi::{
    ApprovalDecision, ApprovalLine, ApprovalState, ApprovalVerdict, CartLine, CompanyApproval, CompanyApprovalPage,
    CompanyOrderLimit, LocalText, OrderDelivery, CHECKOUT_KEY_USED, CHECKOUT_TOTAL_CHANGED, CODE_NOT_FOR_COMPANY,
    COMPANY_APPROVALS_FULL, COMPANY_APPROVAL_NOT_NEEDED, COMPANY_NOT_ALLOWED, COMPANY_NO_ANSWER, COMPANY_VAT_UNKNOWN,
    MAX_APPROVAL_TEXT_BYTES, MAX_IDEMPOTENCY_KEY_BYTES, MAX_OPEN_APPROVALS,
};

use super::ApprovalRequest;
use crate::checkout_code_tests::{cart, conflict, over_edge};
use crate::company_checkout::tests::{self, anna};
use crate::company_prices::tests::{dead, feed, told, Companies, BUYER, COMPANY, OTHER};
use crate::delivery::tests::{settings as method_settings, CURRENCY};
use crate::delivery::MethodSettings;
use crate::order_delivery::tests::{product_in, PRICE};
use crate::order_tests::line;
use crate::orders::CheckoutRequest;
use crate::tests::unique;
use crate::vat::tests::Kit;

/// The shop of the company's checkout, with the event log that a sent request is told on.
pub(crate) async fn setup() -> Option<(Kit, Arc<Companies>)> {
    let (k, companies) = tests::setup().await?;
    let plane = asyncevents::Plane::new(k.pool.clone(), testdb::dsn().to_string()).unwrap();
    plane.migrate().await.unwrap();
    Some((k, companies))
}

fn asking(lines: &[CartLine], method: Option<&str>, shown_total: i64) -> ApprovalRequest {
    ApprovalRequest {
        lines: lines.to_vec(),
        key: unique("a-"),
        delivery_method: method.map(Into::into),
        shown_total,
        code: None,
        note: None,
    }
}

impl Kit {
    /// The request for what the cart costs the company now, by courier.
    pub(crate) async fn over(&self, lines: &[CartLine]) -> ApprovalRequest {
        asking(lines, Some(&self.s.courier), self.company_quote(lines).await.total)
    }

    pub(crate) async fn ask(&self, request: &ApprovalRequest) -> Result<CompanyApproval, Error> {
        let svc = self.s.svc();
        svc.ask_company_approval(anna(), COMPANY.into(), request.clone()).await
    }

    pub(crate) async fn mine(&self, cursor: &str, limit: i64) -> Result<CompanyApprovalPage, Error> {
        let svc = self.s.svc();
        svc.my_company_approvals(anna(), COMPANY.into(), cursor.into(), limit)
            .await
    }

    pub(crate) async fn one(&self, company: &str, id: &str) -> Result<CompanyApproval, Error> {
        let svc = self.s.svc();
        svc.my_company_approval(anna(), company.into(), id.into()).await
    }

    pub(crate) async fn sent(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM store.company_approvals")
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    /// What somebody did to the request, and in how many seconds it runs out.
    pub(crate) async fn put(&self, id: &str, state: &str, runs_out_in: f64) {
        sqlx::query(
            "UPDATE store.company_approvals SET state = $2, expires_at = now() + make_interval(secs => $3) WHERE id = $1",
        )
        .bind(id)
        .bind(state)
        .bind(runs_out_in)
        .execute(&self.pool)
        .await
        .unwrap();
    }

    /// A private order tied to the request.
    pub(crate) async fn tie(&self, id: &str, pan: &str) -> String {
        let private = cart(&[line(pan, 1)], None, Some(&self.s.courier), 1_230 + PRICE);
        let order = self.press(&private).await.unwrap().id;
        sqlx::query("INSERT INTO store.company_approval_orders (order_id, approval_id) VALUES ($1, $2)")
            .bind(&order)
            .bind(id)
            .execute(&self.pool)
            .await
            .unwrap();
        order
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_over_the_limit_keeps_what_the_quote_showed_and_holds_nothing() {
    let Some((k, companies)) = setup().await else { return };
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    let lid = k.product("lid", 500, Some(800)).await;
    feed(k.s.svc(), 1, "7", CURRENCY, &[("pan", 5, 1_107)]).await;
    // More than the hundred in stock.
    let lines = [line(&pan, 3), line(&lid, 1), line(&pan, 200)];
    let quote = k.company_quote(&lines).await;
    let net = quote.vat.as_ref().unwrap().net;
    companies.limit(Some((net - 1, CURRENCY)));

    let (front, _, running) = over_edge(k.s.svc()).await;
    let r = asking(&lines, Some(&k.s.courier), quote.total);
    let (company, note) = (COMPANY.to_uppercase(), Some(" For the new kitchen\n ".into()));
    let sent = front.ask_company_approval(
        anna(),
        company,
        r.lines,
        r.key,
        r.delivery_method,
        r.shown_total,
        None,
        note,
    );
    let sent = sent.await.unwrap();
    let of = |product_id: &str, title: &str, quantity, unit_price, net_price, net_total| ApprovalLine {
        product_id: product_id.into(),
        title: title.into(),
        quantity,
        unit_price,
        net_price,
        net_total,
    };
    let want = CompanyApproval {
        id: sent.id.clone(),
        company_id: COMPANY.into(),
        user_id: BUYER.into(),
        state: ApprovalState::Waiting,
        revision: 1,
        currency: CURRENCY.into(),
        lines: vec![
            of(&pan, "Product pan", 3, 1_107, 900, 2_700),
            of(&lid, "Product lid", 1, 500, 463, 463),
            of(&pan, "Product pan", 200, 1_107, 900, 180_000),
        ],
        products_total: quote.products_total,
        delivery: Some(OrderDelivery {
            key: k.s.courier.clone(),
            names: LocalText {
                pl: Some("Kurier".into()),
                en: Some("Courier".into()),
            },
            price: 0,
            kind: sent.delivery.as_ref().unwrap().kind.clone(),
            net_price: Some(0),
            estimated_days: None,
        }),
        total: quote.total,
        net_total: net,
        limit: CompanyOrderLimit {
            amount: net - 1,
            currency: CURRENCY.into(),
        },
        note: Some("For the new kitchen".into()),
        created_at: sent.created_at.clone(),
        asked_at: sent.created_at.clone(),
        expires_at: sent.expires_at.clone(),
        decision: None,
        order_id: None,
    };
    assert_eq!(sent, want);
    let days: f64 = sqlx::query_scalar(
        "SELECT (extract(epoch FROM $1::text::timestamptz - $2::text::timestamptz) / 86400)::float8",
    )
    .bind(&sent.expires_at)
    .bind(&sent.created_at)
    .fetch_one(&k.pool)
    .await
    .unwrap();
    assert_eq!(days, 14.0);
    let one = front.my_company_approval(anna(), COMPANY.into(), sent.id.clone());
    assert_eq!(one.await.unwrap(), sent);
    let page = front.my_company_approvals(anna(), COMPANY.into(), String::new(), 0);
    assert_eq!(page.await.unwrap().items, [sent]);
    running.close();
    assert_eq!(k.made().await, (0, 0), "no order and nothing held");

    // A paid delivery, and a limit in another currency.
    companies.limit(Some((1_000_000, "EUR")));
    let small = k.ask(&k.over(&[line(&pan, 1)]).await).await.unwrap();
    assert_eq!((small.products_total, small.total), (1_230, 1_230 + PRICE));
    let delivery = small.delivery.unwrap();
    assert_eq!((delivery.price, delivery.net_price), (PRICE, Some(1_545)));
    assert_eq!(small.limit.currency, "EUR");
    k.close().await;
}

/// Everything but the limit and the stock: the same status and message from both.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_is_refused_for_what_the_checkout_refuses() {
    let Some((k, companies)) = setup().await else { return };
    companies.limit(Some((1, CURRENCY)));
    let svc = k.s.svc();
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    let lid = k.product("lid", 500, None).await;
    let gone = k.product("gone", 500, Some(2_300)).await;
    svc.retire("feed".into(), "gone".into()).await.unwrap();
    let elsewhere = product_in(svc, &k.pool, CURRENCY).await;
    let euro = {
        let mut d = crate::tests::decl("euro", 500);
        d.offer.currency = "EUR".into();
        svc.upsert_products("feed".into(), vec![d]).await.unwrap();
        crate::tests::id_of(&k.pool, "feed", "euro").await
    };
    let off = MethodSettings {
        active: false,
        ..method_settings(PRICE)
    };
    let off = k.s.add(&off).await;
    let foreign = MethodSettings {
        currency: "EUR".into(),
        ..method_settings(PRICE)
    };
    let foreign = k.s.add(&foreign).await;
    let unrated = k.s.add(&method_settings(PRICE)).await;
    let courier = Some(k.s.courier.as_str());
    let total = 1_230 + PRICE;

    let refuses = |lines: Vec<CartLine>, method: Option<&str>, shown: i64, code: Option<&str>| {
        let mut request = asking(&lines, method, shown);
        request.code = code.map(Into::into);
        let checkout = CheckoutRequest {
            company_id: Some(COMPANY.into()),
            ..cart(&lines, code, method, shown)
        };
        let k = &k;
        async move {
            let refused = k.ask(&request).await.unwrap_err();
            let by_checkout = k.press(&checkout).await.unwrap_err();
            assert_eq!((refused.status, &refused.msg), (by_checkout.status, &by_checkout.msg));
            told::<()>(Err(refused))
        }
    };
    let one = || vec![line(&pan, 1)];
    let plain = |status| (status, String::new());
    let with = |id: &str| vec![line(&pan, 1), line(id, 1)];
    let cases = [
        (with(&gone), courier, total, None, plain(Status::Conflict)),
        (with(OTHER), courier, total, None, plain(Status::NotFound)),
        (with(&elsewhere), courier, total, None, plain(Status::Invalid)),
        (with(&euro), courier, total, None, plain(Status::Invalid)),
        (one(), None, total, None, plain(Status::Invalid)),
        (one(), Some("no-such"), total, None, plain(Status::NotFound)),
        (one(), Some(&off), total, None, plain(Status::Conflict)),
        (one(), Some(&foreign), total, None, plain(Status::Invalid)),
        (with(&lid), courier, total + 500, None, conflict(COMPANY_VAT_UNKNOWN)),
        (one(), Some(&unrated), total, None, conflict(COMPANY_VAT_UNKNOWN)),
        (one(), courier, total, Some("TENTH"), conflict(CODE_NOT_FOR_COMPANY)),
    ];
    for (lines, method, shown, code, want) in cases {
        let what = format!("{lines:?} {method:?} {code:?}");
        assert_eq!(refuses(lines, method, shown, code).await, want, "{what}");
    }

    let changed = asking(&one(), courier, total - 1);
    assert_eq!(told(k.ask(&changed).await), conflict(CHECKOUT_TOTAL_CHANGED));
    let good = asking(&one(), courier, total);
    let net = k.company_quote(&one()).await.vat.unwrap().net;
    for enough in [Some((net, CURRENCY)), None] {
        companies.limit(enough);
        assert_eq!(told(k.ask(&good).await), conflict(COMPANY_APPROVAL_NOT_NEEDED));
    }
    assert_eq!(k.sent().await, 0);
    companies.limit(Some((net - 1, CURRENCY)));
    k.ask(&good).await.unwrap();
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_answers_its_request_whatever_changed_and_refuses_other_contents() {
    let Some((k, companies)) = setup().await else { return };
    companies.limit(Some((1, CURRENCY)));
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    let mut request = k.over(&[line(&pan, 2)]).await;
    request.note = Some("Please".into());

    // Two at once make one.
    let (a, b) = tokio::join!(k.ask(&request), k.ask(&request));
    let sent = a.unwrap();
    assert_eq!((b.unwrap(), k.sent().await), (sent.clone(), 1));

    k.product("pan", 9_990, Some(2_300)).await;
    companies.limit(None);
    let again = ApprovalRequest {
        lines: vec![line(&pan, 1), line(&pan, 1)],
        shown_total: 1,
        note: Some(" Please ".into()),
        ..request.clone()
    };
    assert_eq!(k.ask(&again).await.unwrap(), sent);
    k.put(&sent.id, "rejected", 60.0).await;
    assert_eq!(
        k.ask(&request).await.unwrap().state,
        ApprovalState::Rejected,
        "as it stands now"
    );

    let others = [
        ApprovalRequest {
            lines: vec![line(&pan, 3)],
            ..request.clone()
        },
        ApprovalRequest {
            delivery_method: None,
            ..request.clone()
        },
        ApprovalRequest {
            note: None,
            ..request.clone()
        },
        ApprovalRequest {
            code: Some("TENTH".into()),
            ..request.clone()
        },
    ];
    for other in others {
        assert_eq!(told(k.ask(&other).await), conflict(CHECKOUT_KEY_USED), "{other:?}");
    }
    sqlx::query("UPDATE store.company_approvals SET company_id = $1")
        .bind(OTHER)
        .execute(&k.pool)
        .await
        .unwrap();
    assert_eq!(
        told(k.ask(&request).await),
        conflict(CHECKOUT_KEY_USED),
        "of another company"
    );
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_buyer_has_at_most_ten_open_requests() {
    let Some((k, companies)) = setup().await else { return };
    companies.limit(Some((1, CURRENCY)));
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    let good = k.over(&[line(&pan, 1)]).await;
    let fresh = || ApprovalRequest {
        key: unique("a-"),
        ..good.clone()
    };
    let mut ids = Vec::new();
    for _ in 1..MAX_OPEN_APPROVALS {
        ids.push(k.ask(&fresh()).await.unwrap().id);
    }
    // One place is left for two.
    let (one, two) = (fresh(), fresh());
    let (a, b) = tokio::join!(k.ask(&one), k.ask(&two));
    let (made, refused) = if a.is_ok() { (a, b) } else { (b, a) };
    made.unwrap();
    assert_eq!(told(refused), conflict(COMPANY_APPROVALS_FULL));

    let full = || async { told(k.ask(&fresh()).await) == conflict(COMPANY_APPROVALS_FULL) };
    let id = &ids[0];
    for open in ["changes_wanted", "approved"] {
        k.put(id, open, 60.0).await;
        assert!(full().await, "{open}");
    }
    let order = k.tie(id, &pan).await;
    k.s.svc().cancel_order(anna(), order).await.unwrap();
    assert!(full().await, "its order was cancelled without a payment");
    k.tie(id, &pan).await;
    ids.push(k.ask(&fresh()).await.expect("an ordered one is not open").id);
    assert!(full().await);
    for (closed, seconds) in [
        ("waiting", -1.0),
        ("approved", -1.0),
        ("rejected", 60.0),
        ("withdrawn", 60.0),
    ] {
        let id = ids.pop().unwrap();
        k.put(&id, closed, seconds).await;
        k.ask(&fresh()).await.unwrap();
        assert!(full().await, "{closed} made one place");
    }
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_buyer_pages_through_their_own_requests_and_sees_how_each_stands() {
    let Some((k, companies)) = setup().await else { return };
    companies.limit(Some((1, CURRENCY)));
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    let good = k.over(&[line(&pan, 1)]).await;
    let fresh = || ApprovalRequest {
        key: unique("a-"),
        ..good.clone()
    };
    let mut ids = Vec::new();
    for _ in 0..7 {
        ids.push(k.ask(&fresh()).await.unwrap().id);
    }
    let (theirs, elsewhere) = (ids.pop().unwrap(), ids.pop().unwrap());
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
    // Three of one instant, across the end of the first page.
    sqlx::query("UPDATE store.company_approvals SET created_at = now() WHERE id = ANY ($1)")
        .bind(&ids[2..5])
        .execute(&k.pool)
        .await
        .unwrap();
    ids[2..5].sort();
    ids.reverse();
    let first = k.mine("", 2).await.unwrap();
    k.ask(&fresh()).await.unwrap();
    let mut seen: Vec<String> = first.items.into_iter().map(|a| a.id).collect();
    let mut cursor = first.next_cursor;
    while !cursor.is_empty() {
        let next = k.mine(&cursor, 2).await.unwrap();
        seen.extend(next.items.into_iter().map(|a| a.id));
        cursor = next.next_cursor;
    }
    assert_eq!(seen, ids);
    assert_eq!(k.mine(&theirs, 0).await.unwrap().items, [], "no place in the list");
    for hidden in [&theirs, &elsewhere, OTHER, "x"] {
        let e = k.one(COMPANY, hidden).await.unwrap_err();
        assert_eq!((e.status, e.msg.as_str()), (Status::NotFound, "no such request"));
    }

    let id = &ids[0];
    let stands = [
        ("waiting", 60.0, ApprovalState::Waiting, true),
        ("waiting", -1.0, ApprovalState::Expired, true),
        ("changes_wanted", 60.0, ApprovalState::ChangesWanted, true),
        ("changes_wanted", -1.0, ApprovalState::Expired, true),
        ("rejected", -1.0, ApprovalState::Rejected, false),
        ("withdrawn", -1.0, ApprovalState::Withdrawn, false),
        ("approved", -1.0, ApprovalState::Expired, true),
        ("approved", 60.0, ApprovalState::Approved, true),
    ];
    for (state, seconds, want, runs_out) in stands {
        k.put(id, state, seconds).await;
        let got = k.one(COMPANY, id).await.unwrap();
        assert_eq!(
            (got.state, got.expires_at.is_some()),
            (want, runs_out),
            "{state} {seconds}"
        );
    }
    sqlx::query(
        "UPDATE store.company_approval_revisions SET verdict = 'approved', decided_by = 'maria', decided_at = now(), \
                comment = 'Fine' WHERE approval_id = $1",
    )
    .bind(id)
    .execute(&k.pool)
    .await
    .unwrap();
    let order = k.tie(id, &pan).await;
    k.put(id, "approved", -1.0).await;
    let got = k.one(COMPANY, id).await.unwrap();
    assert_eq!(
        (got.state, got.order_id.as_ref(), &got.expires_at),
        (ApprovalState::Ordered, Some(&order), &None),
        "never as run out"
    );
    let decision = got.decision.unwrap();
    let want = ApprovalDecision {
        verdict: ApprovalVerdict::Approved,
        decided_by: None,
        decided_at: decision.decided_at.clone(),
        comment: Some("Fine".into()),
    };
    assert_eq!(decision, want, "the buyer is not told who decided");
    k.s.svc().cancel_order(anna(), order).await.unwrap();
    let got = k.one(COMPANY, id).await.unwrap();
    assert_eq!((got.state, got.order_id), (ApprovalState::Expired, None));

    // He left, or the company is off: `companies` answers both alike.
    companies.removed.store(true, Ordering::SeqCst);
    let not_allowed = (Status::Forbidden, COMPANY_NOT_ALLOWED.to_owned());
    assert_eq!(told(k.ask(&good).await), not_allowed);
    assert_eq!(told(k.mine("", 0).await), not_allowed);
    assert_eq!(told(k.one(COMPANY, id).await), not_allowed);
    k.close().await;
}

/// The database is out of reach, so an answer other than `Internal` came before any statement.
#[tokio::test]
async fn a_malformed_request_a_stranger_and_an_outage_are_told_apart_before_any_statement() {
    let ask = |svc: Arc<crate::Service>, who: &'static str, company: &'static str, r: ApprovalRequest| async move {
        told(svc.ask_company_approval(Identity::user(who), company.into(), r).await)
    };
    let good = asking(&[line(OTHER, 1)], None, 1);
    let bad = [
        ApprovalRequest {
            key: String::new(),
            ..good.clone()
        },
        ApprovalRequest {
            key: "k".repeat(MAX_IDEMPOTENCY_KEY_BYTES + 1),
            ..good.clone()
        },
        asking(&[], None, 1),
        asking(&[line(OTHER, 0)], None, 1),
        asking(&[line(OTHER, 1)], Some("Not A Key"), 1),
        ApprovalRequest {
            note: Some("n".repeat(MAX_APPROVAL_TEXT_BYTES + 1)),
            ..good.clone()
        },
        ApprovalRequest {
            note: Some("a\0b".into()),
            ..good.clone()
        },
    ];
    let nobody = Arc::new(dead(None));
    for r in bad {
        let said = ask(nobody.clone(), BUYER, COMPANY, r.clone()).await;
        assert_eq!(said.0, Status::Invalid, "{r:?}");
    }
    let no_answer = (Status::Unavailable, COMPANY_NO_ANSWER.to_owned());
    assert_eq!(ask(nobody, BUYER, COMPANY, good.clone()).await, no_answer);
    let svc = Arc::new(dead(Some(Companies::default())));
    let not_allowed = (Status::Forbidden, COMPANY_NOT_ALLOWED.to_owned());
    for (who, company) in [("bob", COMPANY), (BUYER, OTHER), (BUYER, "not-an-id")] {
        assert_eq!(ask(svc.clone(), who, company, good.clone()).await, not_allowed);
    }
    let blank = ApprovalRequest {
        note: Some(" \n".into()),
        ..good
    };
    assert_eq!(ask(svc.clone(), BUYER, COMPANY, blank).await.0, Status::Internal);
    let page = svc
        .my_company_approvals(anna(), COMPANY.into(), "garbage".into(), 0)
        .await;
    assert_eq!(page.unwrap_err().status, Status::Invalid);
}
