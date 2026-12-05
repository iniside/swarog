//! Minimal factual probes consumed by `tools/conformance`.
//!
//! Policy and expected outcomes live in the tool. These probes only exercise the same
//! production code real requests traverse — `Player::put`, `get`, `delete` and `list` themselves,
//! never a re-stated arithmetic check.

use opsapi::Identity;
use sqlx::PgPool;
use storageapi::{Player as _, ACL_PRIVATE};

use crate::service::cursor_too_long_message;
use crate::Service;

const DEAD_DSN: &str = "postgres://gamebackend:gamebackend@127.0.0.1:1/gamebackend?sslmode=disable";

/// A pool pointed at a port nothing listens on, with the acquire wait bounded so a probe
/// that ever did reach the store fails fast instead of sitting out sqlx's 30-second default.
fn dead_pool() -> PgPool {
    sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(250))
        .connect_lazy(DEAD_DSN)
        .expect("lazy pool from a well-formed DSN")
}

/// Uuid-shaped on purpose: [`crate::service::Service::caller`] settles the caller id's
/// shape ahead of every input cap, so a probe identity outside it would answer `Internal`
/// before the cap under test ever ran.
const PROBE_PLAYER: &str = "00000000-0000-4000-8000-000000000000";

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime")
}

fn service(rt: &tokio::runtime::Runtime) -> Service {
    let _guard = rt.enter();
    Service::new(dead_pool(), pgpipe::Pipe::unreachable())
}

/// A `len`-byte run inside the legal segment alphabet, so the only thing that varies
/// between the two probe calls is the length, never the character set.
fn legal(len: usize) -> String {
    "a".repeat(len)
}

/// A `len`-byte JSON document: a string literal padded to the exact length, so an at-cap
/// value passes `validate_value`'s parse and only its length can decide the verdict.
fn json_of(len: usize) -> String {
    format!("\"{}\"", "a".repeat(len - 2))
}

fn put_rejected(collection: String, key: String, value: String) -> bool {
    let rt = runtime();
    let svc = service(&rt);
    let outcome = rt.block_on(svc.put(
        Identity::player(PROBE_PLAYER),
        collection,
        key,
        value,
        0,
        ACL_PRIVATE.to_string(),
    ));
    matches!(outcome, Err(e) if e.status == opsapi::Status::Invalid)
}

/// `storageapi::MAX_COLLECTION_BYTES`, executed through `Player::put` itself against a pool
/// that cannot connect. The discriminant is the STATUS: `validate_address` runs before the
/// store, so an at-cap collection passes it and dies on the unreachable pool as
/// `Internal`; only the cap's own rejection is `Invalid`. Delete the guard and the
/// over-cap collection reaches the pool too, so the case goes red rather than passing on
/// the column CHECK beneath it.
#[doc(hidden)]
pub fn conformance_collection_rejected(len: usize) -> bool {
    put_rejected(legal(len), "k".to_string(), "{}".to_string())
}

/// `storageapi::MAX_KEY_BYTES`, on the same authority and the same discriminant:
/// `validate_address` words the collection and the key verdict identically, and both run
/// ahead of the store.
#[doc(hidden)]
pub fn conformance_key_rejected(len: usize) -> bool {
    put_rejected("c".to_string(), legal(len), "{}".to_string())
}

/// `storageapi::MAX_VALUE_BYTES`, executed through `Player::put`. `validate_value` checks
/// the length BEFORE the json parse, and the probe's document is well-formed at every
/// length, so the parse arm can never decide either call. The at-cap call reaches the
/// unreachable pool and is `Internal`, never `Invalid`.
#[doc(hidden)]
pub fn conformance_value_rejected(len: usize) -> bool {
    put_rejected("c".to_string(), "k".to_string(), json_of(len))
}

fn get_rejected(collection: String, key: String) -> bool {
    let rt = runtime();
    let svc = service(&rt);
    let outcome = rt.block_on(svc.get(Identity::player(PROBE_PLAYER), collection, key, String::new()));
    matches!(outcome, Err(e) if e.status == opsapi::Status::Invalid)
}

fn delete_rejected(collection: String, key: String) -> bool {
    let rt = runtime();
    let svc = service(&rt);
    let outcome = rt.block_on(svc.delete(Identity::player(PROBE_PLAYER), collection, key));
    matches!(outcome, Err(e) if e.status == opsapi::Status::Invalid)
}

/// `storageapi::MAX_COLLECTION_BYTES`, executed through `Player::get` itself on the
/// `put` probes' discriminant: `validate_address` runs before the store, so an at-cap
/// collection reaches the dead pool as `Internal` and only the cap's own rejection is
/// `Invalid`.
#[doc(hidden)]
pub fn conformance_get_collection_rejected(len: usize) -> bool {
    get_rejected(legal(len), "k".to_string())
}

/// `storageapi::MAX_KEY_BYTES`, executed through `Player::get` itself.
#[doc(hidden)]
pub fn conformance_get_key_rejected(len: usize) -> bool {
    get_rejected("c".to_string(), legal(len))
}

/// `storageapi::MAX_COLLECTION_BYTES`, executed through `Player::delete` itself.
#[doc(hidden)]
pub fn conformance_delete_collection_rejected(len: usize) -> bool {
    delete_rejected(legal(len), "k".to_string())
}

/// `storageapi::MAX_KEY_BYTES`, executed through `Player::delete` itself.
#[doc(hidden)]
pub fn conformance_delete_key_rejected(len: usize) -> bool {
    delete_rejected("c".to_string(), legal(len))
}

/// `storageapi::MAX_COLLECTION_BYTES`, executed through `Player::list` itself with no
/// cursor: `validate_segment` runs ahead of the paging read, so an at-cap collection
/// reaches the dead pool as `Internal` and only the cap's own rejection is `Invalid`.
#[doc(hidden)]
pub fn conformance_list_collection_rejected(len: usize) -> bool {
    let rt = runtime();
    let svc = service(&rt);
    let outcome = rt.block_on(svc.list(Identity::player(PROBE_PLAYER), legal(len), String::new(), 0));
    matches!(outcome, Err(e) if e.status == opsapi::Status::Invalid)
}

/// `storageapi::MAX_CURSOR_BYTES`, executed through `Player::list` itself. The
/// discriminant is the MESSAGE, not the status: the cap is checked ahead of the decode, and
/// an at-cap filler is `Invalid` too — as a MALFORMED cursor, a different verdict from the
/// cap's own. The message comes from the same `cursor_too_long_message` production calls, so
/// a wording change can't desync the probe.
#[doc(hidden)]
pub fn conformance_cursor_rejected(len: usize) -> bool {
    let rt = runtime();
    let svc = service(&rt);
    let outcome = rt.block_on(svc.list(
        Identity::player(PROBE_PLAYER),
        "c".to_string(),
        legal(len),
        0,
    ));
    matches!(outcome, Err(e) if e.status == opsapi::Status::Invalid && e.msg == cursor_too_long_message())
}
