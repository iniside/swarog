use opsapi::{Identity, Status};
use paymentsapi::{Methods, SavingState};
use serde_json::Value;
use testdb::test_pool;

use super::*;
use crate::border::WebhookFact;
use crate::savings::tests::support::{world, Fate, World};
use crate::savings::tests::{events, take, take_again};

async fn removed_by(w: &World, user: &str, method: &str) -> Result<(), Error> {
    w.savings.remove_method(Identity::user(user), method.to_owned()).await
}

async fn held(w: &World, method: &str) -> Option<HeldMethod> {
    let lookup = Lookup { pool: w.pool.clone() };
    lookup.saved_method(method.to_owned()).await.unwrap()
}

/// What was told of the person's methods after they were saved.
async fn told(w: &World) -> Vec<Value> {
    let told = events(w).await.into_iter().map(|e| e["change"].clone());
    told.filter(|change| change != "saved").collect()
}

async fn listed(w: &World) -> Vec<(String, MethodState)> {
    let methods = w.savings.my_methods(Identity::user(w.user.as_str())).await.unwrap();
    methods.methods.into_iter().map(|m| (m.id, m.state)).collect()
}

#[tokio::test]
async fn only_the_owner_sees_and_removes_a_method_and_it_is_told_once() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    let method = w.save().await;
    assert_eq!(listed(&w).await, [(method.clone(), MethodState::Active)]);
    let stranger = w.savings.my_methods(Identity::user("somebody")).await.unwrap();
    assert!(stranger.methods.is_empty());
    for (user, id) in [("somebody", method.as_str()), (&w.user, "not-an-id")] {
        assert_eq!(removed_by(&w, user, id).await.unwrap_err().status, Status::NotFound);
    }
    let expected = HeldMethod {
        id: method.clone(),
        user_id: w.user.clone(),
        provider: w.name.to_owned(),
        state: HeldMethodState::Active,
        brand: Some("pretended".into()),
        last_four: Some("0001".into()),
    };
    assert_eq!(held(&w, &method).await, Some(expected.clone()));
    assert_eq!(told(&w).await, Vec::<Value>::new());

    let both = tokio::join!(removed_by(&w, &w.user, &method), removed_by(&w, &w.user, &method));
    both.0.unwrap();
    both.1.unwrap();
    removed_by(&w, &w.user, &method).await.unwrap();
    assert_eq!(told(&w).await, ["removed"]);
    assert_eq!(listed(&w).await, []);
    let state = HeldMethodState::Removed;
    assert_eq!(held(&w, &method).await, Some(HeldMethod { state, ..expected }));
    assert_eq!(held(&w, "00000000-0000-4000-8000-000000000001").await, None);
}

/// A card is good to the last day of its month and is told of once after it; it can still be removed.
#[tokio::test]
async fn a_card_whose_month_has_passed_is_told_of_once() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    let method = w.save().await;
    let expires = async |months: i32| {
        sqlx::query(
            "UPDATE payments.methods SET expiry_year = extract(year FROM day), expiry_month = extract(month FROM day) \
               FROM (SELECT (now() AT TIME ZONE 'UTC') - make_interval(months => $2) AS day) d WHERE id = $1",
        )
        .bind(&method)
        .bind(months)
        .execute(&w.pool)
        .await
        .unwrap();
        w.savings.tidy().await.unwrap();
    };
    expires(0).await;
    assert_eq!(told(&w).await, Vec::<Value>::new());
    for _ in 0..2 {
        expires(1).await;
        assert_eq!(told(&w).await, ["expired"]);
    }
    assert_eq!(listed(&w).await, [(method.clone(), MethodState::Expired)]);
    assert_eq!(held(&w, &method).await.unwrap().state, HeldMethodState::Expired);
    removed_by(&w, &w.user, &method).await.unwrap();
    w.savings.tidy().await.unwrap();
    assert_eq!(told(&w).await, ["expired", "removed"]);
}

