use controlplane::{InvokeOutcome, Primitive};

use super::*;
use crate::test_support::{
    add, admin, balance, coded, movement, on_own_database, open, owned, panel, run, submit, word, wrong, zloty, ANN,
};

fn correction(card: &str, revision: u64, form: &str, direction: &str, value: &str) -> InvokeCall {
    let input = [(FIELD_DIRECTION, direction.to_owned()), zloty(value)];
    submit(CORRECT, Some(card), revision, form, &input)
}

fn is_ok(outcome: &InvokeOutcome) -> bool {
    matches!(outcome, InvokeOutcome::Ok { .. })
}

/// Of two answers one is made and the other says that the card changed.
fn one_wins(one: &InvokeOutcome, other: &InvokeOutcome) {
    let stale = |o: &InvokeOutcome| matches!(o, InvokeOutcome::Conflict { .. });
    assert!(
        is_ok(one) && stale(other) || is_ok(other) && stale(one),
        "{one:?} {other:?}"
    );
}

async fn revision(a: &GiftcardsAdmin, action: &str, card: &str) -> u64 {
    open(a, action, Some(card)).await.revision.unwrap()
}

#[tokio::test]
async fn of_two_operators_at_once_only_one_corrects_a_card() {
    on_own_database(async |pool| {
        let a = admin(&pool);
        let card = owned(&pool, "1", ANN, 5_000).await;
        let seen = revision(&a, CORRECT, &card).await;
        let (one, other) = tokio::join!(
            a.invoke(correction(&card, seen, "f1", TAKE, "30")),
            a.invoke(correction(&card, seen, "f2", TAKE, "30")),
        );
        one_wins(&one.unwrap(), &other.unwrap());
        assert_eq!(balance(&pool, &card).await, 2_000);

        // An order that took money meanwhile is a change too.
        let seen = revision(&a, CORRECT, &card).await;
        assert!(movement(&pool, &card, "order", -500, Some("an-order")).await);
        let late = a.invoke(correction(&card, seen, "f3", ADD, "1")).await.unwrap();
        assert!(matches!(late, InvokeOutcome::Conflict { .. }), "{late:?}");
        assert_eq!(balance(&pool, &card).await, 1_500);
    })
    .await;
}

#[tokio::test]
async fn a_correction_goes_to_zero_and_not_below_and_happens_once() {
    on_own_database(async |pool| {
        let a = admin(&pool);
        let card = owned(&pool, "1", ANN, 5_000).await;
        let seen = revision(&a, CORRECT, &card).await;
        let (field, why) = wrong(a.invoke(correction(&card, seen, "f1", TAKE, "50.01")).await.unwrap());
        assert_eq!(
            (field.as_str(), why.contains("50.00 PLN")),
            (FIELD_VALUE, true),
            "{why}"
        );
        assert_eq!(balance(&pool, &card).await, 5_000);

        let all = correction(&card, seen, "f1", TAKE, "50");
        assert!(is_ok(&a.invoke(all.clone()).await.unwrap()));
        let again = a.invoke(all).await.unwrap();
        assert!(matches!(again, InvokeOutcome::NoOp { .. }), "{again:?}");
        let other = a.invoke(correction(&card, seen, "f1", ADD, "50")).await.unwrap_err();
        assert_eq!(other.status, Status::Conflict);
        assert_eq!(balance(&pool, &card).await, 0);

        let Primitive::DataTable(ledger) = panel(&a, LEDGER, Some(&card), None).await.primitive else {
            panic!("a ledger");
        };
        let last: Vec<&str> = ledger.rows[0].cells[1..].iter().map(|c| c.value.as_str()).collect();
        assert_eq!(last, ["correction", "-50.00 PLN", "—", "a complaint", "ola"]);
    })
    .await;
}

#[tokio::test]
async fn a_block_is_made_by_one_operator_and_ends_with_the_card() {
    on_own_database(async |pool| {
        let a = admin(&pool);
        let (card, code) = coded(&pool, "1", 5_000).await;
        let set = async |action: &str, revision: u64| a.invoke(submit(action, Some(&card), revision, "", &[])).await;
        let (one, other) = tokio::join!(set(BLOCK, 0), set(BLOCK, 0));
        let (one, other) = (one.unwrap(), other.unwrap());
        assert!(is_ok(&one) != is_ok(&other), "{one:?} {other:?}");
        assert_eq!(word(add(&pool, ANN, &code).await), giftcardsapi::NO_SUCH_CODE);

        let blocked = revision(&a, UNBLOCK, &card).await;
        assert!(is_ok(&set(UNBLOCK, blocked).await.unwrap()));
        let stale = set(BLOCK, blocked).await.unwrap();
        assert!(matches!(stale, InvokeOutcome::Conflict { .. }), "{stale:?}");
        add(&pool, ANN, &code).await.unwrap();

        let Primitive::DataTable(changes) = panel(&a, CHANGES, Some(&card), None).await.primitive else {
            panic!("the changes");
        };
        let changes: Vec<&str> = changes.rows.iter().map(|r| r.cells[2].value.as_str()).collect();
        assert_eq!(changes, ["unblocked", "blocked"]);

        run(&pool, "SELECT giftcards.close_cards($1)", ANN).await;
        assert_eq!(set(BLOCK, blocked).await.unwrap_err().status, Status::Conflict);
        let gone = a.invoke(correction(&card, 0, "f1", ADD, "1")).await.unwrap_err();
        assert_eq!(gone.status, Status::Conflict);
        let Primitive::DataTable(state) = panel(&a, STATE, Some(&card), None).await.primitive else {
            panic!("the state");
        };
        assert_eq!(state.rows[0].actions, [""; 0]);
        for id in [HEADER, FACTS] {
            panel(&a, id, Some(&card), None).await;
        }
    })
    .await;
}
