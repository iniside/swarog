use std::sync::Arc;

use mailevents::SendRequested;
use opsapi::{Caller, Identity, Status};
use shippingapi::{shipments_rpc, AddressEntry, BookAddressAnswer, ShipmentStatus, Shipments};
use sqlx::PgPool;
use storeapi::{Order, OrderDelivery, OrderState, DELIVERY_KIND_LOCKER};
use testdb::test_pool;

use crate::order_mail::ClaimedMail;
use crate::order_mail_tests::{forget, mailing};
use crate::order_mail_text_tests::paid_order;
use crate::projection;
use crate::tests::*;

const EMAIL: &str = "jan@shop.example";

async fn saved(k: &Kit, who: &Identity, recipient: &str) -> String {
    let entry = AddressEntry {
        label: recipient.into(),
        address: address(recipient),
        is_default: false,
    };
    k.delivery.add_address(who.clone(), entry).await.unwrap().id
}

async fn copy(k: &Kit, order_id: &str, who: &Identity, address_id: &str) -> BookAddressAnswer {
    k.shipments
        .set_address_from_book(order_id.into(), uid(who), address_id.into(), EMAIL.into(), "pl".into())
        .await
        .unwrap()
}

/// Recipient, email and language of the order; `None` without an address.
async fn kept(pool: &PgPool, order_id: &str) -> Option<(String, Option<String>, Option<String>)> {
    sqlx::query_as(
        "SELECT a.recipient, e.email, l.language FROM shipping.addresses a \
           LEFT JOIN shipping.order_emails e ON e.order_id = a.order_id \
           LEFT JOIN shipping.order_languages l ON l.order_id = a.order_id WHERE a.order_id = $1",
    )
    .bind(order_id)
    .fetch_optional(pool)
    .await
    .unwrap()
}

fn has(recipient: &str) -> Option<(String, Option<String>, Option<String>)> {
    Some((recipient.into(), Some(EMAIL.into()), Some("pl".into())))
}

