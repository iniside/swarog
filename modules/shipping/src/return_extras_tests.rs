use opsapi::{Error, Identity, Status};
use shippingapi::{OrderReturn, ReturnReason, RETURN_ONLY_FAULTY};
use storeapi::{LocalText, Order, OrderLineExtra};
use testdb::test_pool;

use crate::returns_tests::{bought, count, delivered, request, store_has, withdraw};
use crate::tests::{cleanup, kit, user, Kit};

fn extra(key: &str, name: &str, unit_price: i64, text: Option<&str>, no_return: bool) -> OrderLineExtra {
    OrderLineExtra {
        key: key.into(),
        names: LocalText {
            pl: None,
            en: Some(name.into()),
        },
        unit_price,
        text: text.map(str::to_owned),
        no_return,
    }
}

/// [`bought`] with both pieces of line 0 engraved for 25 and wrapped for 5, and the piece of line 1 wrapped.
pub(crate) fn engraved(order_id: &str, owner: &Identity) -> Order {
    let mut order = bought(order_id, owner);
    let wrap = || extra("wrap", "Gift wrap", 5, None, false);
    order.lines[0].extras = vec![wrap(), extra("engraving", "Engraving", 25, Some("Anna"), true)];
    order.lines[1].extras = vec![wrap()];
    order.extras_total = Some(65);
    order.total += 65;
    order
}

/// A delivered [`engraved`] order.
pub(crate) async fn delivered_engraved(k: &Kit, owner: &Identity) -> String {
    let id = delivered(k, owner).await;
    store_has(k, &id, Ok(engraved(&id, owner)));
    id
}

async fn ask_for(
    k: &Kit,
    who: &Identity,
    order_id: &str,
    pieces: &[(u32, i64)],
    reason: ReturnReason,
) -> Result<OrderReturn, Error> {
    let mut asked = request(pieces);
    asked.reason = reason;
    k.delivery.ask_return(who.clone(), order_id.into(), asked).await
}

const FAULTS: [ReturnReason; 3] = [
    ReturnReason::Damaged,
    ReturnReason::WrongItem,
    ReturnReason::NotAsDescribed,
];
const WISHES: [ReturnReason; 4] = [
    ReturnReason::ChangedMind,
    ReturnReason::TooSmall,
    ReturnReason::TooLarge,
    ReturnReason::Other,
];

#[tokio::test(flavor = "multi_thread")]
async fn an_engraved_piece_comes_back_only_when_it_is_faulty() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = delivered_engraved(&k, &owner).await;
    for reason in WISHES {
        let e = ask_for(&k, &owner, &id, &[(0, 1)], reason).await.unwrap_err();
        assert_eq!(e.status, Status::Conflict, "{reason:?}");
        assert!(e.msg.starts_with(&format!("{RETURN_ONLY_FAULTY}: ")), "{}", e.msg);
        assert!(e.msg.contains(": line 1 of the order "), "{}", e.msg);
        assert!(!e.msg.contains("Anna"), "{}", e.msg);
    }
    assert_eq!(count(&pool, &id).await, 0);
    for reason in FAULTS {
        let made = ask_for(&k, &owner, &id, &[(0, 1), (1, 1)], reason).await.unwrap();
        assert_eq!(made.reason, reason);
        withdraw(&k, &owner, &made.id).await.unwrap();
    }
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_other_line_goes_back_for_any_reason_in_a_return_of_its_own() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = delivered_engraved(&k, &owner).await;
    let both = ask_for(&k, &owner, &id, &[(1, 1), (0, 1)], ReturnReason::ChangedMind).await;
    assert!(both.unwrap_err().msg.starts_with(RETURN_ONLY_FAULTY));
    assert_eq!(count(&pool, &id).await, 0, "no part of it is opened");
    let own = ask_for(&k, &owner, &id, &[(1, 1)], ReturnReason::ChangedMind).await;
    let own = own.unwrap();
    assert_eq!(own.lines, request(&[(1, 1)]).lines);
    let kept: (i64, String) =
        sqlx::query_as("SELECT unit_price, title FROM shipping.return_lines WHERE return_id = $1")
            .bind(&own.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(kept, (55, "Pan 1".into()), "paid with its wrap");
    cleanup(&pool, &id).await;
}
