//! The present of an order: what is refused, until when it changes, what the ERP reads and what a deletion leaves.

use std::sync::Arc;

use lifecycle::Context;
use opsapi::{Caller, Error, Identity, Status};
use shippingapi::*;
use sqlx::PgPool;
use testdb::test_pool;

use crate::admin::tests::present_seen;
use crate::order_locker_tests::{
    blocked_by, change, locker_order, paid_in_store, person, pid, refused, with_lockers, KRA, WAW,
};
use crate::projection;
use crate::tests::*;
use crate::Service;

fn present(message: &str) -> Present {
    Present {
        message: message.into(),
        wished_day: None,
        hide_prices: true,
    }
}

fn wished(message: &str, day: &str) -> Present {
    Present {
        wished_day: Some(day.into()),
        ..present(message)
    }
}

async fn put(
    svc: &Service,
    who: &Identity,
    id: &str,
    name: &str,
    present: Option<Present>,
) -> Result<Option<Present>, Error> {
    let done = svc.set_address(who.clone(), id.into(), address(name), None, None, None, present);
    done.await.map(|s| s.present)
}

async fn put_locker(
    svc: &Service,
    who: &Identity,
    id: &str,
    code: &str,
    present: Option<Present>,
) -> Result<Option<Present>, Error> {
    let code = Some(code.to_owned());
    let done = svc.set_address(who.clone(), id.into(), person("Jan"), None, None, code, present);
    done.await.map(|s| s.present)
}

/// The name and the present the owner reads, which fixes nothing.
async fn shown(svc: &Service, who: &Identity, id: &str) -> (String, Option<Present>) {
    let s = svc.get_my_shipment(who.clone(), id.into()).await.unwrap();
    (s.address.recipient, s.present)
}

/// The day so many days from today in Warsaw.
async fn day(pool: &PgPool, ahead: i32) -> String {
    sqlx::query_scalar("SELECT to_char((now() AT TIME ZONE 'Europe/Warsaw')::date + $1, 'YYYY-MM-DD')")
        .bind(ahead)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The rows of the present and of the mark.
async fn rows(pool: &PgPool, id: &str) -> (i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM shipping.order_presents WHERE order_id = $1), \
                (SELECT count(*) FROM shipping.handed_orders WHERE order_id = $1)",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_present_told_with_the_address_stays_until_an_empty_one() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = order(&k, &owner);
    let told = Present {
        message: "  Best wishes,\r\nAnna 🎁 ".into(),
        wished_day: Some(day(&pool, 7).await),
        hide_prices: false,
    };
    let kept = Present {
        message: "Best wishes,\nAnna 🎁".into(),
        ..told.clone()
    };
    assert_eq!(
        put(&k.svc, &owner, &id, "Jan", Some(told)).await.unwrap(),
        Some(kept.clone())
    );
    assert_eq!(put(&k.svc, &owner, &id, "Ewa", None).await.unwrap(), Some(kept.clone()));
    assert_eq!(shown(&k.svc, &owner, &id).await, ("Ewa".into(), Some(kept.clone())));

    let entry = AddressEntry {
        address: address("Book"),
        ..AddressEntry::default()
    };
    let saved = k.delivery.add_address(owner.clone(), entry).await.unwrap();
    let copied = k
        .shipments
        .set_address_from_book(id.clone(), uid(&owner), saved.id, "jan@x.io".into(), "pl".into());
    assert_eq!(copied.await.unwrap(), BookAddressAnswer::Set);
    assert_eq!(shown(&k.svc, &owner, &id).await, ("Book".into(), Some(kept)));

    let blank = Present {
        message: " \n".into(),
        wished_day: Some(String::new()),
        hide_prices: false,
    };
    assert_eq!(put(&k.svc, &owner, &id, "Jan", Some(blank)).await.unwrap(), None);
    assert_eq!(shown(&k.svc, &owner, &id).await, ("Jan".into(), None));
    assert_eq!(rows(&pool, &id).await, (0, 0));
    cleanup(&pool, &id).await;
}

