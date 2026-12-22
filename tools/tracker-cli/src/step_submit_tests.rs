use serde_json::{json, Value};

use super::step_submit_fixtures::*;
use super::{commit_and_push, never, pattern_set};
use crate::config::write_json;
use crate::step_start::Baseline;
use crate::test_support::{stub, Scripted};
use crate::{args, Ctx};

#[test]
fn off_mode_commits_the_changed_files_outside_the_baseline_and_lists_nothing() {
    let dir = caller();
    let ran = run(&dir, &M, in_mode("off"), committed(changed(WORK)));
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert_eq!(ran.commands[1], "stage docs/guide.md portal/app.js");
    assert_eq!(
        ran.commit_message(),
        "feat(x): add x (plan step 5)\n\nTask: SWG-7\nAgent: core-implementer\nModel: claude-x"
    );
    assert_eq!(ran.commands[3], "push");
    let document = ran.document();
    assert_eq!(document["mode"], "off");
    assert_eq!(document["outside"], json!([]));
    assert_eq!(document["committed"], true);
    assert!(
        ran.seen[3].line.contains("/tracker/projects/p-1/scope"),
        "{}",
        ran.seen[3].line
    );
}

#[test]
fn warn_mode_commits_and_keeps_the_files_outside_the_area() {
    let dir = caller();
    let ran = run(&dir, &M, in_mode("warn"), committed(changed(WORK)));
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert_eq!(ran.document()["outside"], json!(["docs/guide.md"]));
    assert_eq!(ran.commands[1], "stage docs/guide.md portal/app.js");
}

#[test]
fn enforce_mode_refuses_a_file_outside_the_area_with_112() {
    let dir = caller();
    let ran = run(&dir, &M, in_mode("enforce"), vec![changed(WORK)]);
    assert_eq!(ran.code, 112, "{}", ran.out);
    let document = ran.document();
    assert_eq!(document["state"], "out-of-scope");
    assert!(
        document["error"]["message"].as_str().unwrap().contains("docs/guide.md"),
        "{document}"
    );
    assert_eq!(ran.commands, ["--json status --scan"]);
}

#[test]
fn enforce_mode_passes_a_file_an_extension_covers() {
    let dir = caller();
    let by_path = run(
        &dir,
        &[
            M[0],
            M[1],
            "--extend",
            "docs/guide.md",
            "--why",
            "the guide names the flag",
        ],
        in_mode("enforce"),
        committed(changed(WORK)),
    );
    assert_eq!(by_path.code, 0, "{}", by_path.out);
    assert_eq!(
        by_path.document()["extensions"],
        json!([{ "kind": "path", "value": "docs/guide.md", "why": "the guide names the flag" }])
    );
    let by_area = run(
        &dir,
        &[M[0], M[1], "--extend-area", "docs", "--why", "the guide"],
        in_mode("enforce"),
        committed(changed(WORK)),
    );
    assert_eq!(by_area.code, 0, "{}", by_area.out);
    assert_eq!(by_area.document()["outside"], json!(["docs/guide.md"]));
    let elsewhere = run(
        &dir,
        &[M[0], M[1], "--extend", "docs/other.md", "--why", "no"],
        in_mode("enforce"),
        vec![changed(WORK)],
    );
    assert_eq!(elsewhere.code, 112, "{}", elsewhere.out);
}

#[test]
fn a_task_without_an_area_is_checked_as_off_without_reading_the_scope() {
    let dir = caller();
    let ran = run(&dir, &M, task(""), committed(changed(WORK)));
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert_eq!(ran.document()["mode"], "off");
    assert_eq!(ran.document()["outside"], json!([]));
    assert_eq!(ran.seen.len(), 3);
}

#[test]
fn a_pathless_area_in_warn_lists_nothing() {
    let dir = caller();
    let mut http = task(AREA);
    http.push((200, scope("warn", &[])));
    let ran = run(&dir, &M, http, committed(changed(WORK)));
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert_eq!(ran.document()["mode"], "off");
    assert_eq!(ran.document()["outside"], json!([]));
}

