use opsapi::{AuthReq, RetryMode};
use serde_json::json;

use crate::*;

#[test]
fn every_call_is_of_the_signed_in_caller_and_only_reads_are_replayed() {
    let ops = cards_rpc::describe().ops;
    let mut shown: Vec<_> = ops
        .iter()
        .map(|op| (op.method.as_str(), op.verb.as_str(), op.path.as_str(), op.auth))
        .collect();
    shown.sort_by_key(|op| op.0);
    let expected = [
        ("giftcards.addCard", "POST", "/giftcards/mine", AuthReq::User),
        (
            "giftcards.cardHistory",
            "POST",
            "/giftcards/{id}/history",
            AuthReq::User,
        ),
        ("giftcards.myCards", "GET", "/giftcards/mine", AuthReq::User),
    ];
    assert_eq!(shown, expected);
    for op in cards_rpc::wire_ops() {
        let want = match op.method {
            "giftcards.addCard" => RetryMode::Never,
            _ => RetryMode::OnceAfterReconnect,
        };
        assert_eq!(op.retry_mode, want, "{}", op.method);
    }
}

#[test]
fn switched_off_is_null_and_a_card_has_these_names() {
    assert_eq!(
        serde_json::to_value(MyCards::default()).unwrap(),
        json!({"cards": null})
    );
    let mine = MyCards {
        cards: Some(vec![Card {
            id: "1".into(),
            number: "1024".into(),
            currency: "PLN".into(),
            value: 15_000,
            balance: 7_000,
            held: 3_000,
            state: CardState::Active,
            since: "2027-01-01T00:00:00Z".into(),
        }]),
        money_on_cards: None,
    };
    let shown = json!({"cards": [{
        "id": "1",
        "number": "1024",
        "currency": "PLN",
        "value": 15000,
        "balance": 7000,
        "held": 3000,
        "state": "active",
        "since": "2027-01-01T00:00:00Z",
    }]});
    assert_eq!(serde_json::to_value(&mine).unwrap(), shown);
    assert_eq!(serde_json::from_value::<MyCards>(shown).unwrap(), mine);
}

/// Answers of a later process, with a state, a kind and fields this one does not know.
#[test]
fn a_card_and_a_movement_of_a_newer_process_are_still_read() {
    let newer = json!({
        "id": "1", "number": "1024", "currency": "PLN", "value": 5, "balance": 5, "held": 0, "state": "asleep",
        "since": "2027-01-01T00:00:00Z", "more": 1,
    });
    assert_eq!(serde_json::from_value::<Card>(newer).unwrap().state, CardState::Other);
    let newer = json!({"id": "1", "at": "2027-01-01T00:00:00Z", "kind": "birthday", "amount": 5, "more": 1});
    let read = serde_json::from_value::<Movement>(newer).unwrap();
    assert_eq!((read.kind, read.order_id), (MovementKind::Other, None));
}

/// No route leads to a hold, and every call may be repeated: the key makes it safe.
#[test]
fn a_hold_has_no_route_and_can_be_asked_for_again() {
    assert!(holds_rpc::route_bindings().is_empty());
    let mut modes: Vec<_> = holds_rpc::wire_ops()
        .iter()
        .map(|op| (op.method, op.retry_mode))
        .collect();
    modes.sort_by_key(|(method, _)| *method);
    let again = RetryMode::OnceAfterReconnect;
    let methods = [
        "giftcards.giveBack",
        "giftcards.hold",
        "giftcards.release",
        "giftcards.spend",
    ];
    assert_eq!(modes, methods.map(|method| (method, again)));
}

#[test]
fn the_answers_about_a_hold_have_these_words() {
    let held = |number: Option<&str>| HoldAnswer::Held {
        amount: 5,
        number: number.map(str::to_owned),
    };
    let told = serde_json::to_value(held(Some("GC-1"))).unwrap();
    assert_eq!(told, json!({"held": {"amount": 5, "number": "GC-1"}}));
    let older = serde_json::from_value::<HoldAnswer>(json!({"held": {"amount": 5}})).unwrap();
    assert_eq!(older, held(None));
    let refused = serde_json::to_value(HoldAnswer::NoSuchCard).unwrap();
    assert_eq!(refused, json!("no_such_card"));
    let left = serde_json::to_value(GiveBackAnswer::TooMuch { left: 0 }).unwrap();
    assert_eq!(left, json!({"too_much": {"left": 0}}));
}

/// A purchase of a later process is read, and none is logged with whom it is for.
#[test]
fn a_purchase_of_a_newer_process_is_read_and_its_recipient_is_not_logged() {
    let newer = json!({
        "id": "1", "state": "returned", "amount": 5000, "currency": "PLN", "recipient_email": "eva@mail.example",
        "recipient_name": "Eva", "message": "for Eva", "day": "2027-01-31", "created_at": "2027-01-01T00:00:00Z", "more": 1,
    });
    let read = serde_json::from_value::<Purchase>(newer).unwrap();
    assert_eq!((read.state, &read.url), (PurchaseState::Other, &None));
    let asked = NewPurchase {
        recipient_email: read.recipient_email.clone(),
        recipient_name: read.recipient_name.clone(),
        message: read.message.clone(),
        ..NewPurchase::default()
    };
    let logged = format!("{read:?} {asked:?}").to_lowercase();
    assert!(!logged.contains("eva"), "{logged}");
}