/// Each of the three that end the time for changes does so alone.
#[tokio::test(flavor = "multi_thread")]
async fn after_the_payment_or_the_erps_read_only_the_same_present_is_taken() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    for end in ["store", "event", "erp"] {
        let (with, without) = (order(&k, &owner), order(&k, &owner));
        put(&k.svc, &owner, &with, "Jan", Some(present("Hi"))).await.unwrap();
        put(&k.svc, &owner, &without, "Jan", None).await.unwrap();
        for id in [&with, &without] {
            match end {
                "store" => paid_in_store(&k, id),
                "event" => mark_paid(&k, id, &owner).await,
                _ => {
                    let given = k.shipments.address_for(id.clone()).await.unwrap().unwrap();
                    assert_eq!(given.present, (id == &with).then(|| present("Hi")));
                    assert_eq!(rows(&pool, id).await.1, 1);
                }
            }
        }
        for (id, other) in [
            (&with, present("Bye")),
            (&with, Present::default()),
            (&without, present("Hi")),
        ] {
            let said = put(&k.svc, &owner, id, "Eve", Some(other)).await;
            refused(said, Status::Conflict, PRESENT_FIXED);
            assert_eq!(shown(&k.svc, &owner, id).await.0, "Jan", "{end}");
        }
        let same = put(&k.svc, &owner, &with, "Ewa", Some(present("Hi"))).await.unwrap();
        assert_eq!(same, Some(present("Hi")), "{end}");
        let none = put(&k.svc, &owner, &without, "Ewa", Some(Present::default())).await;
        assert_eq!(none.unwrap(), None, "{end}");
        for id in [&with, &without] {
            assert_eq!(shown(&k.svc, &owner, id).await.0, "Ewa", "{end}");
            cleanup(&pool, id).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_present_comes_with_a_locker_chosen_later() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let svc = with_lockers(&k);
    let id = locker_order(&k, &owner);
    paid_in_store(&k, &id);
    mark_paid(&k, &id, &owner).await;
    assert_eq!(k.shipments.address_for(id.clone()).await.unwrap(), None);
    assert_eq!(rows(&pool, &id).await, (0, 0), "nothing was handed out");
    for _ in 0..2 {
        let taken = put_locker(&svc, &owner, &id, WAW, Some(present("Hi"))).await.unwrap();
        assert_eq!(taken, Some(present("Hi")));
    }
    let other = put_locker(&svc, &owner, &id, WAW, Some(present("Bye"))).await;
    refused(other, Status::Conflict, PRESENT_FIXED);

    let unpaid = locker_order(&k, &owner);
    put_locker(&svc, &owner, &unpaid, WAW, Some(present("Hi")))
        .await
        .unwrap();
    let moved = put_locker(&svc, &owner, &unpaid, KRA, None).await.unwrap();
    assert_eq!(moved, Some(present("Hi")));
    for id in [&id, &unpaid] {
        cleanup(&pool, id).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_wished_day_is_near_and_a_stored_one_is_taken_the_next_morning() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = order(&k, &owner);
    let (today, far) = (day(&pool, 0).await, day(&pool, 61).await);
    let absent = format!("{}-02-30", &day(&pool, 30).await[..4]);
    for bad in [today.as_str(), &far, &absent, "tomorrow", "2027-1-1", "a\0"] {
        let said = put(&k.svc, &owner, &id, "Jan", Some(wished("Hi", bad))).await;
        refused(said, Status::Invalid, PRESENT_DAY_REFUSED);
        assert_eq!(stored(&pool, &id).await, None, "{bad}");
    }
    for ahead in [60, 1] {
        let near = wished("Hi", &day(&pool, ahead).await);
        let taken = put(&k.svc, &owner, &id, "Jan", Some(near.clone())).await.unwrap();
        assert_eq!(taken, Some(near));
    }

    // The night passes: the day wished for is today.
    sqlx::query("UPDATE shipping.order_presents SET wished_on = $2::text::date WHERE order_id = $1")
        .bind(&id)
        .bind(&today)
        .execute(&pool)
        .await
        .unwrap();
    for message in ["Hi", "Another"] {
        let again = wished(message, &today);
        let taken = put(&k.svc, &owner, &id, "Jan", Some(again.clone())).await.unwrap();
        assert_eq!(taken, Some(again));
    }
    paid_in_store(&k, &id);
    let repeat = put(&k.svc, &owner, &id, "Jan", Some(wished("Another", &today))).await;
    assert_eq!(repeat.unwrap(), Some(wished("Another", &today)));
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_message_and_a_company_are_refused_and_write_nothing() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = order(&k, &owner);
    let longest = "ż".repeat(MAX_PRESENT_MESSAGE_CHARS);
    for bad in [format!("{longest}ż"), "a\u{202e}b".into(), "a\0b".into()] {
        let e = put(&k.svc, &owner, &id, "Jan", Some(present(&bad))).await.unwrap_err();
        assert!(!e.msg.contains(&bad), "{}", e.msg);
        refused::<()>(Err(e), Status::Invalid, PRESENT_MESSAGE_REFUSED);
    }
    change(&k, &id, |o| o.company = Some(storeapi::OrderCompany::default()));
    let said = put(&k.svc, &owner, &id, "Jan", Some(present("Hi"))).await;
    refused(said, Status::Invalid, PRESENT_NOT_ALLOWED);
    assert_eq!(stored(&pool, &id).await, None);
    let plain = put(&k.svc, &owner, &id, "Jan", Some(Present::default())).await;
    assert_eq!(plain.unwrap(), None);
    change(&k, &id, |o| o.company = None);
    let taken = put(&k.svc, &owner, &id, "Jan", Some(present(&longest))).await;
    assert_eq!(taken.unwrap(), Some(present(&longest)));
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_that_waits_for_the_erps_read_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = order(&k, &owner);
    put(&k.svc, &owner, &id, "Jan", Some(present("Hi"))).await.unwrap();

    let mut reading = pool.begin().await.unwrap();
    let reader = pid(&mut reading).await;
    sqlx::query("SELECT * FROM shipping.hand_out_order($1)")
        .bind(&id)
        .execute(&mut *reading)
        .await
        .unwrap();
    let (svc, who, order_id) = (k.svc.clone(), owner.clone(), id.clone());
    let late = tokio::spawn(async move { put(&svc, &who, &order_id, "Eve", Some(present("Bye"))).await });
    blocked_by(&pool, reader).await;
    reading.commit().await.unwrap();
    refused(late.await.unwrap(), Status::Conflict, PRESENT_FIXED);
    assert_eq!(shown(&k.svc, &owner, &id).await, ("Jan".into(), Some(present("Hi"))));
    cleanup(&pool, &id).await;
}

/// Without a row in `shipments` there is nothing to lock, so the read ends there: it does not come to the marks, whose
/// table is held here, and hands out no address written meanwhile.
#[tokio::test(flavor = "multi_thread")]
async fn the_erps_read_of_an_order_without_a_shipment_ends_before_the_marks() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let mut marks = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE shipping.handed_orders IN SHARE MODE")
        .execute(&mut *marks)
        .await
        .unwrap();
    let read = k.shipments.address_for(order(&k, &user()));
    let read = tokio::time::timeout(std::time::Duration::from_secs(5), read).await;
    marks.rollback().await.unwrap();
    assert_eq!(read.expect("the read waits for the marks").unwrap(), None);
}

/// Between the deletion and the purge only the admin could still tell of it.
#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_account_leaves_no_present() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let (gone, stays) = (user(), user());
    let (id, other) = (order(&k, &gone), order(&k, &stays));
    put(&k.svc, &gone, &id, "Jan", Some(present("Hi"))).await.unwrap();
    put(&k.svc, &stays, &other, "Ewa", Some(present("Hi"))).await.unwrap();
    k.shipments.address_for(id.clone()).await.unwrap().unwrap();
    mark_paid(&k, &id, &gone).await;
    let mut tx = pool.begin().await.unwrap();
    projection::plant_purged_user(&mut tx, &uid(&gone)).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(present_seen(&k.svc, &id).await, (false, Vec::new()));

    let late = put(&k.svc, &gone, &id, "Jan", Some(present("Hi"))).await.unwrap_err();
    assert_eq!(late.status, Status::NotFound);
    fire(&k.svc, &pool, projection::PURGE_SCHEDULE_NAME).await;
    assert_eq!((rows(&pool, &id).await, rows(&pool, &other).await), ((0, 0), (1, 0)));
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_operator_sees_the_present_before_the_order_is_packed() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let (id, plain) = (order(&k, &owner), order(&k, &owner));
    let wish = wished("Best wishes", &day(&pool, 3).await);
    put(&k.svc, &owner, &id, "Jan", Some(wish.clone())).await.unwrap();
    put(&k.svc, &owner, &plain, "Jan", None).await.unwrap();
    for id in [&id, &plain] {
        mark_paid(&k, id, &owner).await;
    }
    let (opens, facts) = present_seen(&k.svc, &id).await;
    let facts: Vec<&str> = facts.iter().map(|(_, value)| value.as_str()).collect();
    let day = wish.wished_day.unwrap();
    assert_eq!(
        (opens, facts),
        (true, vec!["Best wishes", &day, "no prices in the parcel"])
    );
    assert_eq!(present_seen(&k.svc, &plain).await, (false, Vec::new()));
    for id in [&id, &plain] {
        cleanup(&pool, id).await;
    }
}

