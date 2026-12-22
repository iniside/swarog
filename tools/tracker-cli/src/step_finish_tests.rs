use std::cell::RefCell;
use std::collections::VecDeque;

use serde_json::{json, Value};

use super::{finish_with, revision_paths, Runs};
use crate::auth::{self, Tokens};
use crate::config::{Env, Settings};
use crate::git::GitRunner;
use crate::lore_steps::LoreSteps;
use crate::slots::{Cwd, MainFolder};
use crate::test_support::{profile, stub, Scripted, Seen, TempDir};
use crate::{args, report, Ctx, Fail};

const LIVE: &str = "2999-01-01T00:00:00Z";
const MR: &str = "b1736eee-fa50-40a9-aaab-1487cb8da810";
const SOURCE: &str = "01a27dd5ce6573edb85b6a66a82571d9";
const MAIN: &str = "841d8dc0fb89edd5855665968a8ed2a4";
const HEAD: &str = "888d6cd3c7d463487a1686905891b10e2911cc240d73365780debbe9a3d90f7c";
const BEFORE: &str = "58f269ed9a2ca210513005baa592129a05b175ba8efaa04ca4ca38a919bb85ca";
const MERGE: &str = "cda913a7bec59809c7f2ab2d6a2382a2785340a05583efabc0d7293e26f0b436";
const CO: &str = "Claude X <noreply@anthropic.com>";
const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
const PATHS: [&str; 6] = [
    "tools/tracker-cli/src/main.rs",
    "tools/tracker-cli/src/mr.rs",
    "tools/tracker-cli/src/step.rs",
    "tools/tracker-cli/src/step_submit.rs",
    "tools/tracker-cli/src/step_submit_tests.rs",
    "tools/tracker-cli/src/step_tests.rs",
];
/// Recorded from `lore --json revision info` of the merge revision of !36.
const REVISION_INFO: &str = include_str!("../tests/data/lore_revision_info_merge.jsonl");
/// Recorded from `lore --json revision diff <first parent> --target <merge>` of the same merge.
const REVISION_DIFF: &str = include_str!("../tests/data/lore_revision_diff_merge.jsonl");

/// git answering each command with the next scripted stdout or failure, recording each command's arguments.
struct FakeGit {
    answers: RefCell<VecDeque<Result<String, Fail>>>,
    calls: RefCell<Vec<Vec<String>>>,
}

impl FakeGit {
    fn new(answers: Vec<Result<String, Fail>>) -> Self {
        FakeGit {
            answers: RefCell::new(answers.into()),
            calls: RefCell::new(Vec::new()),
        }
    }

    fn verbs(&self) -> Vec<String> {
        self.calls.borrow().iter().map(|call| call[0].clone()).collect()
    }

    fn call(&self, verb: &str) -> Option<Vec<String>> {
        self.calls.borrow().iter().find(|call| call[0] == verb).cloned()
    }
}

impl GitRunner for FakeGit {
    fn run(&self, args: &[&str]) -> Result<String, Fail> {
        self.calls
            .borrow_mut()
            .push(args.iter().map(|arg| arg.to_string()).collect());
        self.answers
            .borrow_mut()
            .pop_front()
            .expect("an unscripted git command")
    }
}

fn leak(value: Value) -> &'static str {
    Box::leak(value.to_string().into_boxed_str())
}

fn caller() -> TempDir {
    let dir = TempDir::new();
    let store = dir.store();
    let mut me = profile("http://unused");
    me.lore_client_id = "lore-cli".into();
    store.save_profile("me", &me).unwrap();
    store
        .save_settings(&Settings {
            default_profile: Some("me".into()),
            ..Settings::default()
        })
        .unwrap();
    let tokens = Tokens {
        access_token: "access".into(),
        refresh_token: Some("refresh".into()),
        expires_at: auth::now_secs() + 900,
    };
    auth::save(&store, "me", auth::Slot::Main, &tokens).unwrap();
    let lore = Tokens {
        access_token: "lore-access".into(),
        refresh_token: None,
        expires_at: auth::now_secs() + 900,
    };
    auth::save(&store, "me", auth::Slot::Lore, &lore).unwrap();
    dir
}

