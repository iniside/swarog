use opsapi::Identity;
use paymentsapi::Methods;
use testdb::test_pool;

use super::*;
use crate::savings::tests::support::{world, World};
use crate::secrets::Saved;

async fn of(w: &World) -> Vec<OpenRemoval> {
    let ours =
        "SELECT id FROM payments.methods WHERE user_id = $1 UNION SELECT id FROM payments.customers WHERE user_id = $1";
    let ours: Vec<String> = sqlx::query_scalar(ours).bind(&w.user).fetch_all(&w.pool).await.unwrap();
    let mut all = open(&w.pool, 10_000).await.unwrap();
    all.retain(|r| ours.contains(&r.id));
    all
}

/// The provider's account is closed: its method and then its customer are given up, and the account can be replaced.
#[tokio::test]
async fn a_removal_nobody_can_make_is_given_up_and_blocks_nothing_more() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    let method = w.save().await;
    w.provider_is_away(true);
    let who = Identity::user(w.user.as_str());
    w.savings.remove_method(who, method.clone()).await.unwrap();
    w.remove().await;
    assert!(matches!(w.save_key("b", Some(1)).await, Saved::StillOpen(_)));
    w.delete_person().await;

    let open = of(&w).await;
    let shown: Vec<_> = open
        .iter()
        .map(|r| (r.kind.as_str(), r.tries, r.held_up.is_some()))
        .collect();
    assert_eq!(shown, [("method", 1, false), ("customer", 0, true)]);
    let customer = open[1].id.clone();
    let held = give_up(&pool, &customer, "ann", "closed").await.unwrap();
    assert_eq!(held, GivenUp::HeldUp("the removal of its method".into()));
    assert_eq!(w.customer().await, "removing");

    for (id, reference) in [(&method, &open[0].reference), (&customer, &open[1].reference)] {
        assert!(reference.is_some());
        let GivenUp::Done(_, kept) = give_up(&pool, id, "ann", "closed").await.unwrap() else {
            panic!("{id} is open")
        };
        assert_eq!(kept, *reference);
        assert_eq!(give_up(&pool, id, "bob", "again").await.unwrap(), GivenUp::NotOpen);
        let record: (String, String, Option<String>) =
            sqlx::query_as("SELECT given_up_by, reason, reference FROM payments.given_up_removals WHERE id = $1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(record, ("ann".into(), "closed".into(), reference.clone()));
    }
    assert_eq!(
        (w.methods().await[0].0.as_str(), w.customer().await.as_str()),
        ("removed", "removed")
    );
    assert!(of(&w).await.is_empty());
    let asked = w.provider.removals.lock().unwrap().len();
    w.remove().await;
    assert_eq!(w.provider.removals.lock().unwrap().len(), asked, "nobody asks any more");
    assert_eq!(w.save_key("b", Some(1)).await, Saved::Done);
}

/// A start that never had an answer may have left a customer: it is listed by its saving, holds the known customer up and
/// is given up.
#[tokio::test]
async fn a_customer_that_may_be_lost_is_given_up_too() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    let method = w.save().await;
    let lost: String = sqlx::query_scalar(
        "INSERT INTO payments.savings (user_id, customer_id, provider, account, mode, return_url, language, state, settled_at) \
         SELECT user_id, id, provider, account, mode, 'https://shop.test', 'en', 'ended', now() \
           FROM payments.customers WHERE user_id = $1 RETURNING id",
    )
    .bind(&w.user)
    .fetch_one(&pool)
    .await
    .unwrap();
    let ours = async || {
        let mut all = open(&pool, 10_000).await.unwrap();
        all.retain(|r| r.id == lost);
        all.into_iter().map(|r| (r.kind, r.reference)).collect::<Vec<_>>()
    };
    assert_eq!(ours().await, [("lost_customer".to_owned(), Some(lost.clone()))]);
    sqlx::query("UPDATE payments.methods SET state = 'removed' WHERE id = $1")
        .bind(&method)
        .execute(&pool)
        .await
        .unwrap();
    let held: Option<String> =
        sqlx::query_scalar("SELECT payments.customer_held_up(c) FROM payments.customers c WHERE user_id = $1")
            .bind(&w.user)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(held.as_deref(), Some("the search for a customer nobody answered about"));
    let gone = give_up(&pool, &lost, "ann", "closed").await.unwrap();
    assert_eq!(gone, GivenUp::Done("lost_customer".into(), Some(lost.clone())));
    assert!(ours().await.is_empty());
    assert_eq!(give_up(&pool, &lost, "ann", "closed").await.unwrap(), GivenUp::NotOpen);
}
