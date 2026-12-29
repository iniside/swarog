use bus::HistoryPolicy;
use serde_json::json;

use crate::{
    golden_samples, ChargeChanged, ChargeReversed, MethodChange, MethodChanged, PayoutChanged, PayoutState, PeriodDue,
    ReversalKind, ReversalState, ScheduleChange, ScheduleChanged, CHARGE_CHANGED, CHARGE_REVERSED, METHOD_CHANGED,
    PAYOUT_CHANGED, PERIOD_DUE, SCHEDULE_CHANGED,
};

#[test]
fn a_changed_method_is_told_in_ids_and_words_only() {
    let contract = *METHOD_CHANGED.contract();
    assert_eq!((contract.topic, contract.version), ("payments.method_changed", 1));
    assert_eq!(contract.history, HistoryPolicy::MinRetention { days: 30 });
    let [_, _, (topic, 1, sample), ..] = &golden_samples()[..] else {
        panic!("one sample per topic")
    };
    assert_eq!(*topic, contract.topic);
    let wire = json!({"method_id": "method-1", "user_id": "user-1", "change": "saved", "provider": "fake"});
    assert_eq!(*sample, wire);
    for change in ["saved", "removed", "expired", "renewed"] {
        let mut told = wire.clone();
        told["change"] = json!(change);
        let read: MethodChanged = serde_json::from_value(told.clone()).unwrap();
        assert_ne!(read.change, MethodChange::Other);
        assert_eq!(serde_json::to_value(read).unwrap(), told);
    }
}

#[test]
fn a_change_of_a_later_version_is_read() {
    let told = json!({"method_id": "m", "user_id": "u", "change": "of a later version", "provider": "fake"});
    let read: MethodChanged = serde_json::from_value(told).unwrap();
    assert_eq!((read.change, read.method_id.as_str()), (MethodChange::Other, "m"));
}

#[test]
fn a_changed_charge_names_its_caller_and_every_change_has_a_word() {
    let contract = *CHARGE_CHANGED.contract();
    assert_eq!((contract.topic, contract.version), ("payments.charge_changed", 1));
    assert_eq!(contract.history, HistoryPolicy::MinRetention { days: 30 });
    let (topic, _, sample) = &golden_samples()[0];
    assert_eq!(*topic, contract.topic);
    let wire = json!({
        "charge_id": "charge-1", "caller": "store", "key": "order-1", "user_id": "user-1", "change": "succeeded",
        "provider": "fake", "amount": 1299, "currency": "PLN",
    });
    assert_eq!(*sample, wire);
    for change in [
        "succeeded",
        "declined",
        "needs_customer",
        "cancelled",
        "not_made",
        "succeeded_late",
    ] {
        let mut told = wire.clone();
        told["change"] = json!(change);
        let read: ChargeChanged = serde_json::from_value(told.clone()).unwrap();
        assert_eq!(serde_json::to_value(read).unwrap(), told);
    }
}

#[test]
fn a_reversal_is_told_with_words_an_older_reader_takes_too() {
    let contract = *CHARGE_REVERSED.contract();
    assert_eq!((contract.topic, contract.version), ("payments.charge_reversed", 1));
    let (topic, _, sample) = &golden_samples()[1];
    assert_eq!(*topic, contract.topic);
    let wire = json!({
        "charge_id": "charge-1", "caller": "store", "key": "order-1", "user_id": "user-1", "kind": "refund",
        "state": "made", "refund_key": "refund-1", "reference": "re-1", "provider": "fake", "amount": 500,
        "currency": "PLN", "returned": 500,
    });
    assert_eq!(*sample, wire);
    let read = |kind: &str, state: &str| {
        let mut told = wire.clone();
        (told["kind"], told["state"]) = (json!(kind), json!(state));
        serde_json::from_value::<ChargeReversed>(told).unwrap()
    };
    for state in ["made", "failed", "opened", "won", "lost"] {
        let read = serde_json::to_value(read("dispute", state)).unwrap();
        assert_eq!((&read["kind"], &read["state"]), (&json!("dispute"), &json!(state)));
    }
    let later = read("of a later version", "too");
    assert_eq!((later.kind, later.state), (ReversalKind::Other, ReversalState::Other));
}

#[test]
fn a_period_names_the_caller_its_reference_and_its_day() {
    let contract = *PERIOD_DUE.contract();
    assert_eq!((contract.topic, contract.version), ("payments.period_due", 1));
    assert_eq!(contract.history, HistoryPolicy::MinRetention { days: 30 });
    let (topic, _, sample) = &golden_samples()[3];
    assert_eq!(*topic, contract.topic);
    let wire = json!({
        "schedule_id": "schedule-1", "caller": "subscriptions", "reference": "subscription-1", "user_id": "user-1",
        "method_id": "method-1", "period": 2, "day": "2027-01-31", "skipped": 0, "next_day": "2027-02-28",
        "zone": "Europe/Warsaw",
    });
    assert_eq!(*sample, wire);
    assert_eq!(serde_json::from_value::<PeriodDue>(wire).unwrap().period, 2);
}

#[test]
fn a_schedule_that_lost_its_method_is_told_with_a_word_an_older_reader_takes_too() {
    let contract = *SCHEDULE_CHANGED.contract();
    assert_eq!((contract.topic, contract.version), ("payments.schedule_changed", 1));
    let (topic, _, sample) = &golden_samples()[4];
    assert_eq!(*topic, contract.topic);
    for (word, change) in [
        ("method_removed", ScheduleChange::MethodRemoved),
        ("method_expired", ScheduleChange::MethodExpired),
        ("method_renewed", ScheduleChange::MethodRenewed),
        ("of a later version", ScheduleChange::Other),
    ] {
        let mut told = sample.clone();
        told["change"] = json!(word);
        assert_eq!(serde_json::from_value::<ScheduleChanged>(told).unwrap().change, change);
    }
}

#[test]
fn a_payout_is_told_with_its_state_and_no_sum() {
    let contract = *PAYOUT_CHANGED.contract();
    assert_eq!((contract.topic, contract.version), ("payments.payout_changed", 1));
    assert_eq!(contract.history, HistoryPolicy::MinRetention { days: 30 });
    let (topic, _, sample) = &golden_samples()[6];
    assert_eq!(*topic, contract.topic);
    let wire = json!({"payout_id": "payout-1", "provider": "fake", "state": "closed"});
    assert_eq!(*sample, wire);
    for (word, state) in [
        ("reading", PayoutState::Reading),
        ("closed", PayoutState::Closed),
        ("failed", PayoutState::Failed),
        ("of a later version", PayoutState::Other),
    ] {
        let mut told = wire.clone();
        told["state"] = json!(word);
        assert_eq!(serde_json::from_value::<PayoutChanged>(told).unwrap().state, state);
    }
}
