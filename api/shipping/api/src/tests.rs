use std::collections::BTreeMap;

use opsapi::{ArgSource, AuthReq, RetryMode};
use serde_json::json;

use crate::*;

#[test]
fn method_names_are_distinct_and_counted() {
    let ops: Vec<_> = [shipments_rpc::wire_ops(), delivery_rpc::wire_ops()]
        .into_iter()
        .flatten()
        .collect();
    let names: std::collections::BTreeSet<_> = ops.iter().map(|o| o.method).collect();
    assert_eq!(names.len(), ops.len());
    assert_eq!(ops.len(), 14);
}

#[test]
fn every_method_but_adding_or_deleting_an_address_and_asking_for_a_return_is_retry_safe() {
    for op in [shipments_rpc::wire_ops(), delivery_rpc::wire_ops()]
        .into_iter()
        .flatten()
    {
        let expected = match op.method {
            "shipping.addAddress" | "shipping.deleteAddress" | "shipping.askReturn" => RetryMode::Never,
            _ => RetryMode::OnceAfterReconnect,
        };
        assert_eq!(op.retry_mode, expected, "{}", op.method);
    }
}

#[test]
fn shipments_is_wire_only() {
    assert!(shipments_rpc::describe().ops.is_empty());
}

#[test]
fn only_the_search_for_lockers_needs_no_user() {
    let ops: BTreeMap<String, (String, String)> = delivery_rpc::describe()
        .ops
        .into_iter()
        .map(|op| {
            let auth = match op.method.as_str() {
                "shipping.searchLockers" => AuthReq::None,
                _ => AuthReq::User,
            };
            assert_eq!(op.auth, auth, "{}", op.method);
            (op.method, (op.verb, op.path))
        })
        .collect();
    let expected: BTreeMap<String, (String, String)> = [
        ("shipping.setAddress", "PUT", "/shipping/orders/{id}/address"),
        ("shipping.getMyShipment", "GET", "/shipping/orders/{id}/shipment"),
        ("shipping.myShipments", "POST", "/shipping/shipments/list"),
        ("shipping.searchLockers", "POST", "/shipping/lockers/search"),
        ("shipping.myAddresses", "GET", "/shipping/addresses"),
        ("shipping.addAddress", "POST", "/shipping/addresses"),
        ("shipping.updateAddress", "PUT", "/shipping/addresses/{id}"),
        ("shipping.deleteAddress", "DELETE", "/shipping/addresses/{id}"),
        ("shipping.myReturns", "GET", "/shipping/orders/{id}/returns"),
        ("shipping.askReturn", "POST", "/shipping/orders/{id}/returns"),
        ("shipping.withdrawReturn", "POST", "/shipping/returns/{id}/withdraw"),
        (
            "shipping.chooseOnProblem",
            "POST",
            "/shipping/orders/{id}/problem-choice",
        ),
    ]
    .into_iter()
    .map(|(m, v, p)| (m.to_string(), (v.to_string(), p.to_string())))
    .collect();
    assert_eq!(ops, expected);
}

#[test]
fn set_address_takes_the_order_from_the_path() {
    let op = delivery_rpc::describe()
        .ops
        .into_iter()
        .find(|o| o.method == "shipping.setAddress")
        .expect("setAddress routed");
    let sources: BTreeMap<String, ArgSource> = op.args.into_iter().map(|a| (a.param, a.source)).collect();
    assert_eq!(sources["order_id"], ArgSource::Path { wildcard: "id".into() });
    assert!(!matches!(sources["address"], ArgSource::Path { .. }));
}

