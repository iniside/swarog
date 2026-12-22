//! Tests of `mr merge`, the merge message and its signing trailers.

use std::time::Duration;

use serde_json::json;

use super::merge;
use super::mr_fixtures::{body, info, info_of, lore_caller, ok, post, refusal, Scripted};
use crate::args;
use crate::test_support::{stub, TempDir};
use crate::{Ctx, Fail};

const MERGE_HEAD: &str = "a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1";
const ALLOWED: &str = r#"{"merge_request":{"id":"mr-1","number":7,"source_branch":"feature","target_branch":"main","source_head":"a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1","state":"open","draft":0},"reviewers":[],"approvals":1,"comments":[],"next_cursor":"","merge_allowed":true,"merge_blockers":[]}"#;
const BLOCKED: &str = r#"{"merge_request":{"id":"mr-1","number":7,"source_branch":"feature","target_branch":"main","source_head":"a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1","state":"open","draft":0},"reviewers":[],"approvals":0,"comments":[],"next_cursor":"","merge_allowed":false,"merge_blockers":["a reviewer requested changes","1 approval required, 0 given"]}"#;
const OVERRIDDEN: &str = r#"{"id":"c9","body":"merged despite changes requested"}"#;

/// Runs `tracker <argv>` through `mr merge` with the scripted runner, `argv` as given.
fn merge_raw(dir: &TempDir, argv: &[&str], runner: &Scripted) -> (Result<(), Fail>, String) {
    let env = dir.env();
    let argv: Vec<String> = argv.iter().map(|arg| arg.to_string()).collect();
    let args = args::parse(&argv).unwrap();
    let ctx = Ctx {
        env: &env,
        json: args.json,
        profile: args.profile.clone(),
        session: args.session.clone(),
        config_dir: args.config_dir.clone(),
    };
    let words: Vec<&str> = args.words.iter().map(String::as_str).collect();
    let mut out = Vec::new();
    let result = merge(&ctx, &args, &words[2..], &mut out, runner);
    (result, String::from_utf8(out).unwrap())
}

const ITEM: &str = r#"{"key":"TRK-5","title":"Fix it","state":"in_progress"}"#;

/// The signing flags every merge needs, and the trailer paragraph they give.
const SIGN: [&str; 6] = ["--task", "TRK-5", "--agent", "lore-implementer", "--model", "opus"];
const TRAILERS: &str = "Task: TRK-5\nAgent: lore-implementer\nModel: opus";

/// [`merge_raw`] with [`SIGN`] appended; the server must first answer the task check (`ITEM`).
fn merge_with(dir: &TempDir, argv: &[&str], runner: &Scripted) -> (Result<(), Fail>, String) {
    let argv: Vec<&str> = argv.iter().chain(&SIGN).copied().collect();
    merge_raw(dir, &argv, runner)
}

const SEVEN: [&str; 7] = [
    "branch info feature",
    "branch switch main",
    "sync main@LATEST",
    "branch info main",
    "branch merge start feature --message Merge feature\n\nTask: TRK-5\nAgent: lore-implementer\nModel: opus",
    "branch info main",
    "push",
];

#[test]
fn an_allowed_merge_syncs_the_target_before_the_merge_in_seven_lore_commands() {
    let (base, seen) = stub(vec![(200, ITEM), (200, ALLOWED)]);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![info(MERGE_HEAD), ok(), ok(), info("t-1"), ok(), info("t-2"), ok()]);
    let (result, out) = merge_with(&dir, &["mr", "merge", "mr-1"], &runner);
    assert_eq!(result, Ok(()));
    assert!(out.contains("merged feature into main at t-2 and pushed"), "{out}");
    assert_eq!(runner.commands(), SEVEN);
    assert_eq!(runner.dirs(), vec![None; 7]);
    for call in runner.calls.borrow().iter() {
        assert_eq!(
            call.env,
            vec![("LORE_IDENTITY_TOKEN".to_string(), "lore-access".to_string())]
        );
        assert_eq!(call.remove, vec!["LORE_ACCESS_TOKEN".to_string()]);
    }
    assert!(seen.recv().unwrap().line.contains("TRK-5"), "the task check first");
    let get = seen.recv().unwrap();
    assert_eq!(get.line, post("/review/merge-requests/mr-1/get"));
    assert!(
        seen.try_recv().is_err(),
        "the task check and one read, no other request"
    );
}

