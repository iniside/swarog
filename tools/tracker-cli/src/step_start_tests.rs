use std::path::PathBuf;

use serde_json::Value;

use super::start;
use crate::auth::{self, Tokens};
use crate::claims::{ClaimFile, Held};
use crate::config::{write_json, Env, Settings};
use crate::slots::{SlotLease, SlotState};
use crate::step_start::Baseline;
use crate::test_support::{profile, stub, Scripted, Seen, TempDir};
use crate::{args, report, Ctx};

const SCAN: &str = include_str!("../tests/data/lore_status_scan.jsonl");
const BRANCH_ID: &str = "01a27bcc1e8f764995b33c17f20004a2";
const CLAIM: &str =
    r#"{"token":"tok-1","item":{"key":"SWG-7","claim_expires_at":"2999-01-01T00:00:00Z","claimed_for":""}}"#;
const EVENT: &str = r#"{"id":1}"#;

/// The recorded scan of this working copy (branch main, six untracked paths), moved to `branch`.
fn scan_on(branch: &str) -> (i32, String) {
    (
        0,
        SCAN.replace("\"branchName\":\"main\"", &format!("\"branchName\":\"{branch}\"")),
    )
}

fn scan() -> (i32, String) {
    scan_on("main")
}

/// The recorded scan with its first file staged.
fn staged_scan(branch: &str) -> (i32, String) {
    let (code, text) = scan_on(branch);
    (code, text.replacen("\"flagStaged\":false", "\"flagStaged\":true", 1))
}

fn missing() -> (i32, String) {
    (79, String::new())
}

fn exists() -> (i32, String) {
    (0, format!("Branch swg-7\n  ID: {BRANCH_ID}\n  Latest: r1\n"))
}

fn ok() -> (i32, String) {
    (0, String::new())
}

