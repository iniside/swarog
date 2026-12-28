use storeapi::{Order, OrderCompany, OrderCompanyAddress, Orders};

use crate::order_delivery::tests::{paid_event, request};
use crate::order_tests::{payment, user};
use crate::orders::PaidOutcome;
use crate::vat::tests::Kit;

const COMPANY: &str = "00000000-0000-4000-8000-00000000c001";

pub(crate) fn bistro() -> OrderCompany {
    OrderCompany {
        id: COMPANY.into(),
        name: "Bistro".into(),
        tax_number: "5260250274".into(),
        address: OrderCompanyAddress {
            line1: "ul. Prosta 1".into(),
            line2: "lok. 2".into(),
            postal_code: "00-001".into(),
            city: "Warszawa".into(),
            country: "PL".into(),
        },
    }
}

pub(crate) async fn keep(k: &Kit, order_id: &str, c: &OrderCompany) {
    sqlx::query(
        "INSERT INTO store.order_companies \
           (order_id, company_id, name, tax_number, line1, line2, postal_code, city, country) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(order_id)
    .bind(&c.id)
    .bind(&c.name)
    .bind(&c.tax_number)
    .bind(&c.address.line1)
    .bind(&c.address.line2)
    .bind(&c.address.postal_code)
    .bind(&c.address.city)
    .bind(&c.address.country)
    .execute(&k.pool)
    .await
    .unwrap();
}

fn nets(o: &Order) -> (Option<i64>, Option<i64>, Option<i64>) {
    let delivery = o.delivery.as_ref().unwrap();
    (o.lines[0].net_price, o.lines[0].net_total, delivery.net_price)
}

/// What the checkout refuses since, an order can still hold: its product had no rate.
#[tokio::test(flavor = "multi_thread")]
async fn an_order_with_an_unknown_rate_leaves_out_the_net_amounts_of_its_line_only() {
    let Some(k) = Kit::new().await else { return };
    let pan = k.product("pan", 1_000, None).await;
    k.courier_rate(1, Some(2_300)).await;
    let asked = request(&pan, 2, Some(&k.s.courier), Some(3_900));
    let made = k.s.svc().checkout(user(), asked).await.unwrap();
    keep(&k, &made.id, &bistro()).await;
    let o = crate::order_tests::order(k.s.svc(), &made.id).await;
    assert_eq!((o.company.as_ref(), o.vat.as_ref()), (Some(&bistro()), None));
    assert_eq!(nets(&o), (None, None, Some(1_545)));
    let wire = serde_json::to_value(&o.lines[0]).unwrap();
    assert!(
        wire.get("net_price").is_none() && wire.get("net_total").is_none(),
        "{wire}"
    );
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_tells_its_company_and_net_amounts_and_the_paid_event_only_its_id() {
    let Some(k) = Kit::new().await else { return };
    let plane = asyncevents::Plane::new(k.pool.clone(), testdb::dsn().to_string()).unwrap();
    plane.migrate().await.unwrap();
    let pan = k.product("pan", 999, Some(2_300)).await;
    k.courier_rate(1, Some(2_300)).await;
    let (who, svc) = (user(), k.s.svc());
    let ordered = || svc.checkout(who.clone(), request(&pan, 3, Some(&k.s.courier), Some(4_897)));

    let private = ordered().await.unwrap();
    assert_eq!((nets(&private), &private.company), ((None, None, None), &None));
    svc.mark_paid(payment(&private)).await.unwrap();
    assert_eq!(paid_event(&k.pool, &private.id).await.company_id, None);

    let made = ordered().await.unwrap();
    keep(&k, &made.id, &bistro()).await;
    assert_eq!(svc.mark_paid(payment(&made)).await.unwrap(), PaidOutcome::Paid);
    let paid = paid_event(&k.pool, &made.id).await;
    assert_eq!(paid.company_id.as_deref(), Some(COMPANY));
    let wire = serde_json::to_string(&paid).unwrap();
    assert!(!wire.contains("Bistro") && !wire.contains("5260250274"), "{wire}");

    let found = Orders::find_order(svc.as_ref(), made.id.clone())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.company, Some(bistro()));
    assert_eq!(nets(&found), (Some(812), Some(2_437), Some(1_545)));
    assert_eq!((found.total, found.vat), (made.total, made.vat));
    let buyers = svc.get_my_order(who.clone(), made.id.clone()).await.unwrap();
    assert_eq!(buyers.company, Some(bistro()));
    k.close().await;
}