#[test]
fn a_blocked_merge_prints_the_blockers_and_runs_no_lore() {
    let (base, _seen) = stub(vec![(200, ITEM), (200, BLOCKED)]);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![]);
    let (result, _) = merge_with(&dir, &["mr", "merge", "mr-1"], &runner);
    let message = refusal(result);
    assert!(
        message.contains("a reviewer requested changes; 1 approval required, 0 given"),
        "{message}"
    );
    assert!(runner.commands().is_empty());
}

#[test]
fn override_posts_at_the_shown_head_then_rereads_and_merges() {
    let (base, seen) = stub(vec![(200, ITEM), (200, BLOCKED), (200, OVERRIDDEN), (200, ALLOWED)]);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![info(MERGE_HEAD), ok(), ok(), info("t-1"), ok(), info("t-2"), ok()]);
    let (result, _) = merge_with(&dir, &["mr", "merge", "mr-1", "--override", "only nits left"], &runner);
    assert_eq!(result, Ok(()));
    assert!(seen.recv().unwrap().line.contains("TRK-5"), "the task check first");
    assert_eq!(seen.recv().unwrap().line, post("/review/merge-requests/mr-1/get"));
    let overridden = seen.recv().unwrap();
    assert_eq!(overridden.line, post("/review/merge-requests/mr-1/override"));
    assert_eq!(
        body(&overridden),
        json!({ "head": MERGE_HEAD, "reason": "only nits left" })
    );
    assert_eq!(seen.recv().unwrap().line, post("/review/merge-requests/mr-1/get"));
    assert_eq!(runner.commands(), SEVEN);
}

#[test]
fn override_is_skipped_when_the_gate_already_allows() {
    let (base, seen) = stub(vec![(200, ITEM), (200, ALLOWED)]);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![info(MERGE_HEAD), ok(), ok(), info("t-1"), ok(), info("t-2"), ok()]);
    let (result, _) = merge_with(&dir, &["mr", "merge", "mr-1", "--override", "only nits left"], &runner);
    assert_eq!(result, Ok(()));
    assert!(seen.recv().unwrap().line.contains("TRK-5"), "the task check first");
    assert_eq!(seen.recv().unwrap().line, post("/review/merge-requests/mr-1/get"));
    assert!(seen.try_recv().is_err(), "one read, no override request");
    assert_eq!(runner.commands(), SEVEN);
}

#[test]
fn a_local_source_ahead_of_the_reviewed_head_is_refused_before_the_switch() {
    let (base, _seen) = stub(vec![(200, ITEM), (200, ALLOWED)]);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![info("b2b2")]);
    let (result, _) = merge_with(&dir, &["mr", "merge", "mr-1"], &runner);
    let message = refusal(result);
    assert!(message.contains("local source has unreviewed revisions"), "{message}");
    assert_eq!(runner.commands(), ["branch info feature"]);
}

#[test]
fn branch_info_without_a_latest_line_is_refused() {
    let (base, _seen) = stub(vec![(200, ITEM), (200, ALLOWED)]);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![(0, "  Remote Latest: a1a1\n".to_string())]);
    let (result, _) = merge_with(&dir, &["mr", "merge", "mr-1"], &runner);
    let message = refusal(result);
    assert!(message.contains("printed no Latest line"), "{message}");
    assert_eq!(runner.commands(), ["branch info feature"]);
}