#[test]
fn an_order_shipment_leaves_out_the_times_it_has_not_reached() {
    let shipment = OrderShipment {
        order_id: "o1".into(),
        status: ShipmentStatus::Shipped,
        tracking: "T-1".into(),
        shipped_at: Some("2026-01-02T03:04:05.000006Z".into()),
        delivered_at: None,
        cancelled_at: None,
        address: Address::default(),
        locker: None,
        parcel: None,
        present: None,
    };
    let wire = serde_json::to_value(&shipment).unwrap();
    assert!(wire.get("delivered_at").is_none() && wire.get("cancelled_at").is_none());
    assert!(wire.get("locker").is_none() && wire.get("parcel").is_none() && wire.get("present").is_none());
    assert_eq!(serde_json::from_value::<OrderShipment>(wire).unwrap(), shipment);
    let to_locker = OrderShipment {
        locker: Some(OrderLocker {
            carrier: "test".into(),
            code: "WAW01TEST".into(),
            name: "Test locker".into(),
        }),
        ..shipment.clone()
    };
    let wire = serde_json::to_value(&to_locker).unwrap();
    assert_eq!(wire["locker"]["code"], "WAW01TEST");
    assert_eq!(serde_json::from_value::<OrderShipment>(wire).unwrap(), to_locker);

    let mut followed = OrderShipment {
        parcel: Some(OrderParcel {
            carrier: "Test Express".into(),
            number: "T-1".into(),
            state: None,
            estimated_at: None,
            answered_at: None,
            page_url: None,
            events: Vec::new(),
        }),
        ..shipment
    };
    let wire = serde_json::to_value(&followed).unwrap();
    assert_eq!(
        wire["parcel"],
        json!({"carrier": "Test Express", "number": "T-1", "events": []})
    );
    let parcel = followed.parcel.as_mut().unwrap();
    parcel.state = Some(ParcelState::OutForDelivery);
    parcel.events.push(OrderParcelEvent {
        state: ParcelState::OutForDelivery,
        place: "Łódź".into(),
        at: "2026-01-03T03:04:05.000006Z".into(),
    });
    let wire = serde_json::to_value(&followed).unwrap();
    assert_eq!(serde_json::from_value::<OrderShipment>(wire).unwrap(), followed);
}

#[test]
fn a_parcel_state_is_its_text_on_the_wire() {
    for state in ParcelState::ALL {
        assert_eq!(serde_json::to_value(state).unwrap(), json!(state.text()));
        assert_eq!(ParcelState::parse(state.text()), Some(state));
    }
    assert_eq!(ParcelState::parse("lost"), None);
}

#[test]
fn a_locker_without_a_note_leaves_it_out() {
    let locker = Locker {
        carrier: "test".into(),
        code: "WAW01TEST".into(),
        name: "Test locker".into(),
        line1: "ul. Testowa 1".into(),
        line2: String::new(),
        postal_code: "00-901".into(),
        city: "Warszawa".into(),
        country: "PL".into(),
        note: None,
    };
    let wire = serde_json::to_value(&locker).unwrap();
    assert!(wire.get("note").is_none());
    assert_eq!(serde_json::from_value::<Locker>(wire).unwrap(), locker);
}

#[test]
fn statuses_on_the_wire() {
    let wire: Vec<serde_json::Value> = [
        ShipmentStatus::Awaiting,
        ShipmentStatus::Shipped,
        ShipmentStatus::Delivered,
        ShipmentStatus::Cancelled,
    ]
    .into_iter()
    .map(|s| serde_json::to_value(s).unwrap())
    .collect();
    assert_eq!(
        wire,
        [
            json!("awaiting"),
            json!("shipped"),
            json!("delivered"),
            json!("cancelled")
        ]
    );
    assert!(serde_json::from_value::<ShipmentStatus>(json!("lost")).is_err());
}

#[test]
fn wire_types_round_trip() {
    let address = Address {
        recipient: "Ann".into(),
        line1: "1 Main St".into(),
        line2: String::new(),
        postal_code: "00-001".into(),
        city: "Warsaw".into(),
        country: "PL".into(),
        phone: "+48123456789".into(),
    };
    let shipment = Shipment {
        order_id: "o1".into(),
        status: ShipmentStatus::Shipped,
        tracking: "T-1".into(),
        present: None,
    };
    let page = ShipmentPage {
        items: vec![shipment.clone()],
        next_cursor: "c".into(),
    };
    for v in [
        serde_json::to_value(&address),
        serde_json::to_value(&shipment),
        serde_json::to_value(&page),
    ] {
        assert!(v.is_ok());
    }
    let back: Address = serde_json::from_value(serde_json::to_value(&address).unwrap()).unwrap();
    assert_eq!(back, address);
    let back: ShipmentPage = serde_json::from_value(serde_json::to_value(&page).unwrap()).unwrap();
    assert_eq!(back, page);
}

#[test]
fn an_address_set_without_an_email_a_language_a_locker_or_a_present_still_decodes() {
    let mut wire = json!({"address": Address::default()});
    let old: delivery_rpc::SetAddressRequest = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!((old.email, old.language, old.locker_code), (None, None, None));
    assert_eq!(old.present, None);
    wire["email"] = json!("ann@x.io");
    wire["language"] = json!("pl");
    wire["locker_code"] = json!("WAW01TEST");
    wire["present"] = json!({});
    let new: delivery_rpc::SetAddressRequest = serde_json::from_value(wire).unwrap();
    assert_eq!(new.email.as_deref(), Some("ann@x.io"));
    assert_eq!(new.language.as_deref(), Some("pl"));
    assert_eq!(new.locker_code.as_deref(), Some("WAW01TEST"));
    assert!(new.present.unwrap().is_empty());
}