/// Removed by somebody at the provider; and the webhook of our own removal, which tells nothing new.
#[tokio::test]
async fn a_method_removed_at_the_provider_is_out_of_use_and_told_once() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    for by_person in [false, true] {
        let method = w.save().await;
        let method_ref: String = sqlx::query_scalar("SELECT method_ref FROM payments.methods WHERE id = $1")
            .bind(&method)
            .fetch_one(&pool)
            .await
            .unwrap();
        let before = told(&w).await.len();
        if by_person {
            removed_by(&w, &w.user, &method).await.unwrap();
        }
        for _ in 0..2 {
            let fact = WebhookFact::MethodRemoved {
                method_ref: method_ref.clone(),
            };
            assert_eq!(take(&w, "a", fact).await, Taken::Done);
            assert_eq!(held(&w, &method).await.unwrap().state, HeldMethodState::Removed);
        }
        assert_eq!(told(&w).await.len(), before + 1, "{by_person}");
    }
    assert!(w.methods().await.iter().all(|(state, _)| state == "removed"));
}

/// Somebody deleted the customer at the provider: the next saving makes a new one, and the cards that went along are out
/// of use.
#[tokio::test]
async fn a_customer_deleted_at_the_provider_does_not_stop_a_new_saving() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    let old = w.save().await;
    sqlx::query("SELECT payments.fake_remove_customer(customer_ref) FROM payments.customers WHERE user_id = $1")
        .bind(&w.user)
        .execute(&pool)
        .await
        .unwrap();
    let new = w.save().await;
    assert_eq!(listed(&w).await, [(new, MethodState::Active)]);
    assert_eq!(held(&w, &old).await.unwrap().state, HeldMethodState::Removed);
    assert_eq!(told(&w).await, ["removed"]);
    assert_eq!(w.founders().len(), 2);
}

/// Ended ones are deleted 90 days after their end, one that is open never, and the card stays.
#[tokio::test]
async fn old_savings_are_deleted_and_what_they_brought_stays() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    let method = w.save().await;
    let open = w.start().await.unwrap();
    let settled = async |days: i32| {
        sqlx::query("UPDATE payments.savings SET settled_at = now() - make_interval(days => $2) WHERE user_id = $1 AND state = 'saved'")
            .bind(&w.user)
            .bind(days)
            .execute(&w.pool)
            .await
            .unwrap();
        w.savings.tidy().await.unwrap();
    };
    settled(89).await;
    assert_eq!(w.states().await, ["saved", "open"]);
    settled(91).await;
    assert_eq!(w.states().await, ["open"]);
    assert_eq!(listed(&w).await, [(method, MethodState::Active)]);
    assert_eq!(w.read(&open.saving_id).await.unwrap().state, SavingState::Open);
}

async fn refs(w: &World, method: &str) -> (String, String) {
    sqlx::query_as("SELECT method_ref, customer_ref FROM payments.methods WHERE id = $1")
        .bind(method)
        .fetch_one(&w.pool)
        .await
        .unwrap()
}

/// Told by a webhook, and again: the cards that went along are out of use and the next saving makes a new customer. One of
/// a deleted account ends by its removal, and one a start may still bring waits.
#[tokio::test]
async fn a_customer_deleted_at_the_provider_takes_its_methods_out_of_use() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    let old = w.save().await;
    let (_, customer_ref) = refs(&w, &old).await;
    let deleted = |customer_ref: &str| WebhookFact::CustomerRemoved {
        customer_ref: customer_ref.to_owned(),
    };
    assert_eq!(
        take(&w, "b", deleted(&customer_ref)).await,
        Taken::Done,
        "another account"
    );
    assert_eq!(held(&w, &old).await.unwrap().state, HeldMethodState::Active);
    for _ in 0..2 {
        assert_eq!(take(&w, "a", deleted(&customer_ref)).await, Taken::Done);
        assert_eq!(held(&w, &old).await.unwrap().state, HeldMethodState::Removed);
    }
    assert_eq!(told(&w).await, ["removed"]);

    w.provider.fates.lock().unwrap().push_back(Fate::AnswerLost);
    w.start().await.unwrap_err();
    assert!(matches!(take(&w, "a", deleted("ours?")).await, Taken::NotYet(_)));
    let new = w.save().await;
    assert_eq!(w.founders().len(), 2);
    let (_, customer_ref) = refs(&w, &new).await;
    w.delete_person().await;
    assert_eq!(take(&w, "a", deleted(&customer_ref)).await, Taken::Done);
    assert_eq!(w.customer().await, "removing");
    assert!(w.methods().await.iter().all(|(state, _)| state == "removed"));
}