#[test]
fn a_merge_that_leaves_the_target_unchanged_is_not_pushed() {
    let (base, _seen) = stub(vec![(200, ITEM), (200, ALLOWED)]);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![info(MERGE_HEAD), ok(), ok(), info("t-1"), ok(), info("t-1")]);
    let (result, _) = merge_with(&dir, &["mr", "merge", "mr-1"], &runner);
    let message = refusal(result);
    assert!(
        message.contains("merge has conflicts: resolve, commit, then tracker lore -- push"),
        "{message}"
    );
    assert_eq!(runner.commands(), SEVEN[..6]);
}

#[test]
fn a_failing_branch_merge_stops_before_the_push() {
    let (base, _seen) = stub(vec![(200, ITEM), (200, ALLOWED)]);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![info(MERGE_HEAD), ok(), ok(), info("t-1"), (1, String::new())]);
    let (result, _) = merge_with(&dir, &["mr", "merge", "mr-1"], &runner);
    let message = refusal(result);
    assert!(message.contains(&format!("`lore {}` exited 1", SEVEN[4])), "{message}");
    assert_eq!(runner.commands(), SEVEN[..5]);
}

/// [`ALLOWED`] with the merge request titled `title` (a JSON string body).
fn allowed_titled(title: &str) -> &'static str {
    allowed_described(title, "")
}

/// [`ALLOWED`] with the merge request titled `title` and described by `description`.
fn allowed_described(title: &str, description: &str) -> &'static str {
    let fields = format!(
        r#""number":7,"title":{},"description":{},"#,
        json!(title),
        json!(description)
    );
    ALLOWED.replacen(r#""number":7,"#, &fields, 1).leak()
}

/// The argument words of the `lore branch merge start` call `mr merge mr-1` signed with [`SIGN`] made for the view
/// `view`, the source's `lore branch info` answering with `source_info`.
fn merge_start_args(view: &'static str, source_info: (i32, String)) -> Vec<String> {
    signed_merge_start_args(view, source_info, &SIGN, vec![(200, ITEM)])
}

/// [`merge_start_args`] for `mr merge mr-1 <flags>`, the server first answering `before` (the task check).
fn signed_merge_start_args(
    view: &'static str,
    source_info: (i32, String),
    flags: &[&str],
    before: Vec<(u16, &'static str)>,
) -> Vec<String> {
    let mut answers = before;
    answers.push((200, view));
    let (base, _seen) = stub(answers);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![source_info, ok(), ok(), info("t-1"), ok(), info("t-2"), ok()]);
    let argv: Vec<&str> = ["mr", "merge", "mr-1"].iter().chain(flags).copied().collect();
    let (result, _) = merge_raw(&dir, &argv, &runner);
    assert_eq!(result, Ok(()));
    let calls = runner.calls.borrow();
    let start = calls
        .iter()
        .find(|call| call.args.starts_with("branch merge start "))
        .expect("a merge start");
    start.words.clone()
}

#[test]
fn the_merge_message_is_the_source_name_and_the_title() {
    let view = allowed_titled("fix(tracker): merges carry a title");
    let args = merge_start_args(view, info_of("swg-13", MERGE_HEAD));
    let message = format!("Merge swg-13: fix(tracker): merges carry a title\n\n{TRAILERS}");
    assert_eq!(
        args,
        ["branch", "merge", "start", "feature", "--message", message.as_str()]
    );
}

#[test]
fn the_merge_message_keeps_the_whole_title_on_one_line_as_one_argument() {
    let title = format!("a \"quoted\"\n `title`  {}", "x".repeat(100));
    let args = merge_start_args(allowed_titled(&title), info(MERGE_HEAD));
    let message = format!("Merge feature: a \"quoted\" `title` {}\n\n{TRAILERS}", "x".repeat(100));
    assert_eq!(
        args,
        ["branch", "merge", "start", "feature", "--message", message.as_str()]
    );
}

#[test]
fn a_blank_title_falls_back_to_merge_source() {
    let args = merge_start_args(allowed_titled(" \n "), info(MERGE_HEAD));
    assert_eq!(args[5], format!("Merge feature\n\n{TRAILERS}"));
}