#[test]
fn the_wire_answer_decodes_on_a_peer_that_knows_no_email_and_no_present_and_from_one() {
    let address = Address {
        recipient: "Ann".into(),
        city: "Warsaw".into(),
        ..Address::default()
    };
    let old_answer = serde_json::to_value(&address).unwrap();
    let mut answer = OrderAddress {
        address: address.clone(),
        email: None,
        present: None,
    };
    assert_eq!(serde_json::to_value(&answer).unwrap(), old_answer);
    assert_eq!(serde_json::from_value::<OrderAddress>(old_answer).unwrap(), answer);

    answer.email = Some("ann@x.io".into());
    answer.present = Some(Present {
        message: "Best wishes".into(),
        ..Present::default()
    });
    let wire = serde_json::to_value(&answer).unwrap();
    assert_eq!(wire["email"], "ann@x.io");
    assert_eq!(wire["present"], json!({"message": "Best wishes", "hide_prices": false}));
    assert_eq!(serde_json::from_value::<Address>(wire.clone()).unwrap(), address);
    assert_eq!(serde_json::from_value::<OrderAddress>(wire).unwrap(), answer);
}

#[test]
fn a_return_decodes_without_its_refund_and_who_opened_it() {
    let old = json!({
        "last_day": "2027-01-10", "can_ask": false, "held": [],
        "returns": [{
            "id": "r1", "order_id": "o1", "state": "refunded", "reason": "other", "lines": [],
            "changes": [{"state": "requested", "at": "2026-12-23T10:00:00.000000Z"}]
        }]
    });
    let mut answer: OrderReturns = serde_json::from_value(old.clone()).unwrap();
    let r = &answer.returns[0];
    assert_eq!((r.refunded, r.opened_by_shop), (None, None));
    assert_eq!(serde_json::to_value(&answer).unwrap(), old);

    answer.returns[0].refunded = Some(170);
    answer.returns[0].opened_by_shop = Some(true);
    let mut wire = serde_json::to_value(&answer).unwrap();
    let r = &wire["returns"][0];
    assert_eq!((&r["refunded"], &r["opened_by_shop"]), (&json!(170), &json!(true)));
    assert_eq!(serde_json::from_value::<OrderReturns>(wire.clone()).unwrap(), answer);

    // The function in the database answers a null while nothing is refunded.
    wire["returns"][0]["refunded"] = json!(null);
    let unpaid: OrderReturns = serde_json::from_value(wire).unwrap();
    assert_eq!(unpaid.returns[0].refunded, None);
}

#[test]
fn an_address_entry_names_every_field() {
    let entry = serde_json::to_value(AddressEntry::default()).unwrap();
    assert!(serde_json::from_value::<AddressEntry>(entry.clone()).is_ok());
    for path in [
        &["label"][..],
        &["address"],
        &["is_default"],
        &["address", "line2"],
        &["address", "phone"],
    ] {
        let mut cut = entry.clone();
        let (last, parents) = path.split_last().unwrap();
        let holder = parents.iter().fold(&mut cut, |v, key| &mut v[*key]);
        holder.as_object_mut().unwrap().remove(*last).unwrap();
        assert!(
            serde_json::from_value::<AddressEntry>(cut).is_err(),
            "{path:?} left out"
        );
    }
}

#[test]
fn caps_are_positive_and_pinned() {
    for cap in [
        MAX_RECIPIENT_BYTES,
        MAX_ADDRESS_LINE_BYTES,
        MAX_POSTAL_CODE_BYTES,
        MAX_CITY_BYTES,
        MAX_PHONE_BYTES,
        MAX_EMAIL_BYTES,
        MAX_TRACKING_BYTES,
        MAX_IDEMPOTENCY_KEY_BYTES,
        MAX_SOURCE_BYTES,
        MAX_CURSOR_BYTES,
        MAX_ADDRESS_LABEL_BYTES,
    ] {
        assert!(cap > 0);
    }
    assert_eq!(COUNTRY_CODE_BYTES, 2);
    assert_eq!(MAX_SAVED_ADDRESSES, 10);
    assert_eq!(MAX_PAGE_LIMIT, 100);
    assert_eq!(DEFAULT_PAGE_LIMIT, 50);
    const { assert!(DEFAULT_PAGE_LIMIT > 0 && DEFAULT_PAGE_LIMIT <= MAX_PAGE_LIMIT) };
}

#[test]
fn sources_are_a_closed_set_within_the_cap() {
    assert_eq!(SHIPMENT_SOURCES, ["erp", "admin", "carrier"]);
    assert!(SHIPMENT_SOURCES
        .iter()
        .all(|s| !s.is_empty() && s.len() <= MAX_SOURCE_BYTES));
}

