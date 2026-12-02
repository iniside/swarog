//! review tests. The cursor and limit codecs are pure; the op tests (authz, lore and directory
//! fakes over the local Postgres) follow in the rest of the step.

use reviewapi::{DEFAULT_PAGE_LIMIT, MAX_CURSOR_BYTES, MAX_PAGE_LIMIT};

use crate::service::{decode_cursor, encode_cursor, resolve_limit};

const ID: &str = "0b7a1c6e-3f1d-4b8e-9a2c-5d4e3f2a1b0c";

#[test]
fn cursor_round_trips() {
    let position = (1_764_668_000_123_456_i64, ID.to_string());
    assert_eq!(decode_cursor(&encode_cursor(&position)).unwrap(), Some(position));
    assert_eq!(decode_cursor("").unwrap(), None);
}

#[test]
fn malformed_or_oversized_cursor_is_invalid() {
    for bad in ["!!", "bm9waXBl", "MTIzfG5vdC1hLXV1aWQ"] {
        assert_eq!(decode_cursor(bad).unwrap_err().status, opsapi::Status::Invalid, "{bad}");
    }
    let long = "A".repeat(MAX_CURSOR_BYTES + 1);
    assert_eq!(decode_cursor(&long).unwrap_err().status, opsapi::Status::Invalid);
}

#[test]
fn limit_defaults_clamps_and_refuses_negative() {
    assert_eq!(resolve_limit(0).unwrap(), DEFAULT_PAGE_LIMIT);
    assert_eq!(resolve_limit(MAX_PAGE_LIMIT + 1).unwrap(), MAX_PAGE_LIMIT);
    assert_eq!(resolve_limit(-1).unwrap_err().status, opsapi::Status::Invalid);
}
