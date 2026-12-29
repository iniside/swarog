use ring::hmac;
use serde_json::json;

use super::{
    error_text, form, metadata_at, retryable, signature, surely_refused, verify_signature, CHARGE_MARK,
    MAX_ERROR_CHARS, REFUND_MARK,
};

const SECRET: &str = "whsec_test_secret";
const VECTOR_T: u64 = 1_700_000_000;
const VECTOR_BODY: &str = r#"{"id":"evt_1","type":"ping"}"#;
const VECTOR_V1: &str = "74a11abdd08483d064a2a1571e7881b084c522f9f3ccd0b800ec8c74aba47fc2";

fn key(secret: &str) -> hmac::Key {
    hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes())
}

fn header() -> String {
    format!("t={VECTOR_T},v1={VECTOR_V1}")
}

#[test]
fn the_recorded_vector_verifies() {
    assert_eq!(
        verify_signature(&key(SECRET), &header(), VECTOR_BODY.as_bytes(), VECTOR_T + 10),
        Ok(())
    );
}

#[test]
fn a_sender_signs_the_recorded_vector() {
    assert_eq!(signature(&key(SECRET), VECTOR_BODY.as_bytes(), VECTOR_T), header());
}

#[test]
fn any_matching_v1_among_several_verifies() {
    let h = format!("t={VECTOR_T},v1={},v1={VECTOR_V1},v0=00", "ab".repeat(32));
    assert_eq!(
        verify_signature(&key(SECRET), &h, VECTOR_BODY.as_bytes(), VECTOR_T),
        Ok(())
    );
}

#[test]
fn a_wrong_secret_is_refused() {
    assert!(verify_signature(&key("whsec_other"), &header(), VECTOR_BODY.as_bytes(), VECTOR_T).is_err());
}

#[test]
fn a_timestamp_past_the_tolerance_is_refused() {
    let k = key(SECRET);
    let body = VECTOR_BODY.as_bytes();
    assert_eq!(verify_signature(&k, &header(), body, VECTOR_T + 300), Ok(()));
    assert!(verify_signature(&k, &header(), body, VECTOR_T + 301).is_err());
    assert!(verify_signature(&k, &header(), body, VECTOR_T - 301).is_err());
}

#[test]
fn a_tampered_body_is_refused() {
    let body = VECTOR_BODY.replace("ping", "pong");
    assert!(verify_signature(&key(SECRET), &header(), body.as_bytes(), VECTOR_T).is_err());
}

#[test]
fn a_header_without_t_or_v1_is_refused() {
    let k = key(SECRET);
    let body = VECTOR_BODY.as_bytes();
    assert!(verify_signature(&k, &format!("v1={VECTOR_V1}"), body, VECTOR_T).is_err());
    assert!(verify_signature(&k, &format!("t={VECTOR_T}"), body, VECTOR_T).is_err());
}

#[test]
fn a_form_escapes_everything_but_the_unreserved() {
    let pairs = [("metadata[order_id]", "a b&ż".to_owned()), ("amount", "12".to_owned())];
    assert_eq!(form(&pairs), "metadata%5Border_id%5D=a%20b%26%C5%BC&amount=12");
}

#[test]
fn an_error_is_told_as_a_sure_refusal_or_one_that_may_pass() {
    let body = |kind: &str, code: &str| {
        let error = json!({"error": {"type": kind, "code": code, "message": "m".repeat(300)}});
        error.to_string().into_bytes()
    };
    let invalid = body("invalid_request_error", "resource_missing");
    for status in [400, 402, 404] {
        assert!(surely_refused(status, &invalid) && !retryable(status), "{status}");
    }
    for status in [401, 403, 408, 409, 429, 500, 599] {
        assert!(!surely_refused(status, &invalid) && retryable(status), "{status}");
    }
    assert!(!surely_refused(400, &body("idempotency_error", "x")));
    assert!(!surely_refused(400, &body("invalid_request_error", "lock_timeout")));
    assert!(!surely_refused(400, b"<html>"));
    let text = error_text(&invalid);
    assert!(
        text.starts_with(": invalid_request_error resource_missing mmm"),
        "{text}"
    );
    assert_eq!(text.chars().count(), 2 + MAX_ERROR_CHARS);
    assert_eq!(error_text(b"<html>"), "");
}

#[test]
fn a_mark_is_read_from_the_objects_own_metadata() {
    let payment = json!({"id": "pi_1", "metadata": {"payments_charge": "c1", "payments_refund": ""}});
    assert_eq!(metadata_at(&payment, CHARGE_MARK), Some("c1"));
    assert_eq!(metadata_at(&payment, REFUND_MARK), None, "an empty mark is none");
    for unmarked in [
        json!({"payments_charge": "c1"}),
        json!({"metadata": null}),
        json!({"metadata": {"payments_charge": 1}}),
        json!({"payment_intent": payment}),
    ] {
        assert_eq!(metadata_at(&unmarked, CHARGE_MARK), None, "{unmarked}");
    }
}
