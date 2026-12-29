use opsapi::Identity;
use paymentsapi::Methods;
use testdb::test_pool;

use super::refused;
use crate::savings::tests::events;
use crate::savings::tests::support::{world, Fate, World};
use crate::secrets::Saved;

async fn remove_method(w: &World, method: String) {
    let who = Identity::user(w.user.as_str());
    w.savings.remove_method(who, method).await.unwrap();
}

/// How many cards the provider holds of the person's customers.
async fn cards_there(w: &World) -> i64 {
    let held =
        "SELECT count(*) FROM payments.fake_methods f JOIN payments.customers c ON c.customer_ref = f.customer_ref \
                 WHERE c.user_id = $1";
    let held = sqlx::query_scalar(held).bind(&w.user);
    held.fetch_one(&w.pool).await.unwrap()
}

async fn customer_there(w: &World) -> bool {
    let held =
        "SELECT EXISTS (SELECT 1 FROM payments.fake_customers f JOIN payments.customers c ON c.customer_ref = f.ref \
                 WHERE c.user_id = $1)";
    let held = sqlx::query_scalar(held).bind(&w.user);
    held.fetch_one(&w.pool).await.unwrap()
}

/// Away, a lost request, a refusal and a lost answer: each time the same is asked for again, until the provider agrees.
#[tokio::test]
async fn a_removal_is_asked_for_until_the_provider_has_made_it() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    let method = w.save().await;
    remove_method(&w, method).await;
    w.provider_is_away(true);
    w.remove().await;
    assert_eq!(w.methods().await[0].0, "removing");
    assert!(matches!(w.save_key("b", Some(1)).await, Saved::StillOpen(_)));
    w.provider_is_away(false);
    for (fate, left) in [(Fate::RequestLost, 1), (Fate::Refused, 1), (Fate::AnswerLost, 0)] {
        w.provider.fates.lock().unwrap().push_back(fate);
        w.remove().await;
        assert_eq!(
            (w.methods().await[0].0.as_str(), cards_there(&w).await),
            ("removing", left)
        );
    }
    let kept: (i32, bool) = sqlx::query_as(
        "SELECT t.tries, t.last_error LIKE '%on its way back%' AND t.next_try_at > now() + interval '7 minutes' \
           FROM payments.removal_tries t JOIN payments.methods m USING (id) WHERE m.user_id = $1",
    )
    .bind(&w.user)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(kept, (4, true));
    w.remove().await;
    assert_eq!(w.methods().await[0].0, "removed");
    let asked = w.provider.removals.lock().unwrap().clone();
    assert!(asked.len() == 4 && asked.iter().all(|r| *r == asked[0]), "{asked:?}");
    w.remove().await;
    assert_eq!(w.provider.removals.lock().unwrap().len(), 4);
    assert_eq!(w.customer().await, "kept", "the person still has an account");
    assert_eq!(w.save_key("b", Some(1)).await, Saved::Done);
}

/// The saving completes before the end of the account, or after it: the card goes first, the customer last, and the end
/// is told twice.
#[tokio::test]
async fn nothing_of_a_deleted_account_stays_at_the_provider() {
    let Some(pool) = test_pool().await else { return };
    for saved_first in [true, false] {
        let w = world(&pool).await;
        let started = w.start().await.unwrap();
        w.finish(&started, "saved").await;
        if saved_first {
            w.ask(1).await;
        }
        for _ in 0..2 {
            w.delete_person().await;
        }
        let state = if saved_first { "removing" } else { "open" };
        assert_eq!(w.customer().await, "removing");
        if !saved_first {
            w.remove().await;
            assert!(customer_there(&w).await, "a saving is open");
            w.ask(1).await;
        }
        assert_eq!(w.methods().await, [("removing".into(), None)], "{state}");
        assert!(matches!(w.save_key("b", Some(1)).await, Saved::StillOpen(_)));
        w.remove().await;
        assert_eq!((w.methods().await[0].0.as_str(), cards_there(&w).await), ("removed", 0));
        assert!(customer_there(&w).await, "one after the other");
        w.remove().await;
        assert_eq!(
            (w.customer().await.as_str(), customer_there(&w).await),
            ("removed", false)
        );
        w.delete_person().await;
        assert_eq!(w.customer().await, "removed");
        assert_eq!(w.states().await, Vec::<String>::new());
        let changes: Vec<_> = events(&w).await.into_iter().map(|e| e["change"].clone()).collect();
        let expected: &[&str] = if saved_first { &["saved", "removed"] } else { &[] };
        assert_eq!(changes, expected);
        let consents: i64 = sqlx::query_scalar("SELECT count(*) FROM payments.consents WHERE user_id = $1")
            .bind(&w.user)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(consents, 0);
        assert_eq!(w.save_key("b", Some(1)).await, Saved::Done);
    }
}

