use serde_json::json;
use storeapi::{Order, RefundRefusal};

use crate::extra_offers::tests::put;
use crate::order_delivery::tests::PRICE;
use crate::order_extras::read_tests::kit;
use crate::order_extras::tests::no_text;
use crate::order_tests::{line, payment, user};
use crate::partial_refund_call_tests::events;
use crate::partial_refund_tests::{ask, asked, TOTAL};
use crate::partial_refund_worker_tests::{paid_at_fake, run};
use crate::partial_refunds::{NotAsked, PartialRefund, PartialRefundRequest};
use crate::payment_tests::fake;
use crate::quote::extras_tests::{extra, with};
use crate::vat::tests::Kit;
use crate::PaidOutcome;

const KNIFE: i64 = 4_000;
const WRAP: i64 = 900;
const BOOK: i64 = 1_000;

/// A paid order of two wrapped knives and a book.
pub(crate) async fn wrapped(k: &Kit) -> Order {
    let svc = k.s.svc();
    let knife = k.product("knife", KNIFE, None).await;
    let book = k.product("book", BOOK, None).await;
    put(svc, "wrap", None, &no_text(WRAP)).await;
    let request = k
        .shown(&[with(&knife, 2, &[extra("wrap", None)]), line(&book, 1)])
        .await;
    let o = k.buy(&user(), &request).await.unwrap();
    assert_eq!(o.total, 2 * (KNIFE + WRAP) + BOOK + PRICE);
    assert_eq!(svc.mark_paid(payment(&o)).await.unwrap(), PaidOutcome::Paid);
    o
}

fn saying(r: &PartialRefundRequest, extras_amount: Option<i64>) -> PartialRefundRequest {
    PartialRefundRequest {
        extras_amount,
        ..r.clone()
    }
}

/// The part for extras kept beside the refund, and whether its caller named it.
async fn kept(k: &Kit, refund: &PartialRefund) -> Option<(i64, bool)> {
    sqlx::query_as("SELECT extras_amount, said FROM store.partial_refund_extras WHERE refund_id = $1")
        .bind(&refund.id)
        .fetch_optional(&k.pool)
        .await
        .unwrap()
}

/// Asks twice: a key keeps its refusal.
async fn refused(k: &Kit, r: &PartialRefundRequest) -> RefundRefusal {
    let mut answers = Vec::new();
    for _ in 0..2 {
        match k.s.svc().request_partial_refund(r).await {
            Err(NotAsked::Refused { reason, .. }) => answers.push(reason),
            other => panic!("{r:?}: {other:?}"),
        }
    }
    assert_eq!(answers[0], answers[1]);
    answers[0]
}