/// Through the clients of other processes, as in the split: the page's call with a refusal and the ERP's read.
#[tokio::test(flavor = "multi_thread")]
async fn a_present_passes_the_edge() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = order(&k, &owner);
    let ca = edge::DevCA::generate().unwrap();
    let mut server = edge::Server::new();
    shippingrpc::delivery_rpc::register_server(&mut server, k.svc.clone());
    shippingrpc::shipments_rpc::register_server(&mut server, k.svc.clone());
    let running = server.listen("127.0.0.1:0".parse().unwrap(), &ca).unwrap();
    let caller: Arc<dyn Caller> = Arc::new(edge::Client::dial(running.local_addr(), &ca).await.unwrap());
    let ctx = Context::new();
    shippingrpc::delivery_rpc::provide_remote(ctx.registry(), caller.clone());
    shippingrpc::shipments_rpc::provide_remote(ctx.registry(), caller);
    let page = ctx.registry().require::<dyn Delivery>(delivery_rpc::REGISTRY_KEY);
    let erp = ctx.registry().require::<dyn Shipments>(shipments_rpc::REGISTRY_KEY);
    let tell = |p: Present| page.set_address(owner.clone(), id.clone(), address("Jan"), None, None, None, Some(p));

    let wish = wished("Hi", &day(&pool, 1).await);
    assert_eq!(tell(wish.clone()).await.unwrap().present, Some(wish.clone()));
    let given = erp.address_for(id.clone()).await.unwrap().unwrap();
    assert_eq!((given.address, given.present), (address("Jan"), Some(wish.clone())));
    refused(tell(present("Bye")).await, Status::Conflict, PRESENT_FIXED);
    let read = page.get_my_shipment(owner.clone(), id.clone()).await.unwrap();
    assert_eq!(read.present, Some(wish));
    running.close();
    cleanup(&pool, &id).await;
}