/// Nobody could tell in time what became of the saving: its card goes with the customer, however late the provider is back.
#[tokio::test]
async fn a_card_nobody_learned_of_goes_with_the_customer_of_a_deleted_account() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    let started = w.start().await.unwrap();
    w.finish(&started, "saved").await;
    w.delete_person().await;
    w.later(72).await;
    w.provider_is_away(true);
    w.ask(6).await;
    assert_eq!(w.states().await, ["not_known"]);
    w.remove().await;
    assert_eq!((w.customer().await.as_str(), cards_there(&w).await), ("removing", 1));
    w.provider_is_away(false);
    w.remove().await;
    assert_eq!((w.customer().await.as_str(), cards_there(&w).await), ("removed", 0));
    assert_eq!(w.states().await, Vec::<String>::new());
}

/// A removal can wait under an account that was replaced before it; the secrets of the account in use still change.
#[tokio::test]
async fn a_removal_under_a_replaced_account_waits_for_its_key_and_stops_no_rotation() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    let method = w.save().await;
    assert_eq!(
        w.save_key("b", Some(1)).await,
        Saved::Done,
        "a saved method is not open"
    );
    remove_method(&w, method).await;
    w.remove().await;
    assert_eq!(w.methods().await[0].0, "removing");
    assert!(
        w.provider.removals.lock().unwrap().is_empty(),
        "not under another account"
    );
    assert_eq!(w.save_key("b", Some(2)).await, Saved::Done);
    assert!(matches!(w.save_key("c", Some(3)).await, Saved::StillOpen(_)));
    assert_eq!(w.save_key("a", Some(3)).await, Saved::Done);
    w.remove().await;
    assert_eq!(w.methods().await[0].0, "removed");
}

