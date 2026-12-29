use opsapi::{AuthReq, RetryMode};

use crate::*;

#[test]
fn the_status_of_the_provider_is_a_replayed_read_anybody_may_make() {
    let ops = providers_rpc::describe().ops;
    let shown: Vec<_> = ops
        .iter()
        .map(|op| (op.method.as_str(), op.verb.as_str(), op.path.as_str(), op.auth))
        .collect();
    let path = "/payments/provider";
    assert_eq!(shown, [("payments.providerStatus", "GET", path, AuthReq::None)]);
    let wire = providers_rpc::wire_ops();
    let modes: Vec<_> = wire.iter().map(|op| (op.method, op.retry_mode)).collect();
    assert_eq!(modes, [("payments.providerStatus", RetryMode::OnceAfterReconnect)]);
}

#[test]
fn a_saving_is_the_callers_own_and_its_start_is_never_replayed() {
    let ops = methods_rpc::describe().ops;
    let shown: Vec<_> = ops
        .iter()
        .map(|op| (op.method.as_str(), op.path.as_str(), op.auth))
        .collect();
    let expected = [
        ("payments.myMethods", "/payments/methods", AuthReq::User),
        ("payments.removeMethod", "/payments/methods/{id}", AuthReq::User),
        ("payments.saving", "/payments/savings/{id}", AuthReq::User),
        ("payments.savingConsent", "/payments/consents/{language}", AuthReq::None),
        ("payments.startSaving", "/payments/savings", AuthReq::User),
    ];
    assert_eq!(shown.len(), expected.len(), "{shown:?}");
    for op in expected {
        assert!(shown.contains(&op), "{op:?} is not in {shown:?}");
    }
    for op in methods_rpc::wire_ops() {
        let replayed = op.retry_mode == RetryMode::OnceAfterReconnect;
        assert_eq!(replayed, op.method != "payments.startSaving", "{}", op.method);
    }
}

#[test]
fn another_module_asks_for_a_method_without_a_route() {
    assert!(saved_methods_rpc::describe().ops.is_empty());
    let wire = saved_methods_rpc::wire_ops();
    let modes: Vec<_> = wire.iter().map(|op| (op.method, op.retry_mode)).collect();
    assert_eq!(modes, [("payments.savedMethod", RetryMode::OnceAfterReconnect)]);
}