#[test]
fn a_never_path_is_refused_with_113_in_every_mode() {
    let dir = caller();
    let files = [
        ("portal/app.js", "modify", ""),
        (".env.local", "add", ""),
        ("tools/__pycache__/a.cpython-314.pyc", "add", ""),
    ];
    let ran = run(&dir, &M, task(""), vec![changed(&files)]);
    assert_eq!(ran.code, 113, "{}", ran.out);
    let document = ran.document();
    assert_eq!(document["state"], "never-path");
    let message = document["error"]["message"].as_str().unwrap();
    assert!(
        message.contains(".env.local") && message.contains("a.cpython-314.pyc") && !message.contains("portal"),
        "{message}"
    );
}

#[test]
fn area_patterns_keep_case_and_read_a_trailing_slash_as_everything_below() {
    let patterns = ["portal/".to_string(), "docs/*.md".to_string()];
    let area = pattern_set(&patterns).expect("the area patterns");
    for path in ["portal/a", "portal/b/c.js", "docs/guide.md"] {
        assert!(area.is_match(path), "{path}");
    }
    for path in ["Portal/a", "portal", "docs/api/guide.md", "docs/guide.MD"] {
        assert!(!area.is_match(path), "{path}");
    }
}

#[test]
fn never_paths_match_as_gitignore_reads_them() {
    for path in [
        "x.pyc",
        "a/b/c.pyc",
        "a/__pycache__/",
        "a/__pycache__/b",
        ".claude/launch.json",
        ".claude/settings.local.json",
        "target/",
        "tools/x/target/debug/a",
        ".env",
        "cfg/.env.prod",
        "tls/k.pem",
        "k.key",
    ] {
        assert!(never(path), "{path}");
    }
    for path in [
        "src/launch.json",
        "docs/target.md",
        "environment.md",
        "a.keys",
        "pyc/x.rs",
        ".claude/settings.json",
    ] {
        assert!(!never(path), "{path}");
    }
}

#[test]
fn a_baseline_file_is_left_out_unless_include_names_it() {
    let dir = caller();
    let files = [
        ("portal/app.js", "modify", ""),
        ("notes.md", "modify", ""),
        ("scratch/a.txt", "add", ""),
    ];
    let left = run(&dir, &M, task(""), committed(changed(&files)));
    assert_eq!(left.code, 0, "{}", left.out);
    assert_eq!(left.commands[1], "stage portal/app.js");
    let taken = run(
        &dir,
        &[M[0], M[1], "--include", "notes.md"],
        task(""),
        committed(changed(&files)),
    );
    assert_eq!(taken.code, 0, "{}", taken.out);
    assert_eq!(taken.commands[1], "stage notes.md portal/app.js");
    let unknown = run(
        &dir,
        &[M[0], M[1], "--include", "portal/app.js"],
        task(""),
        vec![changed(&files)],
    );
    assert_eq!(unknown.code, 2, "{}", unknown.out);
}

