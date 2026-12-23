use std::collections::BTreeMap;

use opsapi::Status;
use storeapi::{AskedFamily, FamilyCard, Storefront, MAX_CARD_PRODUCTS};
use testdb::test_pool;

use crate::delivery::tests::{forget, CURRENCY};
use crate::families_tests::{both, family_id, in_group};
use crate::family_reads_tests::{retire_everything, walk};
use crate::order_tests::{level, line, user};
use crate::tests::{decl, id_of, service, unique, DB_LOCK};
use crate::Service;

const UNKNOWN: &str = "00000000-0000-4000-8000-000000000000";

async fn ask(svc: &Service, ids: &[&str]) -> Vec<AskedFamily> {
    let ids = ids.iter().map(|id| id.to_string()).collect();
    Storefront::family_cards(svc, ids).await.unwrap()
}

fn on_sale(card: &FamilyCard) -> Vec<&str> {
    card.variants.iter().map(|v| v.product_id.as_str()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_family_is_answered_once_with_the_card_of_the_listing() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    forget(&pool).await;
    let source = unique("f");
    let mut small = in_group("small", "g", "s");
    small.offer.currency = CURRENCY.into();
    small.vat_rate_bp = Some(2300);
    small.offer.price = 900;
    let mut alone = decl("alone", 700);
    alone.texts.title = both("Deska");
    let decls = vec![small.clone(), in_group("large", "g", "l"), alone, decl("unasked", 1)];
    svc.upsert_products(source.clone(), decls).await.unwrap();
    small.offer.price = 800;
    svc.upsert_products(source.clone(), vec![small]).await.unwrap();
    svc.set_stock(
        source.clone(),
        vec![level("small", 5, 1), level("alone", 1, 1)],
        Vec::new(),
    )
    .await
    .unwrap();
    let id = |r: &'static str| id_of(&pool, &source, r);
    let (small, large, alone) = (id("small").await, id("large").await, id("alone").await);
    svc.start_checkout(user(), vec![line(&small, 2)], unique("k-"))
        .await
        .unwrap();

    let listed: BTreeMap<String, FamilyCard> = walk(&svc, 50).await.into_iter().map(|c| (c.id.clone(), c)).collect();
    let got = ask(&svc, &[&large, &alone, &small, &small]).await;

    let group = family_id(&pool, &source, "g").await;
    let mut pair = vec![small.clone(), large];
    pair.sort();
    let mut want = vec![(group.clone(), pair), (alone.clone(), vec![alone.clone()])];
    want.sort();
    let asked: Vec<_> = got.iter().map(|a| (a.card.id.clone(), a.product_ids.clone())).collect();
    assert_eq!(asked, want);
    for family in &got {
        assert_eq!(family.card, listed[&family.card.id]);
    }
    let card = &got.iter().find(|a| a.card.id == group).unwrap().card;
    let held = card.variants.iter().find(|v| v.product_id == small).unwrap();
    assert_eq!((held.price, held.available, held.vat_rate_bp), (800, 3, Some(2300)));
    assert!(held.reduction.is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_product_off_sale_is_told_by_its_family_and_not_by_itself() {
    const MARK: &str = "unreleased";
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = unique("f");
    let mut future = in_group("future", "g", MARK);
    future.title = MARK.into();
    future.offer.available_from = Some("2999-01-01T00:00:00Z".into());
    let mut inactive = decl("inactive", 1);
    inactive.offer.active = false;
    let decls = vec![
        in_group("shown", "g", "s"),
        future,
        in_group("last", "gone", "s"),
        decl("retired", 1),
        inactive,
    ];
    svc.upsert_products(source.clone(), decls).await.unwrap();
    for r in ["last", "retired"] {
        svc.retire(source.clone(), r.into()).await.unwrap();
    }
    let id = |r: &'static str| id_of(&pool, &source, r);
    let (shown, future, last) = (id("shown").await, id("future").await, id("last").await);
    let (retired, inactive) = (id("retired").await, id("inactive").await);

    let mut got = ask(&svc, &[&future, &last, &retired, &inactive]).await;
    assert_eq!(got.len(), 4, "{got:?}");
    assert!(got.is_sorted_by_key(|a| a.card.id.clone()));
    let mut take = |id: &str| {
        let at = got.iter().position(|a| a.product_ids == [id]).unwrap();
        got.remove(at).card
    };
    let card = take(&future);
    assert_eq!((card.name.as_str(), on_sale(&card)), ("Group g", vec![shown.as_str()]));
    let text = serde_json::to_string(&card).unwrap();
    assert!(!text.contains(MARK) && !text.contains(&future), "{text}");
    for (id, name) in [
        (&last, "Group gone"),
        (&retired, "Product retired"),
        (&inactive, "Product inactive"),
    ] {
        let card = take(id);
        assert_eq!((card.name.as_str(), card.variants.len()), (name, 0));
        assert_eq!((card.source.as_str(), card.image), (source.as_str(), None));
    }
}

#[tokio::test]
async fn an_unknown_id_is_left_out_and_a_list_over_the_cap_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = unique("f");
    svc.upsert_products(source.clone(), vec![in_group("a", "g", "s")])
        .await
        .unwrap();
    let known = id_of(&pool, &source, "a").await;
    let family = family_id(&pool, &source, "g").await;

    let got = ask(&svc, &[UNKNOWN, "not-an-id", "nul\0", "", &family, &known]).await;
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!((&got[0].card.id, &got[0].product_ids), (&family, &vec![known]));
    assert_eq!(ask(&svc, &[]).await, []);
    assert_eq!(ask(&svc, &[UNKNOWN; MAX_CARD_PRODUCTS]).await, []);
    let over = vec![UNKNOWN.to_string(); MAX_CARD_PRODUCTS + 1];
    assert_eq!(svc.family_cards(over).await.unwrap_err().status, Status::Invalid);
}