/// An answer of a later process with more in it, and one of an open saving, which has no method.
#[test]
fn a_saving_is_read_with_and_without_its_method() {
    let open: Saving = serde_json::from_str(r#"{"id": "s", "state": "open", "more": 1}"#).unwrap();
    assert_eq!((open.state, open.method.as_ref()), (SavingState::Open, None));
    assert_eq!(serde_json::to_string(&open).unwrap(), r#"{"id":"s","state":"open"}"#);
}

/// No route leads to a charge, and every call may be repeated: the key makes it safe.
#[test]
fn a_charge_has_no_route_and_can_be_asked_for_again() {
    assert!(charges_rpc::route_bindings().is_empty());
    let mut modes: Vec<_> = charges_rpc::wire_ops()
        .iter()
        .map(|op| (op.method, op.retry_mode))
        .collect();
    modes.sort_by_key(|(method, _)| *method);
    let again = RetryMode::OnceAfterReconnect;
    assert_eq!(
        modes,
        [
            ("payments.cancelCharge", again),
            ("payments.charge", again),
            ("payments.chargeByKey", again),
            ("payments.refundCharge", again)
        ]
    );
}

#[test]
fn a_charge_is_read_by_the_words_of_its_states() {
    let charge = r#"{"id":"c","state":"needs_customer","method_id":"m","amount":1299,"currency":"PLN","provider":"fake","paid_late":false}"#;
    let read: Charge = serde_json::from_str(charge).unwrap();
    assert_eq!(
        (read.state, read.payment_ref.as_ref()),
        (ChargeState::NeedsCustomer, None)
    );
    assert_eq!(serde_json::to_string(&read).unwrap(), charge);
    assert_eq!((read.returned, &read.refunds, &read.disputes), (None, &None, &None));
    let gone = serde_json::to_string(&ChargeAnswer::NoSuchMethod).unwrap();
    assert_eq!(gone, r#""no_such_method""#);
    let asked = serde_json::to_string(&CancelAnswer::Asked(read)).unwrap();
    assert_eq!(asked, format!(r#"{{"asked":{charge}}}"#));
}

/// No route leads to a payment page, and every call may be repeated: the key makes it safe.
#[test]
fn a_page_has_no_route_and_can_be_asked_for_again() {
    assert!(pages_rpc::route_bindings().is_empty());
    let wire = pages_rpc::wire_ops();
    let mut methods: Vec<_> = wire.iter().map(|op| op.method).collect();
    methods.sort();
    assert_eq!(
        methods,
        ["payments.closePage", "payments.openPage", "payments.pageByKey"]
    );
    assert!(wire.iter().all(|op| op.retry_mode == RetryMode::OnceAfterReconnect));
}

#[test]
fn a_page_is_read_with_words_this_process_does_not_know() {
    let page = r#"{"id":"p","state":"held","amount":5000,"currency":"PLN","provider":"fake"}"#;
    let read: Page = serde_json::from_str(page).unwrap();
    assert_eq!(
        (read.state, read.url.as_ref(), read.closing),
        (PageState::Other, None, false)
    );
    let not_offered = serde_json::to_string(&PageAnswer::NotOffered).unwrap();
    assert_eq!(not_offered, r#""not_offered""#);
}

#[test]
fn a_request_for_a_page_is_printed_without_the_email() {
    let request = NewPage {
        caller: "giftcards".into(),
        key: "k-1".into(),
        user_id: "u-1".into(),
        amount: 5000,
        currency: "PLN".into(),
        title: "Gift card".into(),
        email: "ann@mail.example".into(),
        language: "pl".into(),
        return_url: "https://shop.test/".into(),
    };
    let printed = format!("{request:?}");
    assert!(printed.contains("k-1") && !printed.contains("ann"), "{printed}");
}

/// No route leads to a schedule, and every call may be repeated: each says what is to be, not by how much it changes.
#[test]
fn a_schedule_has_no_route_and_can_be_asked_for_again() {
    assert!(schedules_rpc::route_bindings().is_empty());
    let wire = schedules_rpc::wire_ops();
    let mut methods: Vec<_> = wire.iter().map(|op| op.method).collect();
    methods.sort();
    assert_eq!(
        methods,
        [
            "payments.moveSchedule",
            "payments.schedule",
            "payments.setScheduleInterval",
            "payments.setScheduleMethod",
            "payments.setScheduleState",
            "payments.startSchedule",
        ]
    );
    assert!(wire.iter().all(|op| op.retry_mode == RetryMode::OnceAfterReconnect));
}

/// No route leads to a payout. Those that only read can be asked again; making a pretended one is never repeated by itself, as the
/// repeat would say that nothing was made.
#[test]
fn a_payout_has_no_route_and_can_be_asked_for_again() {
    assert!(payouts_rpc::route_bindings().is_empty());
    let mut modes: Vec<_> = payouts_rpc::wire_ops()
        .iter()
        .map(|op| (op.method, op.retry_mode))
        .collect();
    modes.sort_by_key(|(method, _)| *method);
    let again = RetryMode::OnceAfterReconnect;
    assert_eq!(
        modes,
        [
            ("payments.payout", again),
            ("payments.payoutLines", again),
            ("payments.payoutLooks", again),
            ("payments.pretend", RetryMode::Never)
        ]
    );
}

/// Words of a later process, and a line with nothing but what every line has.
#[test]
fn a_payout_and_its_lines_are_read_with_words_this_process_does_not_know() {
    let payout = r#"{"id":"p","provider":"fake","reference":"po","currency":"PLN","net":-5,"arrives_on":"2027-01-31","state":"held","reason":"later"}"#;
    let read: Payout = serde_json::from_str(payout).unwrap();
    assert_eq!(
        (read.state, read.reason, read.detail, read.closed_at),
        (PayoutState::Other, Some(PayoutReason::Other), None, None)
    );
    let line = r#"{"reference":"l","kind":"later","provider_kind":"w","amount":-5,"fee":0,"net":-5,"made_at":"2027-01-31T00:00:00Z"}"#;
    let answer = format!(r#"{{"lines":{{"lines":[{line}],"next":null}}}}"#);
    let PayoutLinesAnswer::Lines(page) = serde_json::from_str(&answer).unwrap() else {
        panic!("{answer}")
    };
    assert_eq!((page.lines[0].kind, page.next), (PayoutLineKind::Other, None));
    let look = r#"{"provider":"stripe","failed":{"at":"2027-01-31T00:00:00Z","trouble":"later"}}"#;
    let look: PayoutLook = serde_json::from_str(look).unwrap();
    assert_eq!(look.failed.unwrap().trouble, PayoutTrouble::Other);
    assert_eq!((look.ended_at, look.lines_failed), (None, None));
    let not_closed = serde_json::to_string(&PayoutLinesAnswer::NotClosed).unwrap();
    assert_eq!(not_closed, r#""not_closed""#);
}

/// An older process does not tell how many schedules use a method, which is not the same as none.
#[test]
fn a_method_is_read_with_and_without_its_schedules() {
    let old = r#"{"id":"m","brand":"visa","last_four":"4242","expiry_month":2,"expiry_year":2090,"state":"active"}"#;
    let read: PaymentMethod = serde_json::from_str(old).unwrap();
    assert_eq!(read.schedules, None);
    assert_eq!(serde_json::to_string(&read).unwrap(), old);
    let none = PaymentMethod {
        schedules: Some(0),
        ..read
    };
    assert_eq!(serde_json::to_value(none).unwrap()["schedules"], 0);
}