#[test]
fn without_a_branch_name_line_the_message_names_the_source_id() {
    let unnamed = (0, format!("  Latest: {MERGE_HEAD}\n"));
    let args = merge_start_args(allowed_titled("Add x"), unnamed);
    assert_eq!(args[5], format!("Merge feature: Add x\n\n{TRAILERS}"));
}

#[test]
fn the_description_follows_the_subject_after_a_blank_line() {
    let view = allowed_described("Add x", "\r\n  What changed:\r\n\r\n- a thing\r\n\r\n");
    let args = merge_start_args(view, info(MERGE_HEAD));
    assert_eq!(
        args[5],
        format!("Merge feature: Add x\n\nWhat changed:\n\n- a thing\n\n{TRAILERS}")
    );
}

#[test]
fn a_blank_description_is_left_out() {
    let args = merge_start_args(allowed_described("Add x", " \n\t "), info(MERGE_HEAD));
    assert_eq!(args[5], format!("Merge feature: Add x\n\n{TRAILERS}"));
}

#[test]
fn the_flags_sign_the_merge_with_a_trailer_paragraph() {
    let view = allowed_described("Add x", "Body.");
    let flags = ["--task", "TRK-5", "--agent", "lore-implementer", "--model", "opus"];
    let args = signed_merge_start_args(view, info(MERGE_HEAD), &flags, vec![(200, ITEM)]);
    assert_eq!(
        args[5],
        "Merge feature: Add x\n\nBody.\n\nTask: TRK-5\nAgent: lore-implementer\nModel: opus"
    );
}

#[test]
fn a_merge_missing_any_signing_flag_is_a_usage_error_before_any_request() {
    let missing: [&[&str]; 4] = [
        &[],
        &["--agent", "lore-implementer", "--model", "opus"],
        &["--task", "TRK-5", "--model", "opus"],
        &["--task", "TRK-5", "--override", "nits"],
    ];
    for flags in missing {
        let (base, seen) = stub(vec![]);
        let dir = lore_caller(&base);
        let runner = Scripted::new(vec![]);
        let argv: Vec<&str> = ["mr", "merge", "mr-1"].iter().chain(flags).copied().collect();
        let (result, _) = merge_raw(&dir, &argv, &runner);
        assert!(
            matches!(&result, Err(Fail::Usage(message)) if message.contains("needs --task <item> and --agent <type>")),
            "{flags:?}: {result:?}"
        );
        assert!(seen.try_recv().is_err(), "{flags:?}: no request");
        assert!(runner.commands().is_empty(), "{flags:?}: no lore");
    }
}

#[test]
fn a_description_ending_in_trailer_like_lines_is_followed_by_the_flag_trailers() {
    let view = allowed_described("Add x", "What changed.\n\nTests: 5 passed\nTask: SWG-3\n");
    let args = merge_start_args(view, info(MERGE_HEAD));
    assert_eq!(
        args[5],
        format!("Merge feature: Add x\n\nWhat changed.\n\nTests: 5 passed\nTask: SWG-3\n\n{TRAILERS}")
    );
    let last = args[5].rsplit("\n\n").next().unwrap();
    assert_eq!(last, TRAILERS, "the server reads trailers from the last paragraph only");
}

#[test]
fn the_flag_values_are_trimmed_in_the_trailers() {
    let flags = [
        "--task",
        " TRK-5 ",
        "--agent",
        "\tlore-implementer ",
        "--model",
        " opus",
    ];
    let args = signed_merge_start_args(allowed_titled("Add x"), info(MERGE_HEAD), &flags, vec![(200, ITEM)]);
    assert_eq!(args[5], format!("Merge feature: Add x\n\n{TRAILERS}"));
}

