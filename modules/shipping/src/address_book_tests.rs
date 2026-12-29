use opsapi::{Identity, Status};
use shippingapi::{Address, AddressEntry, SavedAddress, MAX_ADDRESS_LABEL_BYTES, MAX_SAVED_ADDRESSES};
use sqlx::PgPool;
use testdb::test_pool;

use crate::projection;
use crate::tests::{
    address, cleanup, drop_database, fire, kit, order, own_database, to, uid, user, uuid, wait_parked, Kit,
};

fn entry(label: &str, is_default: bool) -> AddressEntry {
    AddressEntry {
        label: label.into(),
        address: address(label),
        is_default,
    }
}

async fn add(k: &Kit, who: &Identity, label: &str, is_default: bool) -> SavedAddress {
    k.delivery
        .add_address(who.clone(), entry(label, is_default))
        .await
        .unwrap()
}

/// The labels of the book in its order, after checking that exactly the first is the default.
async fn labels(k: &Kit, who: &Identity) -> Vec<String> {
    let book = k.delivery.my_addresses(who.clone()).await.unwrap();
    for (i, saved) in book.iter().enumerate() {
        assert_eq!(saved.is_default, i == 0, "{book:?}");
    }
    book.into_iter().map(|s| s.label).collect()
}

async fn rows(pool: &PgPool, who: &Identity) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM shipping.saved_addresses WHERE user_id = $1")
        .bind(uid(who))
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_book_that_is_not_empty_always_has_one_default() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let me = user();
    assert!(labels(&k, &me).await.is_empty());

    let a = add(&k, &me, "a", false).await;
    assert!(a.is_default, "the first address is the default");
    let b = add(&k, &me, "b", false).await;
    let c = add(&k, &me, "c", true).await;
    assert_eq!(labels(&k, &me).await, ["c", "a", "b"]);

    let kept = k
        .delivery
        .update_address(me.clone(), c.id.clone(), entry("c2", false))
        .await
        .unwrap();
    assert!(kept.is_default, "the default stays until another takes over");
    assert_eq!(labels(&k, &me).await, ["c2", "a", "b"]);
    let moved = k
        .delivery
        .update_address(me.clone(), b.id.clone(), entry("b", true))
        .await
        .unwrap();
    assert_eq!(k.delivery.my_addresses(me.clone()).await.unwrap()[0], moved);
    assert_eq!(labels(&k, &me).await, ["b", "a", "c2"]);

    k.delivery.delete_address(me.clone(), b.id).await.unwrap();
    assert_eq!(labels(&k, &me).await, ["a", "c2"], "the oldest one left takes over");
    k.delivery.delete_address(me.clone(), c.id).await.unwrap();
    assert_eq!(labels(&k, &me).await, ["a"]);
    k.delivery.delete_address(me.clone(), a.id).await.unwrap();
    assert!(labels(&k, &me).await.is_empty());
    assert!(add(&k, &me, "again", false).await.is_default);

    let second = sqlx::query(
        "INSERT INTO shipping.saved_addresses \
         (user_id, label, recipient, line1, line2, postal_code, city, country, phone, is_default) \
         VALUES ($1, '', 'r', 'l', '', 'p', 'c', 'PL', '', true)",
    )
    .bind(uid(&me))
    .execute(&pool)
    .await
    .unwrap_err();
    assert!(second.as_database_error().unwrap().is_unique_violation());
}