fn env_with(dir: &TempDir, extra: &[(&str, &str)]) -> Env {
    let mut pairs = vec![
        ("TRACKER_CONFIG_DIR", dir.path.to_str().unwrap()),
        ("TRACKER_SESSION_ID", "s1"),
    ];
    pairs.extend_from_slice(extra);
    Env::from_pairs(&pairs)
}

fn item(state: &str) -> &'static str {
    leak(json!({
        "item": { "key": "SWG-74", "project": "p-1", "state": state, "claimed_by": "u-1", "claim_expires_at": LIVE, "area": "" },
        "links": [{ "kind": "implemented-by", "to_kind": "lore-review", "to": MR }],
    }))
}

fn claims(held: bool) -> &'static str {
    let items = if held {
        json!([{ "key": "SWG-74", "claim_expires_at": LIVE, "claim_model": "claude-x" }])
    } else {
        json!([])
    };
    leak(json!({ "items": items, "next": "" }))
}

fn view(state: &str, allowed: bool) -> &'static str {
    view_describing(state, allowed, "Does x.\n\nCloses SWG-74")
}

fn view_describing(state: &str, allowed: bool, description: &str) -> &'static str {
    let merge_revision = if state == "merged" { MERGE } else { "" };
    leak(json!({
        "merge_request": {
            "id": MR, "number": 36, "title": "feat(x): add x (plan step 6)", "description": description,
            "source_branch": SOURCE, "target_branch": MAIN, "source_head": HEAD, "state": state, "draft": 0,
            "merge_revision": merge_revision,
        },
        "reviewers": [],
        "merge_allowed": allowed,
        "merge_blockers": if allowed { json!([]) } else { json!(["no approval at the head"]) },
        "comments": [],
        "next_cursor": "",
    }))
}

const EVENT: &str = r#"{"id":"e-1"}"#;

fn ok() -> (i32, String) {
    (0, String::new())
}

fn info(name: &str, id: &str, latest: &str) -> (i32, String) {
    (0, format!("\u{1b}[1mBranch\u{1b}[32m {name}\u{1b}[0m\n  \u{1b}[1mID: \u{1b}[0m{id}\n  \u{1b}[1mLatest: \u{1b}[0m{latest}\n"))
}

fn on_main(number: i64) -> (i32, String) {
    on_branch(MAIN, "main", number)
}

fn on_branch(id: &str, name: &str, number: i64) -> (i32, String) {
    let lines = [
        json!({ "tagName": "repositoryStatusRevision", "data": { "branch": id, "branchName": name, "revisionNumber": number } }),
        json!({ "tagName": "complete", "data": { "status": 0 } }),
    ];
    (0, lines.iter().map(Value::to_string).collect::<Vec<_>>().join("\n"))
}

/// The Lore commands of a merge that syncs main, commits `MERGE` on it and pushes with exit `push`.
fn merging(push: i32) -> Vec<(i32, String)> {
    vec![
        info("swg-74", SOURCE, HEAD),
        info("swg-74", SOURCE, HEAD),
        ok(),
        ok(),
        info("main", MAIN, BEFORE),
        ok(),
        info("main", MAIN, MERGE),
        (push, String::new()),
    ]
}

fn built_message() -> String {
    "Merge swg-74: feat(x): add x (plan step 6)\n\nDoes x.\n\nCloses SWG-74\n\nTask: SWG-74\nAgent: core-implementer\nModel: claude-x".to_string()
}

fn recorded_message() -> String {
    let events: Vec<Value> = REVISION_INFO
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let message = events.iter().find(|event| event["data"]["key"] == "message").unwrap();
    message["data"]["value"]["data"].as_str().unwrap().to_string()
}

fn copy_of(message: &str) -> String {
    format!("{message}\nCo-Authored-By: {CO}")
}

fn log_with(message: &str) -> Result<String, Fail> {
    Ok(format!("\0{SHA}\n{message}\n\n"))
}

struct Ran {
    code: i32,
    out: String,
    err: String,
    seen: Vec<Seen>,
    lore: Vec<String>,
    dirs: Vec<Option<std::path::PathBuf>>,
}

