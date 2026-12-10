//! `describe()` for `review`: the routed op set, each op's path wildcard and its retry mode.

use crate::{player_rpc, MAX_FILE_BYTES, MAX_VIEWED_CURSOR_BYTES};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use opsapi::{ArgSource, AuthReq, RetryMode};
use std::collections::{BTreeMap, BTreeSet};

const READS: [&str; 4] = ["review.get", "review.list", "review.openCounts", "review.viewedFiles"];

const MUTATIONS: [&str; 10] = [
    "review.close",
    "review.comment",
    "review.create",
    "review.edit",
    "review.ready",
    "review.reopen",
    "review.resolve",
    "review.review",
    "review.setReviewers",
    "review.viewed",
];

#[test]
fn describe_covers_exactly_the_player_ops() {
    let described: BTreeSet<String> = player_rpc::describe().ops.into_iter().map(|o| o.method).collect();
    let expected: BTreeSet<String> = READS.iter().chain(MUTATIONS.iter()).map(|m| m.to_string()).collect();
    assert_eq!(described, expected);
    let routed: BTreeSet<String> =
        player_rpc::route_bindings().into_iter().map(|b| b.operation.method).collect();
    assert_eq!(routed, expected);
}

#[test]
fn only_reads_are_retry_safe() {
    let reads: BTreeSet<&str> = READS.into_iter().collect();
    let overlap: Vec<&str> = MUTATIONS.into_iter().filter(|m| reads.contains(m)).collect();
    assert!(overlap.is_empty(), "listed as both a read and a mutation: {overlap:?}");
    let by_method: BTreeMap<String, RetryMode> =
        player_rpc::describe().ops.into_iter().map(|o| (o.method, o.retry_mode)).collect();
    let expected: BTreeMap<String, RetryMode> = READS
        .iter()
        .map(|m| (m.to_string(), RetryMode::OnceAfterReconnect))
        .chain(MUTATIONS.iter().map(|m| (m.to_string(), RetryMode::Never)))
        .collect();
    assert_eq!(by_method, expected);
}

#[test]
fn every_op_is_a_player_post_and_ids_ride_the_path() {
    for op in player_rpc::describe().ops {
        assert_eq!(op.auth, AuthReq::Player, "{}", op.method);
        assert_eq!(op.verb, "POST", "{}", op.method);
        let path_args: Vec<_> = op
            .args
            .iter()
            .filter(|a| matches!(a.source, ArgSource::Path { .. }))
            .collect();
        if ["review.create", "review.list", "review.openCounts"].contains(&op.method.as_str()) {
            assert!(path_args.is_empty(), "{}", op.method);
            continue;
        }
        assert_eq!(path_args.len(), 1, "{}", op.method);
        assert_eq!(path_args[0].param, "merge_request_id", "{}", op.method);
        assert_eq!(path_args[0].source, ArgSource::Path { wildcard: "id".into() }, "{}", op.method);
        assert!(op.path.starts_with("/review/merge-requests/{id}/"), "{}", op.path);
    }
}

#[test]
fn every_op_answers_its_success_code() {
    let success: BTreeMap<String, u16> =
        player_rpc::describe().ops.into_iter().map(|o| (o.method, o.success)).collect();
    let expected: BTreeMap<String, u16> = [
        ("review.close", 200),
        ("review.comment", 201),
        ("review.create", 201),
        ("review.edit", 200),
        ("review.get", 200),
        ("review.list", 200),
        ("review.openCounts", 200),
        ("review.ready", 200),
        ("review.reopen", 200),
        ("review.resolve", 204),
        ("review.review", 200),
        ("review.setReviewers", 200),
        ("review.viewed", 204),
        ("review.viewedFiles", 200),
    ]
    .into_iter()
    .map(|(m, s)| (m.to_string(), s))
    .collect();
    assert_eq!(success, expected);
}

#[test]
fn viewed_cursor_cap_holds_the_cursor_of_a_longest_path() {
    let path = "a".repeat(MAX_FILE_BYTES);
    let cursor = URL_SAFE_NO_PAD.encode(path.as_bytes());
    assert!(cursor.len() <= MAX_VIEWED_CURSOR_BYTES, "{} > {MAX_VIEWED_CURSOR_BYTES}", cursor.len());
}