/// The start that makes the customer never had an answer: what it may have made is looked for by the saving, an hour after
/// the start was given up and once more some hours after it was not found, and until then neither the account changes nor
/// the end of a deleted person is reached.
#[tokio::test]
async fn a_customer_a_lost_start_may_have_made_is_looked_for() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    w.provider.fates.lock().unwrap().push_back(Fate::AnswerLost);
    w.start().await.unwrap_err();
    w.later(23).await;
    w.savings.ask_due().await.unwrap();
    assert_eq!(w.states().await, ["ended"]);
    w.delete_person().await;
    w.remove().await;
    assert!(w.provider.removals.lock().unwrap().is_empty(), "too early");
    assert_eq!(w.customer().await, "removing");
    assert!(matches!(w.save_key("b", Some(1)).await, Saved::StillOpen(_)));

    let saving: String = sqlx::query_scalar(
        "UPDATE payments.savings SET settled_at = now() - interval '61 minutes' WHERE user_id = $1 RETURNING id",
    )
    .bind(&w.user)
    .fetch_one(&pool)
    .await
    .unwrap();
    w.provider.fates.lock().unwrap().push_back(Fate::RequestLost);
    w.provider.fates.lock().unwrap().push_back(Fate::Refused);
    let due_now = async || {
        let due = sqlx::query("UPDATE payments.removal_tries SET next_try_at = now() WHERE id = $1");
        due.bind(&saving).execute(&pool).await.unwrap();
    };
    let tried = async || -> (f64, Option<String>) {
        let tried = "SELECT extract(epoch FROM next_try_at - now())::float8, last_error \
                       FROM payments.removal_tries WHERE id = $1";
        let tried = sqlx::query_as(tried).bind(&saving);
        tried.fetch_one(&pool).await.unwrap()
    };
    w.remove().await;
    assert!(!refused(&tried().await.1.unwrap()));
    due_now().await;
    w.remove().await;
    assert!(refused(&tried().await.1.unwrap()), "the operator is told once");
    due_now().await;
    w.remove().await;
    let (pause, error) = tried().await;
    assert!(pause > 5.0 * 3600.0 && error.is_none(), "{pause} {error:?}");
    w.remove().await;
    assert_eq!(w.provider.removals.lock().unwrap().len(), 3, "not yet");
    assert_eq!(w.customer().await, "removing", "the search can lag behind");
    due_now().await;
    w.remove().await;
    assert_eq!(*w.provider.removals.lock().unwrap(), vec![format!("lost/{saving}"); 4]);
    w.remove().await;
    assert_eq!((w.customer().await.as_str(), w.states().await.len()), ("removed", 0));
    assert_eq!(w.provider.removals.lock().unwrap().len(), 4);
    assert_eq!(w.save_key("b", Some(1)).await, Saved::Done);
}

/// The answer came after the end of the saving, so its customer is known and in use; and a start that surely did nothing
/// left none.
#[tokio::test]
async fn a_customer_that_is_known_is_never_taken_for_a_lost_one() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    w.provider.fates.lock().unwrap().push_back(Fate::Refused);
    w.start().await.unwrap_err();
    w.provider.fates.lock().unwrap().push_back(Fate::AnswerLost);
    w.start().await.unwrap_err();
    w.later(23).await;
    w.savings.ask_due().await.unwrap();
    assert_eq!(w.states().await, ["ended", "ended"]);
    let late =
        "SELECT payments.saving_opened(founding_saving, 'late', 'known') FROM payments.customers WHERE user_id = $1";
    let opened: bool = sqlx::query_scalar(late).bind(&w.user).fetch_one(&pool).await.unwrap();
    assert!(!opened, "nobody is sent to the page");
    sqlx::query("UPDATE payments.savings SET settled_at = now() - interval '2 hours' WHERE user_id = $1")
        .bind(&w.user)
        .execute(&pool)
        .await
        .unwrap();
    w.remove().await;
    assert!(w.provider.removals.lock().unwrap().is_empty());
    assert_eq!(w.save_key("b", Some(1)).await, Saved::Done);
}

/// A charge without an answer is looked up by the customer, so the customer stays until the charge has ended.
#[tokio::test]
async fn the_customer_of_a_deleted_account_stays_while_a_charge_is_open() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    let method = w.save().await;
    let charge: String =
        sqlx::query_scalar("SELECT payments.make_charge('t', $1, $1, $2, 100, 'PLN', 'SHOP', 1) #>> '{charge,id}'")
            .bind(&w.user)
            .bind(&method)
            .fetch_one(&pool)
            .await
            .unwrap();
    w.delete_person().await;
    for _ in 0..2 {
        w.remove().await;
    }
    assert_eq!(w.methods().await[0].0, "removed");
    assert_eq!(
        (w.customer().await.as_str(), customer_there(&w).await),
        ("removing", true)
    );
    sqlx::query("SELECT payments.end_charge($1, 'cancelled', NULL, false, NULL)")
        .bind(&charge)
        .execute(&pool)
        .await
        .unwrap();
    w.remove().await;
    assert_eq!(
        (w.customer().await.as_str(), customer_there(&w).await),
        ("removed", false)
    );
}