impl Ran {
    fn document(&self) -> Value {
        serde_json::from_str(&self.out).unwrap_or_else(|err| panic!("{err}: {}", self.out))
    }

    fn event(&self) -> Value {
        let seen = self.seen.last().expect("a step event");
        let event: Value = serde_json::from_str(&seen.body).unwrap();
        assert_eq!(event["command"], "finish", "{}", seen.line);
        event
    }
}

fn run(dir: &TempDir, flags: &[&str], http: Vec<(u16, &'static str)>, lore: Vec<(i32, String)>, git: &FakeGit) -> Ran {
    let runner = Scripted::new(lore);
    run_with(dir, flags, http, &[], &runner, git, &Cwd)
}

/// [`run`] with `extra` in the environment, through `runner` and the main folder `main`.
fn run_with(
    dir: &TempDir,
    flags: &[&str],
    http: Vec<(u16, &'static str)>,
    extra: &[(&str, &str)],
    runner: &Scripted,
    git: &FakeGit,
    main: &dyn MainFolder,
) -> Ran {
    let (base, seen) = stub(http);
    let mut me = dir.store().profile("me").unwrap().unwrap();
    me.gateway = base;
    dir.store().save_profile("me", &me).unwrap();
    let mut argv: Vec<String> = vec!["--json".into(), "step".into(), "finish".into(), "SWG-74".into()];
    argv.extend(flags.iter().map(|flag| flag.to_string()));
    let env = env_with(dir, extra);
    let ctx = Ctx {
        env: &env,
        json: true,
        profile: None,
        session: None,
        config_dir: None,
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let parsed = args::parse(&argv).unwrap();
    let words: Vec<&str> = parsed.words.iter().map(String::as_str).collect();
    let runs = Runs { runner, git, main };
    let code = match finish_with(&ctx, &parsed, &words[2..], &mut out, &mut err, &runs) {
        Ok(()) => 0,
        Err(fail) => report(&fail, true, &mut out, &mut err),
    };
    Ran {
        code,
        out: String::from_utf8(out).unwrap(),
        err: String::from_utf8(err).unwrap(),
        seen: seen.try_iter().collect(),
        lore: runner.commands(),
        dirs: runner.dirs(),
    }
}

const FLAGS: [&str; 4] = ["--co-author", CO, "--agent", "core-implementer"];

fn pathspecs() -> Vec<String> {
    PATHS.iter().map(|path| format!(":(top,literal){path}")).collect()
}

fn expected_add() -> Vec<String> {
    ["add".to_string(), "--".to_string()]
        .into_iter()
        .chain(pathspecs())
        .collect()
}

fn expected_commit(copy: &str) -> Vec<String> {
    ["commit", "--cleanup=verbatim", "-m", copy, "--"]
        .iter()
        .map(|word| word.to_string())
        .chain(pathspecs())
        .collect()
}

#[test]
fn a_mergeable_step_merges_then_commits_exactly_the_merge_paths_with_the_message_as_one_argument() {
    let dir = caller();
    let http = vec![
        (200, item("in-progress")),
        (200, view("open", true)),
        (200, claims(true)),
        (200, claims(true)),
        (200, EVENT),
    ];
    let mut lore = merging(0);
    lore.extend([(0, REVISION_INFO.to_string()), (0, REVISION_DIFF.to_string())]);
    let copy = copy_of(&built_message());
    let untracked =
        "?? .claude/launch.json\0?? experiments/jvm-quarkus-sketch/.kotlin/\0 M docs/notes.md\0".to_string();
    let git = FakeGit::new(vec![
        Ok(String::new()),
        Ok(untracked),
        Ok(String::new()),
        Ok(String::new()),
        log_with(&copy),
    ]);
    let ran = run(&dir, &FLAGS, http, lore, &git);
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert_eq!(git.verbs(), ["log", "status", "add", "commit", "log"]);
    assert_eq!(git.call("add").unwrap(), expected_add());
    assert_eq!(git.call("commit").unwrap(), expected_commit(&copy));
    assert!(
        ran.lore
            .iter()
            .any(|command| command.starts_with("branch merge start ")),
        "{:?}",
        ran.lore
    );
    assert_eq!(ran.lore[3], format!("sync {MAIN}@LATEST"));
    assert_eq!(ran.lore[7], "push");
    assert_eq!(ran.lore[9], format!("--json revision diff {BEFORE} --target {MERGE}"));
    let document = ran.document();
    assert_eq!(document["sha"], SHA);
    assert_eq!(document["merged"], true);
    assert_eq!(document["copied"], true);
    let event = ran.event();
    assert_eq!(event["command"], "finish");
    assert_eq!(event["detail"]["merge_revision"], MERGE);
    assert_eq!(event["detail"]["revision_number"], 4382);
    assert_eq!(event["detail"]["sha"], SHA);
    assert_eq!(event["model"], "claude-x");
}

/// A step started by an older binary: its baseline is the legacy session file `steps/me/s1.json`, and `finish` without
/// `--agent` reads the signing agent from it.
#[test]
fn finish_without_agent_reads_the_agent_from_a_legacy_step_file() {
    let dir = caller();
    let legacy = crate::step_start::Baseline {
        task: "SWG-74".into(),
        baseline: vec![],
        agent: "core-implementer".into(),
    };
    crate::config::write_json(&dir.store().legacy_step_path("me", "s1"), &legacy).unwrap();
    let http = vec![
        (200, item("in-progress")),
        (200, view("open", true)),
        (200, claims(true)),
        (200, claims(true)),
        (200, EVENT),
    ];
    let mut lore = merging(0);
    lore.extend([(0, REVISION_INFO.to_string()), (0, REVISION_DIFF.to_string())]);
    let copy = copy_of(&built_message());
    let git = FakeGit::new(vec![
        Ok(String::new()),
        Ok(String::new()),
        Ok(String::new()),
        Ok(String::new()),
        log_with(&copy),
    ]);
    let ran = run(&dir, &["--co-author", CO], http, lore, &git);
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert_eq!(git.call("commit").unwrap(), expected_commit(&copy));
    assert_eq!(ran.document()["merged"], true);
}

#[test]
fn an_already_merged_rerun_skips_the_merge_and_copies_from_the_recorded_message() {
    let dir = caller();
    let http = vec![(200, item("in-progress")), (200, view("merged", true)), (200, EVENT)];
    let lore = vec![
        info("swg-74", SOURCE, HEAD),
        (0, REVISION_INFO.to_string()),
        on_main(4382),
        (0, REVISION_DIFF.to_string()),
    ];
    let copy = copy_of(&recorded_message());
    let git = FakeGit::new(vec![
        Ok(String::new()),
        Ok(String::new()),
        Ok(String::new()),
        Ok(String::new()),
        log_with(&copy),
    ]);
    let ran = run(&dir, &["--co-author", CO], http, lore, &git);
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert!(
        !ran.lore
            .iter()
            .any(|command| command.starts_with("branch merge") || command == "push"),
        "{:?}",
        ran.lore
    );
    assert_eq!(git.call("commit").unwrap()[3], copy);
    assert!(
        copy.ends_with("Model: sonnet\nCo-Authored-By: Claude X <noreply@anthropic.com>"),
        "{copy}"
    );
    assert_eq!(ran.document()["merged"], false);
    assert_eq!(ran.event()["model"], "sonnet");
}

/// The repository's rule deleted the source branch after the merge: Lore answers `branch info` with not found.
#[test]
fn a_merged_step_whose_branch_is_gone_is_still_copied() {
    let dir = caller();
    let mut merged: Value = serde_json::from_str(view("merged", true)).unwrap();
    merged["merge_request"]["source_deleted_at"] = json!("2026-12-22T01:02:03Z");
    merged["merge_request"]["source_branch_name"] = json!("swg-74");
    let http = vec![(200, item("in-progress")), (200, leak(merged)), (200, EVENT)];
    let lore = vec![
        (crate::lore_steps::LORE_NOT_FOUND, String::new()),
        (0, REVISION_INFO.to_string()),
        on_main(4382),
        (0, REVISION_DIFF.to_string()),
    ];
    let copy = copy_of(&recorded_message());
    let git = FakeGit::new(vec![
        Ok(String::new()),
        Ok(String::new()),
        Ok(String::new()),
        Ok(String::new()),
        log_with(&copy),
    ]);
    let ran = run(&dir, &["--co-author", CO], http, lore, &git);
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert_eq!(git.call("commit").unwrap()[3], copy);
    assert_eq!(ran.document()["merged"], false);
}

#[test]
fn finish_refuses_a_deleted_source_even_with_an_override() {
    let dir = caller();
    let mut open: Value = serde_json::from_str(view("open", false)).unwrap();
    open["merge_request"]["source_deleted_at"] = json!("2026-12-22T01:02:03Z");
    let http = vec![(200, item("in-progress")), (200, leak(open)), (200, claims(true))];
    let ran = run(
        &dir,
        &["--co-author", CO, "--override", "nits"],
        http,
        vec![info("swg-74", SOURCE, HEAD)],
        &FakeGit::new(vec![]),
    );
    assert_eq!(ran.code, 123, "{}", ran.out);
    assert_eq!(ran.document()["state"], "source-deleted", "{}", ran.out);
    assert_eq!(ran.seen.len(), 3, "the reads of the state and nothing else");
    assert_eq!(ran.lore.len(), 1, "{:?}", ran.lore);
}

#[test]
fn an_already_copied_rerun_exits_zero_with_the_sha_and_commits_nothing() {
    let dir = caller();
    let http = vec![(200, item("done")), (200, view("merged", true)), (200, EVENT)];
    let copy = copy_of(&recorded_message());
    let lore = vec![
        info("swg-74", SOURCE, HEAD),
        (0, REVISION_INFO.to_string()),
        (0, REVISION_INFO.to_string()),
    ];
    let git = FakeGit::new(vec![log_with(&copy), log_with(&copy)]);
    let ran = run(&dir, &["--co-author", CO], http, lore, &git);
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert_eq!(git.verbs(), ["log", "log"]);
    let document = ran.document();
    assert_eq!(document["sha"], SHA);
    assert_eq!(document["copied"], false);
    assert_eq!(document["state"], "done");
    assert_eq!(ran.event()["detail"]["sha"], SHA);
}

#[test]
fn a_copy_with_another_message_is_not_taken_for_this_copy() {
    let dir = caller();
    let http = vec![(200, item("in-progress")), (200, view("merged", true)), (200, EVENT)];
    let lore = vec![
        info("swg-74", SOURCE, HEAD),
        (0, REVISION_INFO.to_string()),
        on_main(4382),
        (0, REVISION_DIFF.to_string()),
    ];
    let copy = copy_of(&recorded_message());
    let other = copy.replace("## What changed", "## Something else");
    assert_ne!(other, copy);
    let git = FakeGit::new(vec![
        log_with(&other),
        Ok(String::new()),
        Ok(String::new()),
        Ok(String::new()),
        log_with(&copy),
    ]);
    let ran = run(&dir, &["--co-author", CO], http, lore, &git);
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert_eq!(git.verbs(), ["log", "status", "add", "commit", "log"]);
}

#[test]
fn a_staged_but_uncommitted_copy_is_finished() {
    let dir = caller();
    let http = vec![(200, item("in-progress")), (200, view("merged", true)), (200, EVENT)];
    let lore = vec![
        info("swg-74", SOURCE, HEAD),
        (0, REVISION_INFO.to_string()),
        on_main(4382),
        (0, REVISION_DIFF.to_string()),
    ];
    let copy = copy_of(&recorded_message());
    let staged =
        "M  tools/tracker-cli/src/mr.rs\0M  tools/tracker-cli/src/step.rs\0?? .claude/launch.json\0".to_string();
    let git = FakeGit::new(vec![
        Ok(String::new()),
        Ok(staged),
        Ok(String::new()),
        Ok(String::new()),
        log_with(&copy),
    ]);
    let ran = run(&dir, &["--co-author", CO], http, lore, &git);
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert_eq!(git.verbs(), ["log", "status", "add", "commit", "log"]);
    assert_eq!(git.call("add").unwrap(), expected_add());
}

#[test]
fn a_staged_path_outside_the_merge_refuses_the_copy_with_140() {
    let dir = caller();
    let http = vec![(200, item("in-progress")), (200, view("merged", true))];
    let lore = vec![
        info("swg-74", SOURCE, HEAD),
        (0, REVISION_INFO.to_string()),
        on_main(4382),
        (0, REVISION_DIFF.to_string()),
    ];
    let staged = "M  tools/tracker-cli/src/mr.rs\0A  docs/foreign.md\0R  new.md\0old.md\0".to_string();
    let git = FakeGit::new(vec![Ok(String::new()), Ok(staged)]);
    let ran = run(&dir, &["--co-author", CO], http, lore, &git);
    assert_eq!(ran.code, 140, "{}", ran.out);
    assert_eq!(git.verbs(), ["log", "status"]);
    let document = ran.document();
    assert_eq!(document["state"], "staged-outside");
    let message = document["error"]["message"].as_str().unwrap();
    assert!(message.contains("docs/foreign.md, new.md, old.md"), "{message}");
}

#[test]
fn a_working_copy_behind_the_merge_refuses_the_copy() {
    let dir = caller();
    let http = vec![(200, item("in-progress")), (200, view("merged", true))];
    let lore = vec![
        info("swg-74", SOURCE, HEAD),
        (0, REVISION_INFO.to_string()),
        on_main(4381),
    ];
    let git = FakeGit::new(vec![Ok(String::new())]);
    let ran = run(&dir, &["--co-author", CO], http, lore, &git);
    assert_eq!(ran.code, 111, "{}", ran.out);
    assert_eq!(ran.document()["state"], "behind-merge");
    assert_eq!(ran.document()["next"], "tracker lore -- sync main@LATEST");
    assert_eq!(git.verbs(), ["log"]);
}

#[test]
fn a_working_copy_after_the_merge_refuses_the_copy_and_names_the_merge_revision() {
    let dir = caller();
    let http = vec![(200, item("in-progress")), (200, view("merged", true))];
    let lore = vec![
        info("swg-74", SOURCE, HEAD),
        (0, REVISION_INFO.to_string()),
        on_branch(MAIN, "trunk", 4383),
    ];
    let git = FakeGit::new(vec![Ok(String::new())]);
    let ran = run(&dir, &["--co-author", CO], http, lore, &git);
    assert_eq!(ran.code, 111, "{}", ran.out);
    let document = ran.document();
    assert_eq!(document["state"], "after-merge");
    assert_eq!(document["next"], "tracker lore -- sync trunk@4382");
    assert_eq!(git.verbs(), ["log"]);
}

#[test]
fn a_working_copy_on_another_branch_switches_to_the_target_by_name() {
    let dir = caller();
    let http = vec![(200, item("in-progress")), (200, view("merged", true))];
    let lore = vec![
        info("swg-74", SOURCE, HEAD),
        (0, REVISION_INFO.to_string()),
        on_branch(SOURCE, "swg-74", 4385),
        info("trunk", MAIN, MERGE),
    ];
    let git = FakeGit::new(vec![Ok(String::new())]);
    let ran = run(&dir, &["--co-author", CO], http, lore, &git);
    assert_eq!(ran.code, 111, "{}", ran.out);
    let document = ran.document();
    assert_eq!(document["state"], "wrong-branch");
    assert_eq!(document["next"], "tracker lore -- branch switch trunk");
    assert_eq!(ran.lore[3], format!("branch info {MAIN}"), "{:?}", ran.lore);
}

#[test]
fn a_revision_that_is_not_the_merge_of_the_source_is_not_copied() {
    let not_merge = REVISION_INFO.replace("\"data\":\"Merge swg-74:", "\"data\":\"Sync main:");
    let other_head = REVISION_INFO.replace(&format!("\"{HEAD}\"]"), &format!("\"{BEFORE}\"]"));
    assert_ne!(not_merge, REVISION_INFO);
    assert_ne!(other_head, REVISION_INFO);
    for recorded in [not_merge, other_head] {
        let dir = caller();
        let http = vec![(200, item("in-progress")), (200, view("merged", true))];
        let git = FakeGit::new(vec![]);
        let ran = run(
            &dir,
            &["--co-author", CO],
            http,
            vec![info("swg-74", SOURCE, HEAD), (0, recorded)],
            &git,
        );
        assert_eq!(ran.code, 1, "{}", ran.out);
        assert!(
            ran.document()["error"]["message"]
                .as_str()
                .unwrap()
                .contains("is not the merge"),
            "{}",
            ran.out
        );
        assert!(git.verbs().is_empty(), "{:?}", git.verbs());
    }
}

#[test]
fn a_description_git_would_clean_is_committed_verbatim_and_found_in_the_cleaned_log() {
    let dir = caller();
    let description = "A hard break  \nthen text.\n\n\nAfter two blank lines.\n\nCloses SWG-74";
    let http = vec![
        (200, item("in-progress")),
        (200, view_describing("open", true, description)),
        (200, claims(true)),
        (200, claims(true)),
        (200, EVENT),
    ];
    let mut lore = merging(0);
    lore.extend([(0, REVISION_INFO.to_string()), (0, REVISION_DIFF.to_string())]);
    let copy = copy_of(&format!(
        "Merge swg-74: feat(x): add x (plan step 6)\n\n{description}\n\nTask: SWG-74\nAgent: core-implementer\nModel: claude-x"
    ));
    let stored = "Merge swg-74: feat(x): add x (plan step 6)\n\nA hard break\nthen text.\n\nAfter two blank lines.\n\nCloses SWG-74\n\nTask: SWG-74\nAgent: core-implementer\nModel: claude-x\nCo-Authored-By: Claude X <noreply@anthropic.com>";
    let git = FakeGit::new(vec![
        Ok(String::new()),
        Ok(String::new()),
        Ok(String::new()),
        Ok(String::new()),
        log_with(stored),
    ]);
    let ran = run(&dir, &FLAGS, http, lore, &git);
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert_eq!(git.call("commit").unwrap(), expected_commit(&copy));
    assert_eq!(ran.document()["sha"], SHA);
}

#[test]
fn a_push_refused_because_main_moved_is_132_with_the_recovery_and_no_sync_after_the_push() {
    let dir = caller();
    let http = vec![
        (200, item("in-progress")),
        (200, view("open", true)),
        (200, claims(true)),
        (200, claims(true)),
    ];
    let git = FakeGit::new(vec![]);
    let mut lore = merging(41);
    lore.push(info("trunk", MAIN, MERGE));
    let ran = run(&dir, &FLAGS, http, lore, &git);
    assert_eq!(ran.code, 132, "{}", ran.out);
    let document = ran.document();
    assert_eq!(document["state"], "push-refused");
    assert_eq!(document["next"], "tracker lore -- sync trunk@LATEST");
    assert!(
        !ran.lore
            .iter()
            .skip_while(|command| *command != "push")
            .any(|command| command.starts_with("sync")),
        "{:?}",
        ran.lore
    );
    assert!(git.verbs().is_empty());
}

#[test]
fn another_push_failure_is_1_with_the_lore_code() {
    let dir = caller();
    let http = vec![
        (200, item("in-progress")),
        (200, view("open", true)),
        (200, claims(true)),
        (200, claims(true)),
    ];
    let ran = run(&dir, &FLAGS, http, merging(30), &FakeGit::new(vec![]));
    assert_eq!(ran.code, 1, "{}", ran.out);
    assert!(
        ran.document()["error"]["message"].as_str().unwrap().contains("30"),
        "{}",
        ran.out
    );
}

#[test]
fn a_merge_leaving_main_unchanged_is_130() {
    let dir = caller();
    let http = vec![
        (200, item("in-progress")),
        (200, view("open", true)),
        (200, claims(true)),
        (200, claims(true)),
    ];
    let mut lore = merging(0);
    lore.truncate(6);
    lore.push(info("main", MAIN, BEFORE));
    let ran = run(&dir, &FLAGS, http, lore, &FakeGit::new(vec![]));
    assert_eq!(ran.code, 130, "{}", ran.out);
    assert_eq!(ran.document()["state"], "merge-conflict");
    let message = ran.document()["error"]["message"].as_str().unwrap().to_string();
    assert!(
        message.contains("stop and report") && !message.contains("resolve them"),
        "{message}"
    );
    assert!(!ran.lore.contains(&"push".to_string()), "{:?}", ran.lore);
}

#[test]
fn without_a_live_claim_of_its_own_finish_refuses_the_merge_with_114() {
    let dir = caller();
    let http = vec![
        (200, item("in-progress")),
        (200, view("open", true)),
        (200, claims(true)),
        (200, claims(false)),
    ];
    let ran = run(
        &dir,
        &FLAGS,
        http,
        vec![info("swg-74", SOURCE, HEAD)],
        &FakeGit::new(vec![]),
    );
    assert_eq!(ran.code, 114, "{}", ran.out);
    assert_eq!(ran.lore.len(), 1, "{:?}", ran.lore);
}

#[test]
fn a_blocked_request_merges_only_with_override() {
    let dir = caller();
    let http = vec![
        (200, item("in-progress")),
        (200, view("open", false)),
        (200, claims(true)),
    ];
    let ran = run(
        &dir,
        &["--co-author", CO],
        http,
        vec![info("swg-74", SOURCE, HEAD)],
        &FakeGit::new(vec![]),
    );
    assert_eq!(ran.code, 120, "{}", ran.out);
    assert_eq!(ran.lore.len(), 1, "{:?}", ran.lore);
}

/// The blocked request with the required check `build` never reported.
fn view_waiting(review_blocked: bool) -> &'static str {
    let mut view: Value = serde_json::from_str(view("open", false)).unwrap();
    view["review_blocked"] = json!(review_blocked);
    view["required_checks"] = json!(["build"]);
    view["statuses"] = json!([]);
    leak(view)
}

#[test]
fn override_against_a_blocking_check_is_refused_before_any_write() {
    for (flags, review_blocked, code) in [
        (&["--co-author", CO][..], false, 124),
        (&["--co-author", CO, "--override", "nits"][..], false, 124),
        // Without --override the review comes first.
        (&["--co-author", CO][..], true, 120),
        (&["--co-author", CO, "--override", "nits"][..], true, 124),
    ] {
        let dir = caller();
        let http = vec![
            (200, item("in-progress")),
            (200, view_waiting(review_blocked)),
            (200, claims(true)),
        ];
        let ran = run(
            &dir,
            flags,
            http,
            vec![info("swg-74", SOURCE, HEAD)],
            &FakeGit::new(vec![]),
        );
        assert_eq!(ran.code, code, "{}", ran.out);
        assert_eq!(ran.seen.len(), 3, "the reads of the state and nothing else");
        assert_eq!(ran.lore.len(), 1, "{:?}", ran.lore);
        assert_eq!(ran.document()["next"], Value::Null, "{}", ran.out);
        if flags.contains(&"--override") {
            assert!(
                ran.out.contains("does not lift a required check: build (missing)"),
                "{}",
                ran.out
            );
        }
    }
}

#[test]
fn finish_needs_a_co_author() {
    let dir = caller();
    let ran = run(&dir, &[], vec![], vec![], &FakeGit::new(vec![]));
    assert_eq!(ran.code, 2, "{}", ran.out);
}

#[test]
fn the_recorded_revision_diff_gives_the_merge_files() {
    let runner = Scripted::new(vec![(0, REVISION_DIFF.to_string())]);
    let steps = LoreSteps {
        runner: &runner,
        program: "lore".into(),
        token: Some("t".into()),
        dir: None,
    };
    assert_eq!(revision_paths(&steps, BEFORE, MERGE).unwrap(), PATHS);
}

#[test]
fn a_revision_diff_entry_it_cannot_read_stops_the_copy() {
    let line = json!({ "tagName": "revisionDiffFile", "data": { "path": "a.rs", "action": "keep" } });
    let output = format!("{line}\n{}", json!({ "tagName": "complete", "data": { "status": 0 } }));
    let runner = Scripted::new(vec![(0, output)]);
    let steps = LoreSteps {
        runner: &runner,
        program: "lore".into(),
        token: Some("t".into()),
        dir: None,
    };
    assert!(revision_paths(&steps, BEFORE, MERGE).is_err());
}

#[path = "step_finish_slot_tests.rs"]
mod slot;