/// The bank renewed the card: it is the same method with a new label, in use again when it had run out. An older event
/// changes nothing, and a card out of use gets no label.
#[tokio::test]
async fn a_renewed_card_is_shown_as_it_is_now_and_can_be_used_again() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    let method = w.save().await;
    let (method_ref, _) = refs(&w, &method).await;
    let card = |last_four: &str, expiry_year| WebhookFact::MethodUpdated {
        method_ref: method_ref.clone(),
        card: CardLabel {
            brand: "visa".into(),
            last_four: last_four.into(),
            expiry_month: 2,
            expiry_year,
        },
    };
    let shown = async || {
        let methods = w
            .savings
            .my_methods(Identity::user(w.user.as_str()))
            .await
            .unwrap()
            .methods;
        let m = methods.into_iter().next().unwrap();
        (m.last_four, m.expiry_year, m.state)
    };
    let runs_out = async || {
        let past = "UPDATE payments.methods SET expiry_month = 1, expiry_year = 2020 WHERE id = $1";
        sqlx::query(past).bind(&method).execute(&pool).await.unwrap();
        w.savings.tidy().await.unwrap();
    };
    assert_eq!(take(&w, "a", card("0000", 2080)).await, Taken::Done);
    assert_eq!(shown().await, ("0000".into(), 2080, MethodState::Active));
    assert!(told(&w).await.is_empty(), "renewed before it ran out");
    runs_out().await;
    assert_eq!(take(&w, "a", card("1111", 2021)).await, Taken::Done);
    assert_eq!(shown().await, ("1111".into(), 2021, MethodState::Expired));
    assert_eq!(take(&w, "b", card("2222", 2090)).await, Taken::Done, "another account");
    assert_eq!(take(&w, "a", card("3333", 2091)).await, Taken::Done);
    assert_eq!(take(&w, "a", card("4444", 2090)).await, Taken::Done, "an older event");
    assert_eq!(shown().await, ("3333".into(), 2091, MethodState::Active));
    assert_eq!(held(&w, &method).await.unwrap().state, HeldMethodState::Active);
    assert_eq!(told(&w).await, ["expired", "renewed"]);
    runs_out().await;
    assert_eq!(told(&w).await, ["expired", "renewed", "expired"]);

    w.delete_person().await;
    assert_eq!(take(&w, "a", card("5555", 2092)).await, Taken::Done);
    assert_eq!(w.methods().await, [("removing".into(), None)]);
}

/// A saving that is not over can still bring the card, but then with its label of that time.
#[tokio::test]
async fn the_label_of_an_unknown_card_waits_only_for_a_minute() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    w.start().await.unwrap();
    let label = WebhookFact::MethodUpdated {
        method_ref: "unknown".into(),
        card: CardLabel {
            brand: "visa".into(),
            last_four: "4242".into(),
            expiry_month: 2,
            expiry_year: 2090,
        },
    };
    assert!(matches!(take_again(&w, "a", label.clone(), 6).await, Taken::NotYet(_)));
    assert_eq!(take_again(&w, "a", label, 7).await, Taken::Done);
}