/// A new session (s1) adopts the step file and lease another session (s0) saved, then submits: only the files outside the adopted baseline are staged.
#[test]
fn an_adopting_session_submits_only_the_files_outside_the_adopted_baseline() {
    let dir = caller();
    let store = dir.store();
    std::fs::remove_file(store.step_path("me", "s1", "SWG-7")).unwrap();
    let baseline = Baseline {
        task: "SWG-7".into(),
        baseline: vec!["notes.md".into()],
        agent: "core-implementer".into(),
    };
    write_json(&store.step_path("me", "s0", "SWG-7"), &baseline).unwrap();
    let held = crate::claims::Held {
        key: "SWG-7".into(),
        token: "tok-s0".into(),
        expires_at: 32_503_680_000,
    };
    write_json(
        &store.claim_path("me", "s0"),
        &crate::claims::ClaimFile { claims: vec![held] },
    )
    .unwrap();
    let files = [
        ("portal/app.js", "modify", ""),
        ("docs/guide.md", "add", ""),
        ("notes.md", "add", ""),
    ];

    // step start in the new session: adopts, claims nothing, switches nothing.
    let (base, _seen) = stub(vec![(200, r#"{"id":1}"#)]);
    let mut me = store.profile("me").unwrap().unwrap();
    me.gateway = base;
    store.save_profile("me", &me).unwrap();
    let argv: Vec<String> = [
        "--json",
        "step",
        "start",
        "SWG-7",
        "--agent",
        "core-implementer",
        "--model",
        "claude-x",
    ]
    .iter()
    .map(|word| word.to_string())
    .collect();
    let parsed = args::parse(&argv).unwrap();
    let words: Vec<&str> = parsed.words.iter().map(String::as_str).collect();
    let runner = Scripted::new(vec![
        scan("swg-7", &files, false, true),
        (0, format!("Branch swg-7\n  ID: {BRANCH_ID}\n  Latest: r1\n")),
    ]);
    let env = env(&dir);
    let ctx = Ctx {
        env: &env,
        json: true,
        profile: None,
        session: None,
        config_dir: None,
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    crate::step_start::start(&ctx, &parsed, &words[2..], &mut out, &mut err, &runner)
        .unwrap_or_else(|fail| panic!("{}", fail.message()));
    let started: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(started["adopted"], true);
    assert_eq!(started["baseline"], json!(["notes.md"]));

    // step submit in the same session: the baseline file stays out of the commit.
    let ran = run(&dir, &M, task(""), committed(changed(&files)));
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert_eq!(ran.commands[1], "stage docs/guide.md portal/app.js");
    assert!(ran.commit_message().contains("Task: SWG-7"));
}

/// SWG-438: the session starts SWG-8 after SWG-7 (both baselines saved), and the submit of SWG-7 still finds its own.
#[test]
fn a_second_task_started_in_the_session_leaves_the_first_tasks_baseline_for_its_submit() {
    let dir = caller();
    let (base, _seen) = stub(vec![
        (
            200,
            r#"{"token":"tok-8","item":{"key":"SWG-8","claim_expires_at":"2999-01-01T00:00:00Z","claimed_for":""}}"#,
        ),
        (200, r#"{"id":1}"#),
    ]);
    let store = dir.store();
    let mut me = store.profile("me").unwrap().unwrap();
    me.gateway = base;
    store.save_profile("me", &me).unwrap();
    let argv: Vec<String> = [
        "--json",
        "step",
        "start",
        "SWG-8",
        "--agent",
        "core-implementer",
        "--model",
        "claude-x",
    ]
    .iter()
    .map(|word| word.to_string())
    .collect();
    let parsed = args::parse(&argv).unwrap();
    let words: Vec<&str> = parsed.words.iter().map(String::as_str).collect();
    let runner = Scripted::new(vec![
        scan("main", &[("other-task.md", "add", "")], false, false),
        (79, String::new()),
        (0, String::new()),
        (0, String::new()),
    ]);
    let env = env(&dir);
    let ctx = Ctx {
        env: &env,
        json: true,
        profile: None,
        session: None,
        config_dir: None,
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    crate::step_start::start(&ctx, &parsed, &words[2..], &mut out, &mut err, &runner)
        .unwrap_or_else(|fail| panic!("{}", fail.message()));
    let started: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(started["baseline"], json!(["other-task.md"]));

    let ran = run(&dir, &M, task(""), committed(changed(WORK)));
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert_eq!(ran.commands[1], "stage docs/guide.md portal/app.js");
}

/// A step started by an older binary: its baseline is the legacy session file, read when no per-task file exists.
#[test]
fn submit_reads_a_legacy_step_file_of_the_task() {
    let dir = caller();
    let store = dir.store();
    std::fs::remove_file(store.step_path("me", "s1", "SWG-7")).unwrap();
    let legacy = Baseline {
        task: "SWG-7".into(),
        baseline: vec!["notes.md".into(), "docs/guide.md".into(), "x.pyc".into()],
        agent: "core-implementer".into(),
    };
    write_json(&store.legacy_step_path("me", "s1"), &legacy).unwrap();
    let ran = run(&dir, &M, task(""), committed(changed(WORK)));
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert_eq!(ran.commands[1], "stage portal/app.js");
}

#[test]
fn submit_does_not_read_a_legacy_step_file_of_another_task() {
    let dir = caller();
    let store = dir.store();
    std::fs::remove_file(store.step_path("me", "s1", "SWG-7")).unwrap();
    let legacy = Baseline {
        task: "SWG-8".into(),
        baseline: vec!["notes.md".into()],
        agent: "core-implementer".into(),
    };
    write_json(&store.legacy_step_path("me", "s1"), &legacy).unwrap();
    let ran = run(&dir, &M, task(""), committed(changed(WORK)));
    assert_eq!(ran.code, 1, "{}", ran.out);
    assert!(ran.out.contains("no baseline"), "{}", ran.out);
}

#[test]
fn a_move_is_staged_as_its_delete_and_its_add() {
    let dir = caller();
    let ran = run(
        &dir,
        &M,
        task(""),
        committed(changed(&[("portal/new.js", "move", "portal/old.js")])),
    );
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert_eq!(ran.commands[1], "stage portal/new.js portal/old.js");
}

#[test]
fn an_extension_without_why_and_why_without_an_extension_are_usage_errors() {
    let dir = caller();
    for flags in [
        &["--extend", "docs/guide.md"][..],
        &["--extend-area", "docs"],
        &["--why", "because"],
    ] {
        let ran = run(&dir, flags, vec![], vec![]);
        assert_eq!(ran.code, 2, "{flags:?}: {}", ran.out);
        assert!(ran.commands.is_empty() && ran.seen.is_empty());
    }
}

#[test]
fn a_commit_while_changes_are_requested_carries_kind_review_fix() {
    let dir = caller();
    let http = vec![
        (200, item("", &[MR])),
        (200, changes_requested(true)),
        (200, claims()),
        (200, claims()),
    ];
    let branch = (0, format!("Branch swg-7\n  ID: {BRANCH_ID}\n  Latest: r1\n"));
    let ran = run(&dir, &M, http, vec![changed(WORK), branch, ok(), ok(), ok()]);
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert_eq!(ran.commands[1], "branch info swg-7");
    assert!(
        ran.commit_message().ends_with("Model: claude-x\nKind: review-fix"),
        "{}",
        ran.commit_message()
    );
    assert_eq!(ran.document()["state"], "changes-requested");
}

#[test]
fn a_second_fix_commit_after_the_head_moved_still_carries_kind_review_fix() {
    let dir = caller();
    let http = vec![
        (200, item("", &[MR])),
        (200, changes_requested(false)),
        (200, claims()),
        (200, claims()),
    ];
    let branch = (0, format!("Branch swg-7\n  ID: {BRANCH_ID}\n  Latest: r1\n"));
    let ran = run(&dir, &M, http, vec![changed(WORK), branch, ok(), ok(), ok()]);
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert_eq!(ran.document()["state"], "waiting-for-review");
    assert!(
        ran.commit_message().ends_with("Model: claude-x\nKind: review-fix"),
        "{}",
        ran.commit_message()
    );
}

#[test]
fn a_message_holding_a_signing_trailer_is_a_usage_error() {
    let dir = caller();
    for trailer in [
        "Task: SWG-1",
        "Agent: other",
        "Model: other",
        "Kind: review-fix",
        "Co-Authored-By: X <x@y>",
    ] {
        let message = format!("feat(x): y\n\n{trailer}");
        let ran = run(&dir, &["-m", &message], task(""), vec![changed(WORK)]);
        assert_eq!(ran.code, 2, "{trailer}: {}", ran.out);
        assert!(ran.commands.is_empty(), "{trailer}: {:?}", ran.commands);
    }
    // A colon line in the body is not a trailer paragraph.
    let ran = run(
        &dir,
        &["-m", "feat(x): y\n\nTask: rename\nwhy it moved"],
        task(""),
        committed(changed(WORK)),
    );
    assert_eq!(ran.code, 0, "{}", ran.out);
}

/// A scan event: (path, type, staged).
#[test]
fn a_rerun_after_a_failed_commit_takes_the_staged_parent_directories_as_its_own() {
    let dir = caller();
    let staged = [
        node("new", "directory", true),
        node("new/dir", "directory", true),
        node("new/dir/x.rs", "file", true),
    ];
    let ran = run(&dir, &M, task(""), committed(scan_of(&staged)));
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert_eq!(ran.commands[1], "stage new/dir/x.rs");
    assert_eq!(ran.document()["changed"], json!(["new/dir/x.rs"]));
    // A staged directory with no changed file of the step below it is still outside the step.
    let foreign = [node("other", "directory", true), node("new/dir/x.rs", "file", false)];
    let ran = run(&dir, &M, task(""), vec![scan_of(&foreign)]);
    assert_eq!(ran.code, 110, "{}", ran.out);
    assert!(ran.out.contains("other/"), "{}", ran.out);
}

#[test]
fn a_staged_directory_move_without_file_events_is_refused_not_dropped() {
    // `lore file stage move d e` leaves one staged directory entry standing for the files below it; an unstaged
    // (dirty) directory move also lists each file's move, which the changed set takes.
    let dir = caller();
    let moved = json!({ "tagName": "repositoryStatusFile", "data": { "path": "e", "action": "move", "type": "directory", "flagStaged": true, "fromPath": "d" } });
    let ran = run(&dir, &M, task(""), vec![scan_of(&[moved])]);
    assert_eq!(ran.code, 110, "{}", ran.out);
    assert_eq!(ran.commands, ["--json status --scan"]);
}

#[test]
fn a_rerun_with_nothing_to_commit_pushes_only_what_is_not_pushed() {
    let dir = caller();
    let only_baseline = [("notes.md", "add", "")];
    let pushed = run(&dir, &[], task(""), vec![scan("swg-7", &only_baseline, false, true)]);
    assert_eq!(pushed.code, 0, "{}", pushed.out);
    assert_eq!(pushed.commands, ["--json status --scan"]);
    assert_eq!(pushed.document()["pushed"], false);
    let ahead = run(
        &dir,
        &[],
        task(""),
        vec![scan("swg-7", &only_baseline, true, true), ok()],
    );
    assert_eq!(ahead.code, 0, "{}", ahead.out);
    assert_eq!(ahead.commands, ["--json status --scan", "push"]);
    assert_eq!(ahead.document()["committed"], false);
}

#[test]
fn a_commit_needs_a_message() {
    let dir = caller();
    let ran = run(&dir, &[], task(""), vec![changed(WORK)]);
    assert_eq!(ran.code, 2, "{}", ran.out);
    assert_eq!(ran.commands, ["--json status --scan"]);
}

#[test]
fn the_wrong_branch_is_111_and_no_live_claim_is_114() {
    let dir = caller();
    let wrong = run(&dir, &M, vec![], vec![scan("main", WORK, false, true)]);
    assert_eq!(wrong.code, 111, "{}", wrong.out);
    let unclaimed = leak(json!({ "items": [], "next": "" }));
    let lapsed = item("", &[]).replace(LIVE, "2000-01-01T00:00:00Z");
    let http = vec![(200, &*Box::leak(lapsed.into_boxed_str())), (200, unclaimed)];
    let ran = run(&dir, &M, http, vec![changed(WORK)]);
    assert_eq!(ran.code, 114, "{}", ran.out);
    assert_eq!(ran.document()["state"], "not-claimed");
}

#[test]
fn the_commit_half_returns_what_the_merge_request_half_needs() {
    let dir = caller();
    let (base, _seen) = stub(in_mode("warn"));
    let mut me = dir.store().profile("me").unwrap().unwrap();
    me.gateway = base;
    dir.store().save_profile("me", &me).unwrap();
    let argv: Vec<String> = ["-m", "feat(x): y", "--desc", "What changed."]
        .iter()
        .map(|word| word.to_string())
        .collect();
    let parsed = args::parse(&argv).unwrap();
    let env = env(&dir);
    let ctx = Ctx {
        env: &env,
        json: true,
        profile: None,
        session: None,
        config_dir: None,
    };
    let done = commit_and_push(
        &ctx,
        &parsed,
        &["SWG-7"],
        &Scripted::new(committed(changed(WORK))),
        &NoGit,
    )
    .unwrap();
    assert_eq!(done.outside, ["docs/guide.md"]);
    assert_eq!(done.desc.as_deref(), Some("What changed."));
    assert_eq!(done.message.as_deref(), Some("feat(x): y"));
    assert!(done.committed && done.pushed);
}

#[test]
fn a_scope_pattern_with_a_hidden_character_matches_its_files_in_text_mode() {
    let dir = caller();
    let mut http = task(AREA);
    http.push((200, scope("enforce", &["po\u{200f}rtal/**"])));
    let (base, _seen) = stub(http);
    let mut me = dir.store().profile("me").unwrap().unwrap();
    me.gateway = base;
    dir.store().save_profile("me", &me).unwrap();
    let runner = Scripted::new(committed(changed(&[("po\u{200f}rtal/app.js", "modify", "")])));
    let argv: Vec<String> = ["step", "submit", "SWG-7", M[0], M[1]].map(String::from).to_vec();
    let parsed = args::parse(&argv).unwrap();
    let env = env(&dir);
    let ctx = Ctx {
        env: &env,
        json: false,
        profile: None,
        session: None,
        config_dir: None,
    };
    let words: Vec<&str> = parsed.words.iter().map(String::as_str).collect();
    let done = commit_and_push(&ctx, &parsed, &words[2..], &runner, &NoGit).expect("inside the area");
    assert!(done.outside.is_empty(), "{:?}", done.outside);
}