fn caller(base: &str) -> TempDir {
    let dir = TempDir::new();
    let store = dir.store();
    let mut me = profile(base);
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

struct Ran {
    code: i32,
    out: String,
    err: String,
    seen: Vec<Seen>,
    commands: Vec<String>,
    dirs: Vec<Option<PathBuf>>,
}

fn run_with(dir: &TempDir, flags: &[&str], http: Vec<(u16, &'static str)>, lore: Vec<(i32, String)>) -> Ran {
    run_key(dir, "SWG-7", flags, http, lore)
}

fn run_key(dir: &TempDir, key: &str, flags: &[&str], http: Vec<(u16, &'static str)>, lore: Vec<(i32, String)>) -> Ran {
    run_env(dir, key, flags, &[], true, http, lore)
}

fn run_env(
    dir: &TempDir,
    key: &str,
    flags: &[&str],
    extra: &[(&str, &str)],
    json: bool,
    http: Vec<(u16, &'static str)>,
    lore: Vec<(i32, String)>,
) -> Ran {
    let (base, seen) = stub(http);
    let mut me = dir.store().profile("me").unwrap().unwrap();
    me.gateway = base;
    dir.store().save_profile("me", &me).unwrap();
    let mut argv: Vec<String> = vec!["step".into(), "start".into(), key.into()];
    argv.extend(flags.iter().map(|flag| flag.to_string()));
    let parsed = args::parse(&argv).unwrap();
    let mut pairs = vec![
        ("TRACKER_CONFIG_DIR", dir.path.to_str().unwrap()),
        ("TRACKER_SESSION_ID", "s1"),
    ];
    pairs.extend_from_slice(extra);
    let env = Env::from_pairs(&pairs);
    let ctx = Ctx {
        env: &env,
        json,
        profile: None,
        session: None,
        config_dir: None,
    };
    let words: Vec<&str> = parsed.words.iter().map(String::as_str).collect();
    let runner = Scripted::new(lore);
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = match start(&ctx, &parsed, &words[2..], &mut out, &mut err, &runner) {
        Ok(()) => 0,
        Err(fail) => report(&fail, true, &mut out, &mut err),
    };
    Ran {
        code,
        out: String::from_utf8(out).unwrap(),
        err: String::from_utf8(err).unwrap(),
        seen: seen.try_iter().collect(),
        commands: runner.commands(),
        dirs: runner.dirs(),
    }
}

const FLAGS: [&str; 4] = ["--agent", "core-implementer", "--model", "claude-x"];

fn run(dir: &TempDir, http: Vec<(u16, &'static str)>, lore: Vec<(i32, String)>) -> Ran {
    run_with(dir, &FLAGS, http, lore)
}

fn fresh(http: Vec<(u16, &'static str)>, lore: Vec<(i32, String)>) -> (TempDir, Ran) {
    let dir = caller("http://unused");
    let ran = run(&dir, http, lore);
    (dir, ran)
}

fn document(ran: &Ran) -> Value {
    serde_json::from_str(ran.out.trim()).unwrap_or_else(|err| panic!("{err}: {}{}", ran.out, ran.err))
}

fn baseline_text(dir: &TempDir) -> String {
    task_baseline_text(dir, "SWG-7")
}

/// Session s1's step file for `task`.
fn task_baseline_text(dir: &TempDir, task: &str) -> String {
    std::fs::read_to_string(dir.store().step_path("me", "s1", task)).unwrap_or_default()
}

fn requests(ran: &Ran) -> Vec<&str> {
    ran.seen.iter().map(|seen| seen.line.as_str()).collect()
}

#[test]
fn a_clean_start_claims_branches_switches_and_logs_the_event() {
    let (dir, ran) = fresh(vec![(200, CLAIM), (200, EVENT)], vec![scan(), missing(), ok(), ok()]);
    assert_eq!(ran.code, 0, "{}{}", ran.out, ran.err);
    assert_eq!(
        ran.commands,
        [
            "--json status --scan",
            "branch info swg-7",
            "branch create swg-7",
            "branch switch swg-7"
        ]
    );
    assert_eq!(
        requests(&ran),
        [
            "POST /tracker/items/SWG-7/claim HTTP/1.1",
            "POST /tracker/items/SWG-7/step-events HTTP/1.1"
        ]
    );
    let claim: Value = serde_json::from_str(&ran.seen[0].body).unwrap();
    assert_eq!(claim["model"], "claude-x");
    let event: Value = serde_json::from_str(&ran.seen[1].body).unwrap();
    assert_eq!(event["command"], "start");
    assert_eq!(event["exit_code"], 0);
    assert_eq!(event["model"], "claude-x");
    assert_eq!(event["detail"]["agent"], "core-implementer");
    assert_eq!(event["detail"]["branch"], "swg-7");
    let document = document(&ran);
    assert_eq!(document["state"], "in-progress");
    assert_eq!(document["next"], "tracker step submit SWG-7");
    assert!(baseline_text(&dir).contains("tools/verifyctl/tests/fixture/"));
}

#[test]
fn untracked_and_modified_files_become_the_baseline_instead_of_a_refusal() {
    let modified = scan().1.replacen("\"action\":\"add\"", "\"action\":\"modify\"", 1);
    let (dir, ran) = fresh(
        vec![(200, CLAIM), (200, EVENT)],
        vec![(0, modified), missing(), ok(), ok()],
    );
    assert_eq!(ran.code, 0, "{}{}", ran.out, ran.err);
    let expected = [
        ".claude/launch.json",
        "experiments/jvm-quarkus-sketch/.kotlin/",
        ".claude/hooks/__pycache__/git_safety_hook.cpython-314.pyc",
        "experiments/jvm-quarkus-sketch/.kotlin/sessions/",
        "docs/plans/2026-12-14-0918-lore-to-lorehub-rename-plan.md",
        "tools/verifyctl/tests/fixture/",
    ];
    assert_eq!(paths_of(&baseline_text(&dir)), expected);
    assert_eq!(document(&ran)["baseline"], serde_json::json!(expected));
}

fn paths_of(text: &str) -> Vec<String> {
    let value: Value = serde_json::from_str(text).unwrap();
    value["baseline"]
        .as_array()
        .unwrap()
        .iter()
        .map(|path| path.as_str().unwrap().to_string())
        .collect()
}

#[test]
fn staged_changes_are_refused_with_110_before_any_claim_or_baseline() {
    let (dir, ran) = fresh(vec![], vec![staged_scan("main")]);
    assert_eq!(ran.code, 110, "{}{}", ran.out, ran.err);
    assert_eq!(document(&ran)["state"], "staged-changes");
    assert!(document(&ran)["next"].is_null());
    assert_eq!(ran.commands, ["--json status --scan"]);
    assert!(ran.seen.is_empty());
    assert_eq!(baseline_text(&dir), "");
}

#[test]
fn a_working_copy_on_another_branch_is_refused_with_111() {
    let (dir, ran) = fresh(vec![], vec![scan_on("swg-3")]);
    assert_eq!(ran.code, 111, "{}{}", ran.out, ran.err);
    assert_eq!(document(&ran)["state"], "wrong-branch");
    assert!(document(&ran)["error"]["message"].as_str().unwrap().contains("swg-3"));
    assert_eq!(ran.commands, ["--json status --scan"]);
    assert_eq!(baseline_text(&dir), "");
}

#[test]
fn agent_and_model_are_required() {
    let dir = caller("http://unused");
    for flags in [
        &["--model", "claude-x"][..],
        &["--agent", "core-implementer"][..],
        &["--agent", " ", "--model", "claude-x"][..],
    ] {
        let ran = run_with(&dir, flags, vec![], vec![]);
        assert_eq!(ran.code, 2, "{flags:?}: {}{}", ran.out, ran.err);
        assert!(ran.commands.is_empty());
    }
}

#[test]
fn a_scan_it_cannot_read_is_refused() {
    let no_complete: String = scan()
        .1
        .lines()
        .filter(|line| !line.contains("\"complete\""))
        .collect::<Vec<_>>()
        .join("\n");
    let no_branch: String = scan()
        .1
        .lines()
        .filter(|line| !line.contains("repositoryStatusRevision"))
        .collect::<Vec<_>>()
        .join("\n");
    for text in [
        "not json at all\n".to_string(),
        no_complete,
        no_branch,
        "{\"tagName\":\"complete\",\"data\":{\"status\":3}}\n".to_string(),
    ] {
        let (dir, ran) = fresh(vec![], vec![(0, text.clone())]);
        assert_eq!(ran.code, 1, "{text:.60}: {}{}", ran.out, ran.err);
        assert!(ran.out.contains("unreadable"), "{}", ran.out);
        assert_eq!(baseline_text(&dir), "");
    }
}

#[test]
fn a_failing_lore_status_is_exit_1_with_lores_code_in_the_message() {
    let (_dir, ran) = fresh(vec![], vec![(79, String::new())]);
    assert_eq!(ran.code, 1);
    assert!(ran.out.contains("exited 79"), "{}", ran.out);
}

#[test]
fn a_claim_held_by_someone_else_is_refused_with_114_and_no_branch() {
    let (dir, ran) = fresh(vec![(409, "tracker: the item holds an unlapsed claim")], vec![scan()]);
    assert_eq!(ran.code, 114, "{}{}", ran.out, ran.err);
    assert_eq!(document(&ran)["state"], "claimed-by-other");
    assert!(ran.out.contains("unlapsed claim"));
    assert_eq!(ran.commands, ["--json status --scan"]);
    assert!(baseline_text(&dir).contains("launch.json"));
}

#[test]
fn a_failing_lore_branch_create_is_exit_1_and_the_rerun_keeps_the_claim_and_the_first_baseline() {
    let (dir, first) = fresh(vec![(200, CLAIM)], vec![scan(), missing(), (5, String::new())]);
    assert_eq!(first.code, 1, "{}{}", first.out, first.err);
    assert!(
        first.out.contains("lore branch create swg-7` exited 5"),
        "{}",
        first.out
    );
    let saved = baseline_text(&dir);
    assert!(saved.contains("launch.json"));

    let lighter: String = scan()
        .1
        .lines()
        .filter(|line| !line.contains("launch.json"))
        .collect::<Vec<_>>()
        .join("\n");
    let second = run(&dir, vec![(200, EVENT)], vec![(0, lighter), missing(), ok(), ok()]);
    assert_eq!(second.code, 0, "{}{}", second.out, second.err);
    assert_eq!(requests(&second), ["POST /tracker/items/SWG-7/step-events HTTP/1.1"]);
    assert_eq!(
        second.commands,
        [
            "--json status --scan",
            "branch info swg-7",
            "branch create swg-7",
            "branch switch swg-7"
        ]
    );
    assert_eq!(baseline_text(&dir), saved);
    assert!(document(&second)["baseline"]
        .as_array()
        .unwrap()
        .iter()
        .any(|path| path == ".claude/launch.json"));
    assert_eq!(document(&second)["claimed"], false);
}

#[test]
fn a_rerun_after_the_branch_create_reuses_the_branch_and_switches() {
    let (dir, first) = fresh(vec![(200, CLAIM)], vec![scan(), missing(), ok(), (7, String::new())]);
    assert_eq!(first.code, 1, "{}{}", first.out, first.err);
    let second = run(&dir, vec![(200, EVENT)], vec![scan(), exists(), ok()]);
    assert_eq!(second.code, 0, "{}{}", second.out, second.err);
    assert_eq!(
        second.commands,
        ["--json status --scan", "branch info swg-7", "branch switch swg-7"]
    );
}

#[test]
fn a_rerun_on_the_task_branch_creates_and_switches_nothing_and_ignores_staged_work() {
    let (dir, first) = fresh(vec![(200, CLAIM), (200, EVENT)], vec![scan(), missing(), ok(), ok()]);
    assert_eq!(first.code, 0, "{}{}", first.out, first.err);
    let second = run(&dir, vec![(200, EVENT)], vec![staged_scan("swg-7"), exists()]);
    assert_eq!(second.code, 0, "{}{}", second.out, second.err);
    assert_eq!(second.commands, ["--json status --scan", "branch info swg-7"]);
}

#[test]
fn a_start_for_another_task_takes_a_fresh_baseline_beside_the_first_and_a_rerun_keeps_its_own() {
    let (dir, first) = fresh(vec![(200, CLAIM), (200, EVENT)], vec![scan(), missing(), ok(), ok()]);
    assert_eq!(first.code, 0, "{}{}", first.out, first.err);
    let lighter: String = scan()
        .1
        .lines()
        .filter(|line| !line.contains("launch.json"))
        .collect::<Vec<_>>()
        .join("\n");
    let claim8 = CLAIM.replace("SWG-7", "SWG-8");
    let claim8: &'static str = Box::leak(claim8.into_boxed_str());
    let other = run_key(
        &dir,
        "SWG-8",
        &FLAGS,
        vec![(200, claim8), (200, EVENT)],
        vec![(0, lighter.clone()), missing(), ok(), ok()],
    );
    assert_eq!(other.code, 0, "{}{}", other.out, other.err);
    let saved = task_baseline_text(&dir, "SWG-8");
    assert!(!saved.contains("launch.json") && saved.contains("SWG-8"), "{saved}");
    // SWG-438: the second task's start leaves the first task's baseline, so its submit still finds it.
    let first_saved = baseline_text(&dir);
    assert!(
        first_saved.contains("launch.json") && first_saved.contains("SWG-7"),
        "{first_saved}"
    );
    assert_ne!(first_saved, saved);
    let again = run_key(&dir, "SWG-8", &FLAGS, vec![(200, EVENT)], vec![scan(), exists(), ok()]);
    assert_eq!(again.code, 0, "{}{}", again.out, again.err);
    assert_eq!(task_baseline_text(&dir, "SWG-8"), saved);
    assert_eq!(baseline_text(&dir), first_saved);
}

#[test]
fn the_task_key_names_one_file_whatever_its_case() {
    let dir = caller("http://unused");
    assert_eq!(
        dir.store().step_path("me", "s1", "swg-7"),
        dir.store().step_path("me", "s1", "SWG-7")
    );
    assert!(dir.store().step_path("me", "s1", "swg-7").ends_with("s1/SWG-7.json"));
}

#[test]
fn the_task_branch_with_uncommitted_work_and_no_baseline_of_this_task_is_refused_with_110() {
    let dir = caller("http://unused");
    let ran = run(&dir, vec![], vec![scan_on("swg-7")]);
    assert_eq!(ran.code, 110, "{}{}", ran.out, ran.err);
    assert_eq!(document(&ran)["state"], "uncommitted-work");
    assert!(ran.out.contains("no baseline"), "{}", ran.out);
    assert_eq!(ran.commands, ["--json status --scan"]);
    assert!(ran.seen.is_empty());
    assert_eq!(baseline_text(&dir), "");
}

#[test]
fn never_paths_on_the_task_branch_are_no_uncommitted_work() {
    let dir = caller("http://unused");
    let (_, text) = scan_on("swg-7");
    let only_never: String = text
        .lines()
        .filter(|line| !line.contains("repositoryStatusFile") || line.contains(".pyc") || line.contains("launch.json"))
        .collect::<Vec<_>>()
        .join("\n");
    let ran = run(&dir, vec![(200, CLAIM), (200, EVENT)], vec![(0, only_never), exists()]);
    assert_eq!(ran.code, 0, "{}{}", ran.out, ran.err);
    assert_eq!(ran.commands, ["--json status --scan", "branch info swg-7"]);
    let saved = baseline_text(&dir);
    assert!(
        saved.contains("launch.json") && saved.contains("core-implementer"),
        "{saved}"
    );
}

#[test]
fn a_failed_event_record_warns_and_keeps_the_exit_code() {
    let (_dir, ran) = fresh(vec![(200, CLAIM), (500, "boom")], vec![scan(), missing(), ok(), ok()]);
    assert_eq!(ran.code, 0, "{}{}", ran.out, ran.err);
    assert!(ran.err.contains("warning") && ran.err.contains("boom"), "{}", ran.err);
}

/// Another session's step file for `task` and, when `lease`, its live lease on it.
fn other_session(dir: &TempDir, session: &str, task: &str, paths: &[&str], lease: bool) {
    let baseline = Baseline {
        task: task.into(),
        baseline: paths.iter().map(|path| path.to_string()).collect(),
        agent: "core-implementer".into(),
    };
    write_json(&dir.store().step_path("me", session, task), &baseline).unwrap();
    if lease {
        let held = Held {
            key: task.into(),
            token: format!("tok-{session}"),
            expires_at: 32_503_680_000,
        };
        write_json(
            &dir.store().claim_path("me", session),
            &ClaimFile { claims: vec![held] },
        )
        .unwrap();
    }
}

/// A step file in the layout of older binaries, `steps/me/<session>.json`, naming `task`.
fn legacy_step(dir: &TempDir, session: &str, task: &str, paths: &[&str]) {
    let baseline = Baseline {
        task: task.into(),
        baseline: paths.iter().map(|path| path.to_string()).collect(),
        agent: "core-implementer".into(),
    };
    write_json(&dir.store().legacy_step_path("me", session), &baseline).unwrap();
}

/// This session's live lease on `task`.
fn own_claim(dir: &TempDir, task: &str) {
    let held = Held {
        key: task.into(),
        token: "tok-s1".into(),
        expires_at: 32_503_680_000,
    };
    write_json(&dir.store().claim_path("me", "s1"), &ClaimFile { claims: vec![held] }).unwrap();
}

#[test]
fn a_rerun_reads_this_sessions_legacy_step_file_and_writes_no_per_task_file() {
    let dir = caller("http://unused");
    legacy_step(&dir, "s1", "SWG-7", &["legacy.md"]);
    own_claim(&dir, "SWG-7");
    // On the task branch with uncommitted work: without the legacy baseline this is the 110 refusal.
    let ran = run(&dir, vec![(200, EVENT)], vec![scan_on("swg-7"), exists()]);
    assert_eq!(ran.code, 0, "{}{}", ran.out, ran.err);
    let document = document(&ran);
    assert_eq!(document["adopted"], false);
    assert_eq!(document["baseline"], serde_json::json!(["legacy.md"]));
    assert!(dir.store().legacy_step_path("me", "s1").exists());
    assert_eq!(baseline_text(&dir), "", "no migration");
}

#[test]
fn a_per_task_file_wins_over_the_legacy_file_of_the_same_task() {
    let dir = caller("http://unused");
    legacy_step(&dir, "s1", "SWG-7", &["legacy.md"]);
    let own = Baseline {
        task: "SWG-7".into(),
        baseline: vec!["per-task.md".into()],
        agent: "core-implementer".into(),
    };
    write_json(&dir.store().step_path("me", "s1", "SWG-7"), &own).unwrap();
    own_claim(&dir, "SWG-7");
    let ran = run(&dir, vec![(200, EVENT)], vec![scan_on("swg-7"), exists()]);
    assert_eq!(ran.code, 0, "{}{}", ran.out, ran.err);
    assert_eq!(document(&ran)["baseline"], serde_json::json!(["per-task.md"]));
}

#[test]
fn a_legacy_file_naming_another_task_is_not_this_tasks_baseline() {
    let dir = caller("http://unused");
    legacy_step(&dir, "s1", "SWG-8", &["other-task.md"]);
    let ran = run(&dir, vec![], vec![scan_on("swg-7")]);
    assert_eq!(ran.code, 110, "{}{}", ran.out, ran.err);
    assert_eq!(document(&ran)["state"], "uncommitted-work");
    assert!(dir.store().legacy_step_path("me", "s1").exists());
}

#[test]
fn adoption_from_another_sessions_legacy_file_moves_it_to_the_per_task_path() {
    let dir = caller("http://unused");
    legacy_step(&dir, "s0", "SWG-7", &["only-this.md"]);
    other_session(&dir, "s0", "SWG-8", &["other-task.md"], false);
    let held = Held {
        key: "SWG-7".into(),
        token: "tok-s0".into(),
        expires_at: 32_503_680_000,
    };
    write_json(&dir.store().claim_path("me", "s0"), &ClaimFile { claims: vec![held] }).unwrap();
    let ran = run(&dir, vec![(200, EVENT)], vec![scan_on("swg-7"), exists()]);
    assert_eq!(ran.code, 0, "{}{}", ran.out, ran.err);
    assert_eq!(document(&ran)["adopted"], true);
    assert_eq!(paths_of(&baseline_text(&dir)), ["only-this.md"]);
    assert!(
        !dir.store().legacy_step_path("me", "s0").exists(),
        "the legacy file moved"
    );
    assert!(
        dir.store().step_path("me", "s0", "SWG-8").exists(),
        "the other task stays"
    );
}

#[test]
fn a_new_session_adopts_the_other_sessions_baseline_and_lease_and_continues_as_a_rerun() {
    let dir = caller("http://unused");
    other_session(&dir, "s0", "SWG-7", &["only-this.md"], true);
    // On the task branch with uncommitted work: without the adopted baseline this is the 110 refusal.
    let ran = run(&dir, vec![(200, EVENT)], vec![scan_on("swg-7"), exists()]);
    assert_eq!(ran.code, 0, "{}{}", ran.out, ran.err);
    assert_eq!(
        requests(&ran),
        ["POST /tracker/items/SWG-7/step-events HTTP/1.1"],
        "no second claim"
    );
    assert_eq!(ran.commands, ["--json status --scan", "branch info swg-7"]);
    let document = document(&ran);
    assert_eq!(document["adopted"], true);
    assert_eq!(document["claimed"], false);
    assert_eq!(document["baseline"], serde_json::json!(["only-this.md"]));
    assert_eq!(paths_of(&baseline_text(&dir)), ["only-this.md"]);
    assert!(!dir.store().step_path("me", "s0", "SWG-7").exists(), "the file moved");
    let moved = crate::claims::load(&dir.store().claim_path("me", "s1")).unwrap();
    assert_eq!(moved.claims.len(), 1);
    assert_eq!(moved.claims[0].token, "tok-s0");
    assert!(crate::claims::load(&dir.store().claim_path("me", "s0"))
        .unwrap()
        .claims
        .is_empty());
}

#[test]
fn on_main_another_sessions_file_is_not_adopted_and_a_fresh_baseline_is_saved() {
    let dir = caller("http://unused");
    other_session(&dir, "s0", "SWG-7", &["stale.md"], true);
    let ran = run(
        &dir,
        vec![(200, CLAIM), (200, EVENT)],
        vec![scan(), missing(), ok(), ok()],
    );
    assert_eq!(ran.code, 0, "{}{}", ran.out, ran.err);
    assert_eq!(document(&ran)["adopted"], false);
    assert!(baseline_text(&dir).contains("launch.json") && !baseline_text(&dir).contains("stale.md"));
    assert!(
        dir.store().step_path("me", "s0", "SWG-7").exists(),
        "the old file stays"
    );
}

#[test]
fn the_newest_of_several_other_sessions_files_is_adopted() {
    let dir = caller("http://unused");
    other_session(&dir, "s2", "SWG-7", &["older.md"], false);
    std::thread::sleep(std::time::Duration::from_millis(50));
    other_session(&dir, "s0", "SWG-7", &["newer.md"], true);
    let ran = run(&dir, vec![(200, EVENT)], vec![scan_on("swg-7"), exists()]);
    assert_eq!(ran.code, 0, "{}{}", ran.out, ran.err);
    assert_eq!(paths_of(&baseline_text(&dir)), ["newer.md"]);
    assert!(
        dir.store().step_path("me", "s2", "SWG-7").exists(),
        "the older file stays"
    );
}

#[test]
fn a_step_file_for_another_task_is_not_adopted() {
    let dir = caller("http://unused");
    other_session(&dir, "s0", "SWG-8", &["other-task.md"], true);
    let ran = run(
        &dir,
        vec![(200, CLAIM), (200, EVENT)],
        vec![scan(), missing(), ok(), ok()],
    );
    assert_eq!(ran.code, 0, "{}{}", ran.out, ran.err);
    assert_eq!(document(&ran)["adopted"], false);
    assert!(baseline_text(&dir).contains("launch.json") && !baseline_text(&dir).contains("other-task.md"));
    assert!(dir.store().step_path("me", "s0", "SWG-8").exists());
}

fn slot_env(dir: &TempDir) -> [(String, String); 3] {
    [
        ("TRACKER_SLOT_ROOT".into(), dir.path.join("work").display().to_string()),
        (
            "TRACKER_SLOT_STORE".into(),
            dir.path.join("stores").display().to_string(),
        ),
        ("TRACKER_SLOT_REMOTE".into(), "lore://example/swarog".into()),
    ]
}

fn run_slot(dir: &TempDir, json: bool, http: Vec<(u16, &'static str)>, lore: Vec<(i32, String)>) -> Ran {
    run_slot_with(dir, &FLAGS, json, http, lore)
}

fn run_slot_with(
    dir: &TempDir,
    flags: &[&str],
    json: bool,
    http: Vec<(u16, &'static str)>,
    lore: Vec<(i32, String)>,
) -> Ran {
    let env = slot_env(dir);
    let pairs: Vec<(&str, &str)> = env
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    run_env(dir, "SWG-7", flags, &pairs, json, http, lore)
}

fn slot_path(dir: &TempDir, slot: u32) -> PathBuf {
    dir.path.join("work").join(format!("slot-{slot}"))
}

fn slot_scan(branch: &str, files: &[&str]) -> (i32, String) {
    let mut lines = vec![format!(
        r#"{{"tagName":"repositoryStatusRevision","data":{{"branchName":"{branch}"}}}}"#
    )];
    for path in files {
        lines.push(format!(
            r#"{{"tagName":"repositoryStatusFile","data":{{"path":"{path}","type":"file","flagStaged":false}}}}"#
        ));
    }
    lines.push(r#"{"tagName":"complete","data":{"status":0}}"#.to_string());
    (0, lines.join("\n"))
}

fn lease(dir: &TempDir, slot: u32, session: &str, task: &str, state: SlotState) {
    let lease = SlotLease {
        slot,
        path: slot_path(dir, slot),
        session: session.into(),
        task: task.into(),
        profile: "me".into(),
        since: String::new(),
        state,
    };
    write_json(&dir.store().slot_path(slot), &lease).unwrap();
}

fn leases(dir: &TempDir) -> Vec<SlotLease> {
    crate::slots::all(&dir.store()).unwrap()
}

fn clone_command(dir: &TempDir, slot: u32) -> String {
    format!(
        "clone lore://example/swarog {} --branch main --use-shared-store --shared-store-path {}",
        slot_path(dir, slot).display(),
        dir.path.join("stores").display()
    )
}

#[test]
fn without_a_slot_root_every_lore_command_runs_in_the_process_cwd() {
    let (_dir, ran) = fresh(vec![(200, CLAIM), (200, EVENT)], vec![scan(), missing(), ok(), ok()]);
    assert_eq!(ran.code, 0, "{}{}", ran.out, ran.err);
    assert_eq!(ran.dirs, [None, None, None, None]);
    assert!(document(&ran).get("slot").is_none());
}

#[test]
fn in_a_slot_a_claim_refused_with_114_writes_no_lease_and_runs_no_lore() {
    let dir = caller("http://unused");
    let ran = run_slot(
        &dir,
        true,
        vec![(409, "tracker: the item holds an unlapsed claim")],
        vec![],
    );
    assert_eq!(ran.code, 114, "{}{}", ran.out, ran.err);
    assert!(ran.commands.is_empty());
    assert!(leases(&dir).is_empty());
    assert_eq!(baseline_text(&dir), "");
}

#[test]
fn a_new_slot_is_cloned_in_the_root_then_synced_and_branched_in_the_slot() {
    let dir = caller("http://unused");
    let ran = run_slot(
        &dir,
        true,
        vec![(200, CLAIM), (200, EVENT)],
        vec![
            ok(),
            slot_scan("main", &[".claude/launch.json"]),
            ok(),
            missing(),
            ok(),
            ok(),
        ],
    );
    assert_eq!(ran.code, 0, "{}{}", ran.out, ran.err);
    assert_eq!(
        ran.commands,
        [
            clone_command(&dir, 1).as_str(),
            "--json status --scan",
            "sync main@LATEST",
            "branch info swg-7",
            "branch create swg-7",
            "branch switch swg-7"
        ]
    );
    let (root, slot) = (Some(dir.path.join("work")), Some(slot_path(&dir, 1)));
    assert_eq!(
        ran.dirs,
        [root, slot.clone(), slot.clone(), slot.clone(), slot.clone(), slot]
    );
    let held = leases(&dir);
    assert_eq!(held.len(), 1);
    assert_eq!(
        (held[0].state, held[0].task.as_str(), held[0].session.as_str()),
        (SlotState::Ready, "SWG-7", "s1")
    );
    let path = slot_path(&dir, 1).display().to_string();
    assert_eq!(document(&ran)["slot"], path.as_str());
    let event: Value = serde_json::from_str(&ran.seen[1].body).unwrap();
    assert_eq!(event["detail"]["slot"], path.as_str());
    assert_eq!(paths_of(&baseline_text(&dir)), [".claude/launch.json"]);
}

#[test]
fn a_new_slot_on_another_branch_switches_to_main_before_the_sync() {
    let dir = caller("http://unused");
    lease(&dir, 1, "s1", "", SlotState::Ready);
    let ran = run_slot(
        &dir,
        true,
        vec![(200, CLAIM), (200, EVENT)],
        vec![slot_scan("swg-3", &[]), ok(), ok(), missing(), ok(), ok()],
    );
    assert_eq!(ran.code, 0, "{}{}", ran.out, ran.err);
    assert_eq!(
        ran.commands,
        [
            "--json status --scan",
            "branch switch main",
            "sync main@LATEST",
            "branch info swg-7",
            "branch create swg-7",
            "branch switch swg-7"
        ]
    );
}

#[test]
fn a_cloning_lease_without_lore_is_removed_and_cloned_again() {
    let dir = caller("http://unused");
    lease(&dir, 1, "s1", "SWG-7", SlotState::Cloning);
    std::fs::create_dir_all(slot_path(&dir, 1)).unwrap();
    std::fs::write(slot_path(&dir, 1).join("half.txt"), "x").unwrap();
    let ran = run_slot(
        &dir,
        true,
        vec![(200, CLAIM), (200, EVENT)],
        vec![
            (1, String::new()),
            ok(),
            slot_scan("main", &[]),
            ok(),
            missing(),
            ok(),
            ok(),
        ],
    );
    assert_eq!(ran.code, 0, "{}{}", ran.out, ran.err);
    assert_eq!(ran.commands[..2], [delete_command(&dir, 1), clone_command(&dir, 1)]);
    assert_eq!(
        ran.dirs[..2],
        [Some(dir.path.join("work")), Some(dir.path.join("work"))]
    );
    assert!(!slot_path(&dir, 1).join("half.txt").exists(), "the half clone stayed");
    assert_eq!(leases(&dir)[0].state, SlotState::Ready);
}

fn delete_command(dir: &TempDir, slot: u32) -> String {
    format!(
        "repository instance delete --repository {}",
        slot_path(dir, slot).display()
    )
}

#[test]
fn a_half_clone_is_deleted_through_lore_in_the_root_before_the_clone() {
    let dir = caller("http://unused");
    lease(&dir, 1, "s1", "SWG-7", SlotState::Cloning);
    std::fs::create_dir_all(slot_path(&dir, 1)).unwrap();
    let ran = run_slot(
        &dir,
        true,
        vec![(200, CLAIM), (200, EVENT)],
        vec![ok(), ok(), slot_scan("main", &[]), ok(), missing(), ok(), ok()],
    );
    assert_eq!(ran.code, 0, "{}{}", ran.out, ran.err);
    assert_eq!(ran.commands[..2], [delete_command(&dir, 1), clone_command(&dir, 1)]);
    let root = Some(dir.path.join("work"));
    assert_eq!(ran.dirs[..2], [root.clone(), root]);
    assert_eq!(ran.commands[3], "sync main@LATEST");
}

#[test]
fn a_dirty_new_slot_is_110_slot_dirty_and_frees_the_lease() {
    let dir = caller("http://unused");
    lease(&dir, 1, "s1", "", SlotState::Ready);
    let ran = run_slot(
        &dir,
        true,
        vec![(200, CLAIM)],
        vec![slot_scan("swg-3", &["src/left.rs", "a.pyc"])],
    );
    assert_eq!(ran.code, 110, "{}{}", ran.out, ran.err);
    assert_eq!(document(&ran)["state"], "slot-dirty");
    assert!(
        ran.out.contains("slot-1") && ran.out.contains("src/left.rs"),
        "{}",
        ran.out
    );
    assert!(!ran.out.contains("a.pyc"), "{}", ran.out);
    assert_eq!(ran.commands, ["--json status --scan"]);
    let held = leases(&dir);
    assert_eq!((held[0].task.as_str(), held[0].session.as_str()), ("", "s1"));
    assert_eq!(baseline_text(&dir), "");
}

fn claim_file(dir: &TempDir, session: &str) -> String {
    std::fs::read_to_string(dir.store().claim_path("me", session)).unwrap_or_default()
}

#[test]
fn another_sessions_step_without_take_over_is_114_and_moves_nothing() {
    let dir = caller("http://unused");
    other_session(&dir, "s0", "SWG-7", &["only-this.md"], true);
    lease(&dir, 1, "s0", "SWG-7", SlotState::Ready);
    let before = claim_file(&dir, "s0");
    let ran = run_slot(&dir, true, vec![], vec![]);
    assert_eq!(ran.code, 114, "{}{}", ran.out, ran.err);
    assert_eq!(document(&ran)["state"], "claimed-by-other");
    assert!(ran.out.contains("s0") && ran.out.contains("--take-over"), "{}", ran.out);
    assert!(ran.commands.is_empty() && ran.seen.is_empty());
    assert_eq!(leases(&dir)[0].session, "s0");
    assert_eq!(claim_file(&dir, "s0"), before);
    assert_eq!(claim_file(&dir, "s1"), "");
    assert_eq!(baseline_text(&dir), "");
}

#[test]
fn another_sessions_live_claim_alone_without_take_over_is_114_and_writes_no_lease() {
    let dir = caller("http://unused");
    let held = Held {
        key: "SWG-7".into(),
        token: "tok-s0".into(),
        expires_at: 32_503_680_000,
    };
    write_json(&dir.store().claim_path("me", "s0"), &ClaimFile { claims: vec![held] }).unwrap();
    let ran = run_slot(&dir, true, vec![], vec![]);
    assert_eq!(ran.code, 114, "{}{}", ran.out, ran.err);
    assert!(ran.out.contains("--take-over"), "{}", ran.out);
    assert!(leases(&dir).is_empty());
}

#[test]
fn take_over_adopts_the_other_sessions_step_and_continues_a_rerun_on_a_dirty_slot() {
    let dir = caller("http://unused");
    other_session(&dir, "s0", "SWG-7", &["only-this.md"], true);
    lease(&dir, 1, "s0", "SWG-7", SlotState::Ready);
    let mut flags = FLAGS.to_vec();
    flags.push("--take-over");
    let ran = run_slot_with(
        &dir,
        &flags,
        true,
        vec![(200, EVENT)],
        vec![slot_scan("swg-7", &["src/work.rs"]), exists()],
    );
    assert_eq!(ran.code, 0, "{}{}", ran.out, ran.err);
    assert_eq!(ran.commands, ["--json status --scan", "branch info swg-7"]);
    assert_eq!(
        requests(&ran),
        ["POST /tracker/items/SWG-7/step-events HTTP/1.1"],
        "no second claim"
    );
    let document = document(&ran);
    assert_eq!(document["adopted"], true);
    assert_eq!(document["baseline"], serde_json::json!(["only-this.md"]));
    assert_eq!(leases(&dir)[0].session, "s1");
    assert!(claim_file(&dir, "s1").contains("tok-s0"));
    assert!(!claim_file(&dir, "s0").contains("SWG-7"));
}

#[test]
fn take_over_moves_only_that_tasks_file_and_leaves_the_other_sessions_other_task() {
    let dir = caller("http://unused");
    other_session(&dir, "s0", "SWG-7", &["only-this.md"], true);
    other_session(&dir, "s0", "SWG-8", &["other-task.md"], false);
    lease(&dir, 1, "s0", "SWG-7", SlotState::Ready);
    let mut flags = FLAGS.to_vec();
    flags.push("--take-over");
    let ran = run_slot_with(
        &dir,
        &flags,
        true,
        vec![(200, EVENT)],
        vec![slot_scan("swg-7", &["src/work.rs"]), exists()],
    );
    assert_eq!(ran.code, 0, "{}{}", ran.out, ran.err);
    assert_eq!(paths_of(&baseline_text(&dir)), ["only-this.md"]);
    assert!(
        !dir.store().step_path("me", "s0", "SWG-7").exists(),
        "the task's file moved"
    );
    let left = std::fs::read_to_string(dir.store().step_path("me", "s0", "SWG-8")).unwrap();
    assert_eq!(paths_of(&left), ["other-task.md"], "the other task's file stays");
}

#[test]
fn take_over_from_a_legacy_file_moves_it_to_the_per_task_path_and_removes_it() {
    let dir = caller("http://unused");
    legacy_step(&dir, "s0", "SWG-7", &["only-this.md"]);
    let held = Held {
        key: "SWG-7".into(),
        token: "tok-s0".into(),
        expires_at: 32_503_680_000,
    };
    write_json(&dir.store().claim_path("me", "s0"), &ClaimFile { claims: vec![held] }).unwrap();
    lease(&dir, 1, "s0", "SWG-7", SlotState::Ready);
    let mut flags = FLAGS.to_vec();
    flags.push("--take-over");
    let ran = run_slot_with(
        &dir,
        &flags,
        true,
        vec![(200, EVENT)],
        vec![slot_scan("swg-7", &["src/work.rs"]), exists()],
    );
    assert_eq!(ran.code, 0, "{}{}", ran.out, ran.err);
    assert_eq!(document(&ran)["baseline"], serde_json::json!(["only-this.md"]));
    assert_eq!(paths_of(&baseline_text(&dir)), ["only-this.md"]);
    assert!(
        !dir.store().legacy_step_path("me", "s0").exists(),
        "the legacy file is removed"
    );
}

#[test]
fn a_first_start_whose_sync_failed_checks_the_slot_again_on_the_next_start() {
    let dir = caller("http://unused");
    lease(&dir, 1, "s1", "", SlotState::Ready);
    let first = run_slot(
        &dir,
        true,
        vec![(200, CLAIM)],
        vec![slot_scan("main", &[]), (1, String::new())],
    );
    assert_eq!(first.code, 1, "{}{}", first.out, first.err);
    assert_eq!(leases(&dir)[0].task, "SWG-7");
    assert_eq!(baseline_text(&dir), "");
    let again = run_slot(&dir, true, vec![], vec![slot_scan("swg-3", &["src/left.rs"])]);
    assert_eq!(again.code, 110, "{}{}", again.out, again.err);
    assert_eq!(document(&again)["state"], "slot-dirty");
    assert_eq!(again.commands, ["--json status --scan"]);
}

#[test]
fn a_second_session_gets_slot_2_and_the_text_names_it() {
    let dir = caller("http://unused");
    lease(&dir, 1, "s0", "SWG-1", SlotState::Ready);
    let ran = run_slot(
        &dir,
        false,
        vec![(200, CLAIM), (200, EVENT)],
        vec![ok(), slot_scan("main", &[]), ok(), missing(), ok(), ok()],
    );
    assert_eq!(ran.code, 0, "{}{}", ran.out, ran.err);
    assert_eq!(ran.commands[0], clone_command(&dir, 2));
    assert!(
        ran.out.contains(&format!("slot  {}", slot_path(&dir, 2).display())),
        "{}",
        ran.out
    );
    assert_eq!(leases(&dir)[1].task, "SWG-7");
}