#[test]
fn the_task_key_is_checked_before_the_view_is_read() {
    let (base, seen) = stub(vec![(200, ITEM), (200, ALLOWED)]);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![info(MERGE_HEAD), ok(), ok(), info("t-1"), ok(), info("t-2"), ok()]);
    let (result, _) = merge_raw(
        &dir,
        &["mr", "merge", "mr-1", "--task", "TRK-5", "--agent", "a", "--model", "m"],
        &runner,
    );
    assert_eq!(result, Ok(()));
    assert!(seen.recv().unwrap().line.contains("TRK-5"));
    assert_eq!(seen.recv().unwrap().line, post("/review/merge-requests/mr-1/get"));
}

#[test]
fn an_unknown_task_is_refused_before_the_merge_request_is_read_or_lore_runs() {
    let (base, seen) = stub(vec![(404, "tracker: not found")]);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![]);
    let (result, _) = merge_raw(
        &dir,
        &[
            "mr", "merge", "mr-1", "--task", "TRK-99", "--agent", "a", "--model", "m",
        ],
        &runner,
    );
    assert!(
        matches!(result, Err(Fail::Failed { status: Some(404), .. })),
        "{result:?}"
    );
    seen.recv().unwrap();
    assert!(seen.try_recv().is_err(), "only the task check");
    assert!(runner.commands().is_empty());
}

#[test]
fn a_flag_that_is_not_one_non_empty_line_is_refused_before_any_request() {
    for flags in [["--task", " "], ["--agent", "a\nb"], ["--model", "opus\r"]] {
        let (base, seen) = stub(vec![]);
        let dir = lore_caller(&base);
        let runner = Scripted::new(vec![]);
        let argv: Vec<&str> = ["mr", "merge", "mr-1"].iter().chain(&flags).copied().collect();
        let (result, _) = merge_raw(&dir, &argv, &runner);
        assert!(
            matches!(&result, Err(Fail::Usage(message)) if message.contains("must be one non-empty line")),
            "{flags:?}: {result:?}"
        );
        assert!(seen.try_recv().is_err(), "{flags:?}: no request");
        assert!(runner.commands().is_empty());
    }
}

/// A `tracker.myClaims` answer: the caller's claim on TRK-5 with model `model`, and one on TRK-7.
fn my_claims(model: &str) -> &'static str {
    format!(r#"{{"items":[{{"key":"TRK-7","claim_model":"sonnet"}},{{"key":"TRK-5","claimed_by":"Agent#0007","claim_model":{}}}],"next_cursor":""}}"#, json!(model)).leak()
}

#[test]
fn without_model_the_merge_is_signed_with_the_callers_claim_model() {
    let flags = ["--task", "TRK-5", "--agent", "lore-implementer"];
    let args = signed_merge_start_args(
        allowed_titled("Add x"),
        info(MERGE_HEAD),
        &flags,
        vec![(200, ITEM), (200, my_claims(" opus "))],
    );
    assert_eq!(args[5], format!("Merge feature: Add x\n\n{TRAILERS}"));
}

#[test]
fn the_model_flag_wins_over_the_claim_and_reads_no_claims() {
    let (base, seen) = stub(vec![(200, ITEM), (200, ALLOWED)]);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![info(MERGE_HEAD), ok(), ok(), info("t-1"), ok(), info("t-2"), ok()]);
    let (result, _) = merge_with(&dir, &["mr", "merge", "mr-1"], &runner);
    assert_eq!(result, Ok(()));
    assert!(seen.recv().unwrap().line.contains("TRK-5"));
    assert_eq!(seen.recv().unwrap().line, post("/review/merge-requests/mr-1/get"));
    assert!(seen.try_recv().is_err(), "no claim lookup");
    assert_eq!(runner.commands(), SEVEN);
}

