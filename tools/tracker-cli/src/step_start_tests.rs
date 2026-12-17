use serde_json::Value;

use super::start;
use crate::auth::{self, Tokens};
use crate::claims::{ClaimFile, Held};
use crate::config::{write_json, Env, Settings};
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

fn env(dir: &TempDir) -> Env {
    Env::from_pairs(&[
        ("TRACKER_CONFIG_DIR", dir.path.to_str().unwrap()),
        ("TRACKER_SESSION_ID", "s1"),
    ])
}

struct Ran {
    code: i32,
    out: String,
    err: String,
    seen: Vec<Seen>,
    commands: Vec<String>,
}

fn run_with(dir: &TempDir, flags: &[&str], http: Vec<(u16, &'static str)>, lore: Vec<(i32, String)>) -> Ran {
    run_key(dir, "SWG-7", flags, http, lore)
}

fn run_key(dir: &TempDir, key: &str, flags: &[&str], http: Vec<(u16, &'static str)>, lore: Vec<(i32, String)>) -> Ran {
    let (base, seen) = stub(http);
    let mut me = dir.store().profile("me").unwrap().unwrap();
    me.gateway = base;
    dir.store().save_profile("me", &me).unwrap();
    let mut argv: Vec<String> = vec!["--json".into(), "step".into(), "start".into(), key.into()];
    argv.extend(flags.iter().map(|flag| flag.to_string()));
    let parsed = args::parse(&argv).unwrap();
    let env = env(dir);
    let ctx = Ctx {
        env: &env,
        json: true,
        profile: None,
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
    std::fs::read_to_string(dir.store().step_path("me", "s1")).unwrap_or_default()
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
fn a_start_for_another_task_takes_a_fresh_baseline_and_a_rerun_keeps_its_own() {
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
    let saved = baseline_text(&dir);
    assert!(!saved.contains("launch.json") && saved.contains("SWG-8"), "{saved}");
    let again = run_key(&dir, "SWG-8", &FLAGS, vec![(200, EVENT)], vec![scan(), exists(), ok()]);
    assert_eq!(again.code, 0, "{}{}", again.out, again.err);
    assert_eq!(baseline_text(&dir), saved);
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
    write_json(&dir.store().step_path("me", session), &baseline).unwrap();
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
    assert!(!dir.store().step_path("me", "s0").exists(), "the file moved");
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
    assert!(dir.store().step_path("me", "s0").exists(), "the old file stays");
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
    assert!(dir.store().step_path("me", "s2").exists(), "the older file stays");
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
    assert!(dir.store().step_path("me", "s0").exists());
}