/// Two adds held at the user's lock together: both must count what the other wrote.
#[tokio::test(flavor = "multi_thread")]
async fn two_adds_at_once_keep_the_limit_and_one_default() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    for held in [0, MAX_SAVED_ADDRESSES - 1] {
        let me = user();
        for i in 0..held {
            add(&k, &me, &i.to_string(), false).await;
        }
        let mut gate = pool.begin().await.unwrap();
        crate::service::lock_user(&mut gate, &uid(&me)).await.unwrap();
        let racers: Vec<_> = (0..2)
            .map(|_| {
                let (delivery, who) = (k.delivery.clone(), me.clone());
                tokio::spawn(async move { delivery.add_address(who, entry("racer", true)).await })
            })
            .collect();
        wait_parked(&pool, &me, 2, || racers.iter().any(|r| r.is_finished())).await;
        gate.commit().await.unwrap();

        let mut saved = 0;
        for racer in racers {
            match racer.await.unwrap() {
                Ok(_) => saved += 1,
                Err(e) => assert_eq!(e.status, Status::Conflict, "{e:?}"),
            }
        }
        assert_eq!(saved, if held == 0 { 2 } else { 1 });
        assert_eq!(labels(&k, &me).await.len() as i64, held + saved);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn another_users_address_answers_like_an_unknown_one() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let (owner, eve) = (user(), user());
    let mine = add(&k, &owner, "home", false).await;
    add(&k, &eve, "eve", false).await;

    let mut answers = Vec::new();
    for id in [mine.id.clone(), uuid(), "not-an-id".to_string()] {
        let update = k
            .delivery
            .update_address(eve.clone(), id.clone(), entry("x", true))
            .await;
        let delete = k.delivery.delete_address(eve.clone(), id).await;
        answers.push(update.unwrap_err());
        answers.push(delete.unwrap_err());
    }
    for e in &answers {
        assert_eq!((e.status, &e.msg), (Status::NotFound, &answers[0].msg));
    }
    assert_eq!(k.delivery.my_addresses(owner).await.unwrap(), [mine]);
    assert_eq!(labels(&k, &eve).await, ["eve"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_malformed_entry_is_refused_and_changes_nothing() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let me = user();
    let saved = add(&k, &me, "home", false).await;

    let cases: [fn(&mut AddressEntry); 10] = [
        |e| e.label = "a".repeat(MAX_ADDRESS_LABEL_BYTES + 1),
        |e| e.label = "ho\u{200b}me".into(),
        |e| e.label = "ho\nme".into(),
        |e| e.address = Address::default(),
        |e| e.address.recipient = "Jan\0".into(),
        |e| e.address.city = "\u{202e}awazsraW".into(),
        |e| e.address.line2 = "\u{feff}".into(),
        |e| e.address.country = "pl".into(),
        |e| e.address.line1 = "   ".into(),
        |e| e.address.postal_code = " ".into(),
    ];
    for (i, spoil) in cases.into_iter().enumerate() {
        let mut bad = entry("new", true);
        spoil(&mut bad);
        let added = k.delivery.add_address(me.clone(), bad.clone()).await.unwrap_err();
        let updated = k
            .delivery
            .update_address(me.clone(), saved.id.clone(), bad)
            .await
            .unwrap_err();
        assert_eq!(
            (added.status, updated.status),
            (Status::Invalid, Status::Invalid),
            "case {i}"
        );
    }
    let nobody = k.delivery.add_address(Identity::none(), entry("x", false)).await;
    assert_eq!(nobody.unwrap_err().status, Status::Invalid);
    assert_eq!(k.delivery.my_addresses(me).await.unwrap(), [saved]);
}

/// The routes as the gateway drives them: a body with no `entry`, or one short of a field, is refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_body_without_its_wrapper_or_a_field_changes_nothing() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let me = user();
    let saved = add(&k, &me, "home", false).await;
    let whole = serde_json::to_value(entry("new", false)).unwrap();
    let mut short = whole.clone();
    short["address"].as_object_mut().unwrap().remove("phone");
    let bodies = [
        serde_json::json!({}),
        whole.clone(),
        serde_json::json!({ "entry": null }),
        serde_json::json!({ "entry": {} }),
        serde_json::json!({ "entry": short }),
    ];
    let path = [("id".to_string(), saved.id.clone())].into();
    for op in shippingapi::delivery_rpc::operations(k.delivery.clone()) {
        if !["shipping.addAddress", "shipping.updateAddress"].contains(&op.operation.method.as_str()) {
            continue;
        }
        let call = |body: serde_json::Value| {
            let (op, path, me) = (op.clone(), &path, me.clone());
            async move {
                let wire = (op.binding.decode)(Some(body.to_string().as_bytes()), path)?;
                let answer = (op.local.invoke)(me, wire).await?;
                (op.binding.encode)(&answer).map(drop)
            }
        };
        for body in &bodies {
            let e = call(body.clone()).await.unwrap_err();
            assert_eq!(e.status, Status::Invalid, "{} {body}", op.operation.method);
        }
        assert_eq!(
            k.delivery.my_addresses(me.clone()).await.unwrap(),
            std::slice::from_ref(&saved)
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_purge_empties_the_book_and_no_later_save_fills_it() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let (gone, kept) = (user(), user());
    let saved = add(&k, &gone, "home", false).await;
    add(&k, &kept, "home", false).await;

    let mut purge = pool.begin().await.unwrap();
    projection::plant_purged_user(&mut purge, &uid(&gone)).await.unwrap();
    let (delivery, who) = (k.delivery.clone(), gone.clone());
    let racer = tokio::spawn(async move { delivery.add_address(who, entry("late", true)).await });
    wait_parked(&pool, &gone, 1, || racer.is_finished()).await;
    purge.commit().await.unwrap();
    assert_eq!(racer.await.unwrap().unwrap_err().status, Status::NotFound);

    assert!(labels(&k, &gone).await.is_empty(), "hidden before the sweep");
    let update = k
        .delivery
        .update_address(gone.clone(), saved.id.clone(), entry("x", true))
        .await;
    assert_eq!(update.unwrap_err().status, Status::NotFound);
    let delete = k.delivery.delete_address(gone.clone(), saved.id).await;
    assert_eq!(delete.unwrap_err().status, Status::NotFound);
    assert_eq!(rows(&pool, &gone).await, 1);

    fire(&k.svc, &pool, projection::PURGE_SCHEDULE_NAME).await;
    assert_eq!(rows(&pool, &gone).await, 0);
    assert_eq!(labels(&k, &kept).await, ["home"]);
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_keeps_its_address_when_the_book_changes() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let me = user();
    let saved = add(&k, &me, "home", false).await;
    let id = order(&k, &me);
    k.delivery
        .set_address(me.clone(), id.clone(), saved.address.clone(), None, None, None, None)
        .await
        .unwrap();

    k.delivery
        .update_address(me.clone(), saved.id.clone(), entry("moved", false))
        .await
        .unwrap();
    assert_eq!(
        k.shipments.address_for(id.clone()).await.unwrap(),
        Some(to(saved.address.clone()))
    );
    k.delivery.delete_address(me, saved.id).await.unwrap();
    assert_eq!(
        k.shipments.address_for(id.clone()).await.unwrap(),
        Some(to(saved.address))
    );
    cleanup(&pool, &id).await;
}