/// `mr merge mr-1 --task TRK-5 --agent a` with `tracker.myClaims` answering `claims`: the refusal, after which
/// neither the merge request is read nor Lore runs.
fn claim_refusal(claims: &'static str) -> String {
    let (base, seen) = stub(vec![(200, ITEM), (200, claims)]);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![]);
    let (result, _) = merge_raw(
        &dir,
        &["mr", "merge", "mr-1", "--task", "TRK-5", "--agent", "a"],
        &runner,
    );
    seen.recv().unwrap();
    assert_eq!(seen.recv().unwrap().line, post("/tracker/my-claims"));
    assert!(
        seen.recv_timeout(Duration::from_millis(300)).is_err(),
        "the merge request is not read"
    );
    assert!(runner.commands().is_empty());
    match result {
        Err(Fail::Usage(message)) => message,
        other => panic!("expected a usage error, got {other:?}"),
    }
}

#[test]
fn a_claim_without_a_model_asks_for_the_model_flag() {
    assert_eq!(
        claim_refusal(my_claims("")),
        "task TRK-5 has no claim model; pass --model"
    );
}

#[test]
fn a_task_claimed_by_someone_else_asks_for_the_model_flag() {
    let theirs = r#"{"items":[{"key":"TRK-7","claim_model":"sonnet"}],"next_cursor":""}"#;
    assert_eq!(claim_refusal(theirs), "you hold no claim on task TRK-5; pass --model");
}

#[test]
fn a_refused_merge_holds_each_blocker_to_one_line() {
    const FORGED: &str =
        r#"{"merge_request":{"id":"mr-1"},"merge_allowed":false,"merge_blockers":["check a\nnext: rm"]}"#;
    let (base, _seen) = stub(vec![(200, ITEM), (200, FORGED)]);
    let dir = lore_caller(&base);
    let (result, _) = merge_with(&dir, &["mr", "merge", "mr-1"], &Scripted::new(vec![]));
    assert_eq!(refusal(result), "merge not allowed: check a\\u{a}next: rm");
}

#[test]
fn override_of_a_deleted_source_posts_nothing() {
    const DELETED: &str = r#"{"merge_request":{"id":"mr-1","number":7,"source_branch":"feature","target_branch":"main","source_head":"a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1","state":"open","draft":0,"source_deleted_at":"2026-12-22T01:02:03Z","source_branch_name":"swg-7"},"reviewers":[],"approvals":0,"comments":[],"next_cursor":"","merge_allowed":false,"merge_blockers":["the source branch was deleted"],"review_blocked":false,"required_checks":[],"statuses":[]}"#;
    let (base, seen) = stub(vec![(200, ITEM), (200, DELETED), (200, OVERRIDDEN), (200, ALLOWED)]);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![]);
    let (result, _) = merge_with(&dir, &["mr", "merge", "mr-1", "--override", "nits"], &runner);
    let message = refusal(result);
    assert!(
        message.contains("does not bring back a deleted source branch"),
        "{message}"
    );
    assert!(runner.commands().is_empty());
    seen.recv().unwrap();
    seen.recv().unwrap();
    assert!(seen.try_recv().is_err(), "no override is posted");
}

#[test]
fn override_against_a_blocking_check_posts_nothing() {
    const WAITING: &str = r#"{"merge_request":{"id":"mr-1","number":7,"source_branch":"feature","target_branch":"main","source_head":"a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1","state":"open","draft":0},"reviewers":[],"approvals":0,"comments":[],"next_cursor":"","merge_allowed":false,"merge_blockers":["1 approval required, 0 given","check build is missing"],"review_blocked":true,"required_checks":["build"],"statuses":[]}"#;
    let (base, seen) = stub(vec![(200, ITEM), (200, WAITING), (200, OVERRIDDEN), (200, ALLOWED)]);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![]);
    let (result, _) = merge_with(&dir, &["mr", "merge", "mr-1", "--override", "nits"], &runner);
    let message = refusal(result);
    assert!(
        message.contains("does not lift a required check: build (missing)"),
        "{message}"
    );
    assert!(runner.commands().is_empty());
    seen.recv().unwrap();
    seen.recv().unwrap();
    assert!(seen.try_recv().is_err(), "no override is posted");
}