fn change(k: &Kit, order_id: &str, with: impl FnOnce(&mut Order)) {
    let mut found = k.orders.found.lock().unwrap();
    with(found.get_mut(order_id).unwrap().as_mut().unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_saved_address_is_written_as_set_address_writes_it() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = order(&k, &owner);
    let home = saved(&k, &owner, "Jan").await;
    let work = saved(&k, &owner, "Ewa").await;

    for _ in 0..2 {
        assert_eq!(copy(&k, &id, &owner, &home).await, BookAddressAnswer::Set);
        assert_eq!(kept(&pool, &id).await, has("Jan"));
        assert_eq!(events(&pool, &id).await, 1);
    }
    assert_eq!(stored(&pool, &id).await, Some(("awaiting".into(), String::new())));
    assert_eq!(
        k.shipments.address_for(id.clone()).await.unwrap().unwrap().address,
        address("Jan")
    );

    assert_eq!(copy(&k, &id, &owner, &work).await, BookAddressAnswer::Set);
    assert_eq!(kept(&pool, &id).await, has("Ewa"));
    let entry = AddressEntry {
        label: String::new(),
        address: address("Ola"),
        is_default: false,
    };
    k.delivery.update_address(owner.clone(), work, entry).await.unwrap();
    assert_eq!(kept(&pool, &id).await, has("Ewa"), "the order keeps its own copy");
    assert_eq!(events(&pool, &id).await, 1);
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_is_an_answer_and_writes_nothing() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let (owner, other) = (user(), user());
    let id = order(&k, &owner);
    let home = saved(&k, &owner, "Jan").await;
    let theirs = saved(&k, &other, "Obcy").await;

    for gone in [theirs.as_str(), &uuid(), "not-an-id"] {
        assert_eq!(copy(&k, &id, &owner, gone).await, BookAddressAnswer::AddressGone);
    }
    assert_eq!(copy(&k, &id, &other, &theirs).await, BookAddressAnswer::NoSuchOrder);
    assert_eq!(copy(&k, &uuid(), &owner, &home).await, BookAddressAnswer::NoSuchOrder);
    assert_eq!(copy(&k, "x", &owner, &home).await, BookAddressAnswer::NoSuchOrder);

    for (state, answer) in [
        (OrderState::Fulfilled, BookAddressAnswer::OrderSent),
        (OrderState::Cancelled, BookAddressAnswer::OrderGivenUp),
        (OrderState::Refunded, BookAddressAnswer::OrderGivenUp),
        (OrderState::Chargeback, BookAddressAnswer::OrderGivenUp),
    ] {
        change(&k, &id, |o| o.state = state);
        assert_eq!(copy(&k, &id, &owner, &home).await, answer, "{state:?}");
    }
    change(&k, &id, |o| {
        o.state = OrderState::Pending;
        o.delivery = Some(OrderDelivery {
            kind: Some(DELIVERY_KIND_LOCKER.into()),
            ..paid_order(&id, "x").delivery.unwrap()
        });
    });
    assert_eq!(copy(&k, &id, &owner, &home).await, BookAddressAnswer::NotToAnAddress);
    change(&k, &id, |o| o.delivery = None);

    sqlx::query("UPDATE shipping.saved_addresses SET country = 'pl' WHERE id = $1")
        .bind(&home)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(copy(&k, &id, &owner, &home).await, BookAddressAnswer::AddressUnusable);
    k.delivery.delete_address(owner.clone(), home.clone()).await.unwrap();
    assert_eq!(copy(&k, &id, &owner, &home).await, BookAddressAnswer::AddressGone);

    for (email, language) in [("", "pl"), ("nobody", "pl"), (EMAIL, "de")] {
        let refused = k
            .shipments
            .set_address_from_book(id.clone(), uid(&owner), uuid(), email.into(), language.into())
            .await;
        assert_eq!(refused.unwrap_err().status, Status::Invalid);
    }
    assert_eq!(kept(&pool, &id).await, None);
    assert_eq!(stored(&pool, &id).await, None);
    assert_eq!(events(&pool, &id).await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sent_or_given_up_shipment_keeps_its_address() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let home = saved(&k, &owner, "Jan").await;
    let work = saved(&k, &owner, "Ewa").await;

    let sent = order(&k, &owner);
    assert_eq!(copy(&k, &sent, &owner, &home).await, BookAddressAnswer::Set);
    record(&k, &sent, ShipmentStatus::Shipped, "T-1", "k1").await.unwrap();
    assert_eq!(copy(&k, &sent, &owner, &work).await, BookAddressAnswer::OrderSent);

    // Store has not heard of the refund yet, or answered before it.
    let given_up = order(&k, &owner);
    assert_eq!(copy(&k, &given_up, &owner, &home).await, BookAddressAnswer::Set);
    mark_refunded(&k, &given_up).await;
    assert_eq!(
        copy(&k, &given_up, &owner, &work).await,
        BookAddressAnswer::OrderGivenUp
    );
    let never = order(&k, &owner);
    mark_refunded(&k, &never).await;
    assert_eq!(copy(&k, &never, &owner, &work).await, BookAddressAnswer::OrderGivenUp);

    assert_eq!(kept(&pool, &sent).await, has("Jan"));
    assert_eq!(kept(&pool, &given_up).await, has("Jan"));
    assert_eq!(kept(&pool, &never).await, None);
    cleanup(&pool, &sent).await;
    cleanup(&pool, &given_up).await;
}

/// The book is read under the user's lock: a delete or a purge that holds it is seen by the copy that waits.
#[tokio::test(flavor = "multi_thread")]
async fn a_copy_waits_for_a_delete_and_for_a_deleted_account() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    for account in [false, true] {
        let owner = user();
        let id = order(&k, &owner);
        let home = saved(&k, &owner, "Jan").await;

        let mut held = pool.begin().await.unwrap();
        let user_id = uid(&owner);
        crate::service::lock_user(&mut held, &user_id).await.unwrap();
        let (shipments, order_id, address_id, who) = (k.shipments.clone(), id.clone(), home.clone(), user_id.clone());
        let waiting = tokio::spawn(async move {
            shipments
                .set_address_from_book(order_id, who, address_id, EMAIL.into(), "en".into())
                .await
        });
        wait_parked(&pool, &owner, 1, || waiting.is_finished()).await;
        if account {
            projection::plant_purged_user(&mut held, &user_id).await.unwrap();
        } else {
            sqlx::query("DELETE FROM shipping.saved_addresses WHERE id = $1")
                .bind(&home)
                .execute(&mut *held)
                .await
                .unwrap();
        }
        held.commit().await.unwrap();

        let answer = waiting.await.unwrap().unwrap();
        let expected = if account {
            BookAddressAnswer::AccountDeleted
        } else {
            BookAddressAnswer::AddressGone
        };
        assert_eq!(answer, expected);
        assert_eq!(stored(&pool, &id).await, None);
        sqlx::query("DELETE FROM shipping.saved_addresses WHERE user_id = $1")
            .bind(&user_id)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("DELETE FROM shipping.purged_users WHERE user_id = $1")
            .bind(&user_id)
            .execute(&pool)
            .await
            .unwrap();
    }
}

/// Through the client of another process, as in the split, then the order is paid and sent: its mails go to the
/// copied email in the copied language.
#[tokio::test(flavor = "multi_thread")]
async fn the_mails_of_an_order_addressed_over_the_edge_go_out() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = mailing(&pool).await;
    let owner = user();
    let id = order(&k, &owner);
    let home = saved(&k, &owner, "Jan").await;

    let ca = edge::DevCA::generate().unwrap();
    let mut server = edge::Server::new();
    shippingrpc::shipments_rpc::register_server(&mut server, k.svc.clone());
    let running = server.listen("127.0.0.1:0".parse().unwrap(), &ca).unwrap();
    let caller: Arc<dyn Caller> = Arc::new(edge::Client::dial(running.local_addr(), &ca).await.unwrap());
    let ctx = lifecycle::Context::new();
    shippingrpc::shipments_rpc::provide_remote(ctx.registry(), caller);
    let far = ctx.registry().require::<dyn Shipments>(shipments_rpc::REGISTRY_KEY);
    let send =
        |address_id: String| far.set_address_from_book(id.clone(), uid(&owner), address_id, EMAIL.into(), "pl".into());
    assert_eq!(send(uuid()).await.unwrap(), BookAddressAnswer::AddressGone);
    assert_eq!(send(home).await.unwrap(), BookAddressAnswer::Set);
    running.close();

    k.orders
        .found
        .lock()
        .unwrap()
        .insert(id.clone(), Ok(paid_order(&id, &uid(&owner))));
    mark_paid(&k, &id, &owner).await;
    k.svc.drain_mails::<ClaimedMail>(usize::MAX).await.unwrap();
    record(&k, &id, ShipmentStatus::Shipped, "T-9", "k1").await.unwrap();
    k.svc.drain_mails::<ClaimedMail>(usize::MAX).await.unwrap();

    let sent: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT payload FROM asyncevents.events WHERE topic = 'mail.send_requested' \
            AND payload->>'idempotency_key' LIKE 'shipping-order-%-' || $1 ORDER BY producer_xid, tie_breaker",
    )
    .bind(&id)
    .fetch_all(&pool)
    .await
    .unwrap();
    let sent: Vec<SendRequested> = sent.into_iter().map(|p| serde_json::from_value(p).unwrap()).collect();
    assert_eq!(sent.len(), 2);
    assert!(sent.iter().all(|m| m.to == EMAIL), "{sent:?}");
    assert!(sent[1].body.contains("Numer przesyłki: T-9"), "{}", sent[1].body);
    forget(&pool, &id).await;
    drop_database(&shared, database, pool).await;
}