#[test]
fn paged_read_takes_cursor_and_limit_from_the_body() {
    let op = delivery_rpc::describe()
        .ops
        .into_iter()
        .find(|o| o.method == "shipping.myShipments")
        .expect("paged read routed");
    let params: std::collections::BTreeSet<String> = op.args.into_iter().map(|a| a.param).collect();
    let expected: std::collections::BTreeSet<String> = ["cursor", "limit"].into_iter().map(String::from).collect();
    assert_eq!(params, expected);
}

#[test]
fn a_return_request_names_its_lines_and_its_reason() {
    let wire = json!({"lines": [{"index": 0, "quantity": 1}], "reason": "too_small"});
    let request: ReturnRequest = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!((request.reason, request.note), (ReturnReason::TooSmall, None));
    for field in ["lines", "reason"] {
        let mut cut = wire.clone();
        cut.as_object_mut().unwrap().remove(field);
        assert!(
            serde_json::from_value::<ReturnRequest>(cut).is_err(),
            "{field} left out"
        );
    }
    let mut unknown = wire;
    unknown["reason"] = json!("bored");
    assert!(serde_json::from_value::<ReturnRequest>(unknown).is_err());
}

#[test]
fn a_problem_choice_is_one_of_three_words() {
    for (choice, word) in [
        (ProblemChoice::Wait, "wait"),
        (ProblemChoice::Refund, "refund"),
        (ProblemChoice::ReturnMismatched, "return_mismatched"),
    ] {
        let body: delivery_rpc::ChooseOnProblemRequest = serde_json::from_value(json!({"choice": word})).unwrap();
        assert_eq!(body.choice, Some(choice));
        assert_eq!(serde_json::to_value(choice).unwrap(), json!(word));
    }
    let unknown = json!({"choice": "pay_the_rest"});
    assert!(serde_json::from_value::<delivery_rpc::ChooseOnProblemRequest>(unknown).is_err());
    let none: delivery_rpc::ChooseOnProblemRequest = serde_json::from_value(json!({})).unwrap();
    assert_eq!(none.choice, None);
}

#[test]
fn the_words_of_a_refused_problem_choice() {
    assert_eq!(
        [
            PROBLEM_ALREADY_SENT,
            PROBLEM_NOT_PAID,
            PROBLEM_FULFILLED,
            PROBLEM_CHARGED_BACK,
            PROBLEM_NOT_SHORT,
            PROBLEM_REFUND_CHOSEN,
            PROBLEM_REFUND_BEGUN,
            PROBLEM_NO_MISMATCH,
            PROBLEM_ALREADY_PAID,
        ],
        [
            "already_sent",
            "not_paid",
            "fulfilled",
            "charged_back",
            "not_short",
            "refund_chosen",
            "refund_begun",
            "no_mismatch",
            "already_paid",
        ]
    );
}

#[test]
fn the_words_of_an_error_about_lockers() {
    assert_eq!(
        [
            LOCKER_NO_PROVIDER,
            LOCKER_NO_ANSWER,
            LOCKER_CODE_NEEDED,
            LOCKER_CODE_NOT_ALLOWED,
            LOCKER_UNKNOWN,
            LOCKER_PHONE_NEEDED,
            LOCKER_FIXED,
        ],
        [
            "no_locker_provider",
            "no_locker_answer",
            "locker_code_needed",
            "locker_code_not_allowed",
            "unknown_locker",
            "locker_phone_needed",
            "locker_fixed",
        ]
    );
}

#[test]
fn the_words_of_a_refused_present() {
    assert_eq!(
        [
            PRESENT_FIXED,
            PRESENT_NOT_ALLOWED,
            PRESENT_MESSAGE_REFUSED,
            PRESENT_DAY_REFUSED
        ],
        [
            "present_fixed",
            "present_not_allowed",
            "present_message_refused",
            "present_day_refused"
        ]
    );
}

#[test]
fn return_states_are_spelled_in_snake_case() {
    for (state, text) in [
        (ReturnState::Requested, "requested"),
        (ReturnState::Accepted, "accepted"),
        (ReturnState::Received, "received"),
        (ReturnState::RefundAsked, "refund_asked"),
        (ReturnState::Refunded, "refunded"),
        (ReturnState::Rejected, "rejected"),
        (ReturnState::Withdrawn, "withdrawn"),
        (ReturnState::Closed, "closed"),
        (ReturnState::Stopped, "stopped"),
    ] {
        assert_eq!(serde_json::to_value(state).unwrap(), json!(text));
    }
}