#[tokio::test(flavor = "multi_thread")]
async fn a_caller_that_does_not_say_the_part_gets_the_goods_first_and_then_the_extras() {
    let Some(k) = kit().await else { return };
    let o = wrapped(&k).await;
    let above = ask(&o, &[(0, 1)], KNIFE + WRAP + 1, 0);
    assert_eq!(refused(&k, &above).await, RefundRefusal::LinesAmount);
    assert_eq!(refused(&k, &saying(&above, Some(WRAP))).await, RefundRefusal::KeyUsed);

    let piece = ask(&o, &[(0, 1)], KNIFE + WRAP, 0);
    let first = asked(&k.s, &piece).await;
    assert_eq!(kept(&k, &first).await, Some((WRAP, false)));
    assert_eq!(asked(&k.s, &piece).await, first);
    assert_eq!(refused(&k, &saying(&piece, Some(WRAP))).await, RefundRefusal::KeyUsed);

    // Without pieces: a knife and the book are left, then what is left of the extras, then the delivery.
    let by_amount = asked(&k.s, &ask(&o, &[], KNIFE + BOOK + 300, 0)).await;
    assert_eq!(kept(&k, &by_amount).await, Some((300, false)));
    let rest = asked(&k.s, &ask(&o, &[], WRAP - 300 + PRICE, 0)).await;
    assert_eq!(kept(&k, &rest).await, Some((WRAP - 300, false)));
    assert_eq!(refused(&k, &ask(&o, &[], 1, 0)).await, RefundRefusal::Amount);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrap_goes_back_alone_and_then_its_piece() {
    let Some(k) = kit().await else { return };
    let o = wrapped(&k).await;
    let wrap = saying(&ask(&o, &[], WRAP, 0), Some(WRAP));
    let first = asked(&k.s, &wrap).await;
    assert_eq!(kept(&k, &first).await, Some((WRAP, true)));
    assert_eq!(asked(&k.s, &wrap).await, first);
    for other in [None, Some(0)] {
        assert_eq!(refused(&k, &saying(&wrap, other)).await, RefundRefusal::KeyUsed);
    }
    for wrong in [Some(-1), Some(WRAP + 1)] {
        assert_eq!(refused(&k, &saying(&wrap, wrong)).await, RefundRefusal::Malformed);
    }

    // The book has no extras, though the order has some left.
    let book = ask(&o, &[(1, 1)], BOOK, 0);
    let dressed = refused(&k, &saying(&ask(&o, &[(1, 1)], BOOK, 0), Some(1))).await;
    assert_eq!(dressed, RefundRefusal::LinesAmount);
    let above = saying(&ask(&o, &[(1, 1)], BOOK + 1, 0), Some(0));
    assert_eq!(refused(&k, &above).await, RefundRefusal::LinesAmount);
    let goods = asked(&k.s, &saying(&book, Some(0))).await;
    assert_eq!(kept(&k, &goods).await, Some((0, true)));

    // Both knives with the one wrap that is left.
    let both = 2 * KNIFE + WRAP;
    let twice = ask(&o, &[(0, 2)], both + 1, 0);
    assert_eq!(refused(&k, &twice).await, RefundRefusal::LinesAmount);
    let knives = asked(&k.s, &saying(&ask(&o, &[(0, 2)], both, 0), Some(WRAP))).await;
    assert_eq!(kept(&k, &knives).await, Some((WRAP, true)));
    let late = saying(&ask(&o, &[], 1, 0), Some(1));
    assert_eq!(refused(&k, &late).await, RefundRefusal::LinesAmount);
    assert_eq!(refused(&k, &saying(&late, None)).await, RefundRefusal::KeyUsed);
    asked(&k.s, &ask(&o, &[], 0, PRICE)).await;
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_refund_frees_its_extras() {
    let Some(k) = kit().await else { return };
    let o = wrapped(&k).await;
    let extras = |amount| saying(&ask(&o, &[], amount, 0), Some(amount));
    asked(&k.s, &extras(WRAP)).await;
    let failed = asked(&k.s, &extras(WRAP)).await;
    assert_eq!(refused(&k, &extras(1)).await, RefundRefusal::LinesAmount);
    sqlx::query("UPDATE store.partial_refunds SET state = 'failed' WHERE id = $1")
        .bind(&failed.id)
        .execute(&k.pool)
        .await
        .unwrap();
    asked(&k.s, &extras(WRAP - 100)).await;
    assert_eq!(refused(&k, &extras(101)).await, RefundRefusal::LinesAmount);
    let goods = asked(&k.s, &ask(&o, &[], 2 * KNIFE + BOOK + 100, 0)).await;
    assert_eq!(kept(&k, &goods).await, Some((100, false)));
    k.close().await;
}

/// The function of an older process stays and is the same request.
#[tokio::test(flavor = "multi_thread")]
async fn an_ordinary_order_is_given_back_by_amount_with_its_delivery_as_before() {
    let Some(k) = kit().await else { return };
    let f = fake(k.s.svc(), &k.pool);
    let (o, _) = paid_at_fake(&k.s, &f).await;
    let whole = ask(&o, &[], TOTAL, 0);
    let (outcome, id): (String, Option<String>) =
        sqlx::query_as("SELECT outcome, refund_id FROM store.request_partial_refund($1, $2, '{}', '{}', $3, 0)")
            .bind(&o.id)
            .bind(&whole.key)
            .bind(TOTAL)
            .fetch_one(&k.pool)
            .await
            .unwrap();
    assert_eq!(outcome, "asked");
    let refund = asked(&k.s, &whole).await;
    assert_eq!((Some(&refund.id), kept(&k, &refund).await), (id.as_ref(), None));
    run(&k.s, &k.pool, &o.id).await;
    let told = events(&k.pool, "store.partial_refund_settled", &o.id).await;
    assert_eq!(told.len(), 1);
    assert_eq!(
        (&told[0]["lines_amount"], told[0].get("extras_amount")),
        (&json!(TOTAL), None)
    );
    k.close().await;
}
