use opsapi::{Identity, Status};
use shippingapi::MAX_EMAIL_BYTES;
use sqlx::PgPool;
use testdb::test_pool;

use crate::projection;
use crate::tests::{
    address, cleanup, drop_database, fire, kit, mark_paid, mark_refunded, order, own_database, record, shipment, uid,
    user, wait_parked, Kit,
};

const EMAIL: &str = "jan.k@shop.example";

async fn set(k: &Kit, who: &Identity, order_id: &str, email: Option<&str>) -> Result<(), opsapi::Error> {
    k.delivery
        .set_address(
            who.clone(),
            order_id.into(),
            address("Jan"),
            email.map(str::to_owned),
            None,
            None,
            None,
        )
        .await
        .map(|_| ())
}

/// The email the ERP reads with the order's address.
async fn read(k: &Kit, order_id: &str) -> Option<String> {
    let to = k.shipments.address_for(order_id.into()).await.unwrap();
    to.expect("the order has an address").email
}

async fn rows(pool: &PgPool, order_id: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM shipping.order_emails WHERE order_id = $1")
        .bind(order_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn each_call_replaces_the_email_with_the_address_and_one_without_it_clears_it() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = order(&k, &owner);
    set(&k, &owner, &id, Some("  Jan.K@Shop.example ")).await.unwrap();
    assert_eq!(read(&k, &id).await.as_deref(), Some(EMAIL), "trimmed, in lower case");
    set(&k, &owner, &id, Some("other@x.io")).await.unwrap();
    assert_eq!(read(&k, &id).await.as_deref(), Some("other@x.io"));
    for none in [None, Some(""), Some("  ")] {
        set(&k, &owner, &id, Some(EMAIL)).await.unwrap();
        assert_eq!(rows(&pool, &id).await, 1);
        set(&k, &owner, &id, none).await.unwrap();
        assert_eq!((read(&k, &id).await, rows(&pool, &id).await), (None, 0), "{none:?}");
    }
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_malformed_email_is_refused_unrepeated_and_changes_nothing() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = order(&k, &owner);
    let (local, label) = ("l".repeat(64), "d".repeat(63));
    let longest = format!("{local}@{label}.{label}.{label}.{}", "d".repeat(61));
    let too_long = format!("{:a>1$}", "@x.io", MAX_EMAIL_BYTES + 1);
    let long_local = format!("l{local}@x.io");
    for bad in [
        "jan",
        "a@b@x.io",
        "Jan <jan@x.io>",
        "jan@x.io,b@x.io",
        "jan\n@x.io",
        "jan\u{202e}@x.io",
        "€@x.io",
        "jan@１.２.３.４",
        &long_local,
        &too_long,
    ] {
        let e = set(&k, &owner, &id, Some(bad)).await.unwrap_err();
        assert_eq!(e.status, Status::Invalid, "{bad:?}");
        assert!(!e.msg.contains(bad), "{}", e.msg);
    }
    assert_eq!(crate::tests::stored(&pool, &id).await, None, "nothing was written");
    set(&k, &owner, &id, Some(&longest)).await.unwrap();
    assert_eq!(
        read(&k, &id).await,
        Some(longest),
        "the table takes what the module takes"
    );
    cleanup(&pool, &id).await;
}

#[test]
fn the_email_cap_refuses_one_byte_over_and_not_at_it() {
    use crate::conformance::conformance_address_email_rejected as over_cap;
    assert!(!over_cap(MAX_EMAIL_BYTES) && over_cap(MAX_EMAIL_BYTES + 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_owner_sets_the_email_and_only_while_the_address_may_change() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = order(&k, &owner);
    set(&k, &owner, &id, Some(EMAIL)).await.unwrap();
    for email in [Some("eve@x.io"), None] {
        let e = set(&k, &user(), &id, email).await.unwrap_err();
        assert_eq!(e.status, Status::NotFound);
        assert_eq!(read(&k, &id).await.as_deref(), Some(EMAIL));
    }
    record(&k, &id, shippingapi::ShipmentStatus::Shipped, "T-1", "k1")
        .await
        .unwrap();
    let e = set(&k, &owner, &id, None).await.unwrap_err();
    assert_eq!(e.status, Status::Conflict);
    assert_eq!(read(&k, &id).await.as_deref(), Some(EMAIL));

    let refunded = order(&k, &owner);
    mark_refunded(&k, &refunded).await;
    let e = set(&k, &owner, &refunded, Some(EMAIL)).await.unwrap_err();
    assert_eq!(e.status, Status::Conflict);
    assert_eq!(rows(&pool, &refunded).await, 0);
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn no_answer_to_the_customer_and_no_event_carries_the_email() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = order(&k, &owner);
    mark_paid(&k, &id, &owner).await;
    let set = k
        .delivery
        .set_address(
            owner.clone(),
            id.clone(),
            address("Jan"),
            Some(EMAIL.into()),
            None,
            None,
            None,
        )
        .await
        .unwrap();
    let page = k.delivery.my_shipments(owner.clone(), String::new(), 0).await.unwrap();
    assert_eq!(page.items, std::slice::from_ref(&set));
    let book = k.delivery.my_addresses(owner.clone()).await.unwrap();
    let events: Vec<String> =
        sqlx::query_scalar("SELECT payload::text FROM asyncevents.events WHERE payload->>'order_id' = $1")
            .bind(&id)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(events.len(), 1, "the awaiting shipment was announced");
    let told = [
        serde_json::to_string(&set).unwrap(),
        serde_json::to_string(&page).unwrap(),
        serde_json::to_string(&book).unwrap(),
        events.concat(),
    ];
    for text in told {
        assert!(!text.contains(EMAIL) && !text.contains("email"), "{text}");
    }
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_purge_deletes_the_email_and_a_late_write_leaves_none() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let (gone, kept) = (user(), user());
    let (id, other) = (shipment(&k, &gone).await, order(&k, &kept));
    set(&k, &gone, &id, Some(EMAIL)).await.unwrap();
    set(&k, &kept, &other, Some(EMAIL)).await.unwrap();
    let late = order(&k, &gone);

    let mut purge = pool.begin().await.unwrap();
    projection::plant_purged_user(&mut purge, &uid(&gone)).await.unwrap();
    let racer = {
        let (delivery, who, order_id) = (k.delivery.clone(), gone.clone(), late.clone());
        tokio::spawn(async move {
            delivery
                .set_address(who, order_id, address("Jan"), Some(EMAIL.into()), None, None, None)
                .await
        })
    };
    wait_parked(&pool, &gone, 1, || racer.is_finished()).await;
    purge.commit().await.unwrap();
    assert_eq!(racer.await.unwrap().unwrap_err().status, Status::NotFound);

    fire(&k.svc, &pool, projection::PURGE_SCHEDULE_NAME).await;
    assert_eq!(k.shipments.address_for(id.clone()).await.unwrap(), None);
    assert_eq!((rows(&pool, &id).await, rows(&pool, &late).await), (0, 0));
    assert_eq!(
        read(&k, &other).await.as_deref(),
        Some(EMAIL),
        "another user keeps theirs"
    );

    let e = set(&k, &gone, &id, Some(EMAIL)).await.unwrap_err();
    assert_eq!(e.status, Status::NotFound);
    assert_eq!(rows(&pool, &id).await, 0, "a write after the purge leaves nothing");
    cleanup(&pool, &id).await;
    cleanup(&pool, &other).await;
    drop_database(&shared, database, pool).await;
}
