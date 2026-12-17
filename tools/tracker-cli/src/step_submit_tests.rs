use serde_json::{json, Value};

use super::{branch_files, commit_and_push, never, submit, Submitted};
use crate::auth::{self, Tokens};
use crate::config::{write_json, Env, Settings};
use crate::lore_steps::LoreSteps;
use crate::step::GitLog;
use crate::step_start::Baseline;
use crate::test_support::{profile, stub, Scripted, Seen, TempDir};
use crate::{args, report, session, Ctx, Fail};

const LIVE: &str = "2999-01-01T00:00:00Z";
const AREA: &str = "a-portal";
const OTHER_AREA: &str = "a-docs";
const MR: &str = "7da470ed-6c6e-4c4a-a4fe-198dd6d5e39f";
const BRANCH_ID: &str = "01a27bcc1e8f764995b33c17f20004a2";

struct NoGit;

impl GitLog for NoGit {
    fn messages(&self, _: &str) -> Result<Vec<String>, Fail> {
        panic!("submit never reads the git log of an unmerged step")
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
    let baseline = Baseline {
        task: "SWG-7".into(),
        baseline: vec!["notes.md".into(), "scratch/".into(), "x.pyc".into()],
        agent: "core-implementer".into(),
    };
    let stem = session::key(&env(&dir)).unwrap().stem();
    write_json(&store.step_path("me", &stem), &baseline).unwrap();
    dir
}

fn env(dir: &TempDir) -> Env {
    Env::from_pairs(&[
        ("TRACKER_CONFIG_DIR", dir.path.to_str().unwrap()),
        ("TRACKER_SESSION_ID", "s1"),
    ])
}

/// A file event of the scan: (path, action, from).
fn scan(branch: &str, files: &[(&str, &str, &str)], local_ahead: bool, remote_branch: bool) -> (i32, String) {
    let mut lines = vec![json!({ "tagName": "repositoryStatusRevision", "data": {
        "branchName": branch, "isLocalAhead": i64::from(local_ahead), "remoteBranchExist": i64::from(remote_branch),
    }})];
    for (path, action, from) in files {
        lines.push(json!({ "tagName": "repositoryStatusFile", "data": {
            "path": path, "action": action, "type": "file", "flagStaged": false, "fromPath": from,
        }}));
    }
    lines.push(json!({ "tagName": "complete", "data": { "status": 0 } }));
    (0, lines.iter().map(Value::to_string).collect::<Vec<_>>().join("\n"))
}

fn changed(files: &[(&str, &str, &str)]) -> (i32, String) {
    scan("swg-7", files, false, false)
}

const WORK: &[(&str, &str, &str)] = &[
    ("portal/app.js", "modify", ""),
    ("docs/guide.md", "add", ""),
    ("notes.md", "add", ""),
    ("x.pyc", "add", ""),
];

fn item(area: &str, requests: &[&str]) -> &'static str {
    let links: Vec<Value> = requests
        .iter()
        .map(|id| json!({ "kind": "implemented-by", "to_kind": "lore-review", "to": id }))
        .collect();
    leak(json!({
        "item": { "key": "SWG-7", "project": "p-1", "state": "in-progress", "claimed_by": "u-1", "claim_expires_at": LIVE, "area": area },
        "links": links,
    }))
}

fn claims() -> &'static str {
    leak(json!({ "items": [{ "key": "SWG-7", "claim_expires_at": LIVE, "claim_model": "claude-x" }], "next": "" }))
}

fn scope(mode: &str, portal: &[&str]) -> &'static str {
    leak(json!({
        "mode": { "mode": mode, "updated_by": "", "updated_at": "" },
        "areas": [
            { "area": OTHER_AREA, "name": "docs", "patterns": ["docs/**"] },
            { "area": AREA, "name": "portal", "patterns": portal },
        ],
    }))
}

fn changes_requested(current: bool) -> &'static str {
    leak(json!({
        "merge_request": { "id": MR, "number": 9, "title": "t", "description": "Closes SWG-7", "source_branch": BRANCH_ID, "state": "open", "draft": 0 },
        "reviewers": [{ "handle": "reviewer #1", "state": "changes_requested", "reviewed_head": "aaaa", "current": current }],
        "merge_allowed": false,
        "comments": [],
        "next_cursor": "",
    }))
}

/// The answers before the scope read: the task, the claim check of `compute` and the caller's own claim.
fn task(area: &str) -> Vec<(u16, &'static str)> {
    vec![(200, item(area, &[])), (200, claims()), (200, claims())]
}

fn in_mode(mode: &str) -> Vec<(u16, &'static str)> {
    let mut http = task(AREA);
    http.push((200, scope(mode, &["portal/**"])));
    http
}

fn ok() -> (i32, String) {
    (0, String::new())
}

struct Ran {
    code: i32,
    out: String,
    seen: Vec<Seen>,
    commands: Vec<String>,
}

impl Ran {
    fn document(&self) -> Value {
        serde_json::from_str(&self.out).unwrap_or_else(|err| panic!("{err}: {}", self.out))
    }

    fn commit_message(&self) -> &str {
        let commit = self
            .commands
            .iter()
            .find(|command| command.starts_with("commit "))
            .expect("a commit");
        &commit["commit ".len()..]
    }
}

/// Runs the commit half alone and prints what it returned as a document.
fn run(dir: &TempDir, flags: &[&str], http: Vec<(u16, &'static str)>, lore: Vec<(i32, String)>) -> Ran {
    run_in(dir, flags, http, lore, false)
}

/// Runs the whole `step submit`: the commit half, the merge request half and the step event.
fn run_full(dir: &TempDir, flags: &[&str], http: Vec<(u16, &'static str)>, lore: Vec<(i32, String)>) -> Ran {
    run_in(dir, flags, http, lore, true)
}

fn document_of(done: &Submitted) -> Value {
    json!({
        "state": done.step.state.name(), "mode": done.mode, "changed": done.changed, "outside": done.outside,
        "extensions": done.extensions, "committed": done.committed, "pushed": done.pushed, "message": done.message, "desc": done.desc,
    })
}

fn run_in(dir: &TempDir, flags: &[&str], http: Vec<(u16, &'static str)>, lore: Vec<(i32, String)>, full: bool) -> Ran {
    let (base, seen) = stub(http);
    let mut me = dir.store().profile("me").unwrap().unwrap();
    me.gateway = base;
    dir.store().save_profile("me", &me).unwrap();
    let mut argv: Vec<String> = vec!["--json".into(), "step".into(), "submit".into(), "SWG-7".into()];
    argv.extend(flags.iter().map(|flag| flag.to_string()));
    let runner = Scripted::new(lore);
    let env = env(dir);
    let ctx = Ctx {
        env: &env,
        json: true,
        profile: None,
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = match args::parse(&argv) {
        Err(fail) => report(&fail, true, &mut out, &mut err),
        Ok(parsed) => {
            let words: Vec<&str> = parsed.words.iter().map(String::as_str).collect();
            let outcome = if full {
                submit(&ctx, &parsed, &words[2..], &mut out, &mut err, &runner, &NoGit)
            } else {
                commit_and_push(&ctx, &parsed, &words[2..], &runner, &NoGit)
                    .map(|done| out.extend(document_of(&done).to_string().bytes()))
            };
            match outcome {
                Ok(()) => 0,
                Err(fail) => report(&fail, true, &mut out, &mut err),
            }
        }
    };
    Ran {
        code,
        out: String::from_utf8(out).unwrap(),
        seen: seen.try_iter().collect(),
        commands: runner.commands(),
    }
}

const M: [&str; 2] = ["-m", "feat(x): add x (plan step 5)"];

fn committed(lore: (i32, String)) -> Vec<(i32, String)> {
    vec![lore, ok(), ok(), ok()]
}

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
    std::fs::remove_file(store.step_path("me", "s1")).unwrap();
    let baseline = Baseline {
        task: "SWG-7".into(),
        baseline: vec!["notes.md".into()],
        agent: "core-implementer".into(),
    };
    write_json(&store.step_path("me", "s0"), &baseline).unwrap();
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
fn node(path: &str, kind: &str, staged: bool) -> Value {
    json!({ "tagName": "repositoryStatusFile", "data": { "path": path, "action": "add", "type": kind, "flagStaged": staged, "fromPath": "" } })
}

fn scan_of(nodes: &[Value]) -> (i32, String) {
    let mut lines = vec![
        json!({ "tagName": "repositoryStatusRevision", "data": { "branchName": "swg-7", "isLocalAhead": 0, "remoteBranchExist": 0 } }),
    ];
    lines.extend(nodes.iter().cloned());
    lines.push(json!({ "tagName": "complete", "data": { "status": 0 } }));
    (0, lines.iter().map(Value::to_string).collect::<Vec<_>>().join("\n"))
}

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

const MAIN_ID: &str = "02b38cdd2f9f875aa6c44d28a30015b3";
const REPO: &str = "0123456789abcdef0123456789abcdef";
const NO_DRAFTS: &str = r#"{"items":[],"next_cursor":"","counts":{"open":0,"merged":0,"closed":0,"draft":0}}"#;
const CREATED: &str = r#"{"id":"7da470ed-6c6e-4c4a-a4fe-198dd6d5e39f","number":9,"title":"feat(x): add x","source_branch":"01a27bcc1e8f764995b33c17f20004a2","target_branch":"02b38cdd2f9f875aa6c44d28a30015b3","state":"open","draft":0}"#;
const EVENT: &str = "{}";
const FULL: [&str; 6] = [
    "-m",
    "feat(x): add x (plan step 6)",
    "--repo",
    REPO,
    "--reviewer",
    "reviewer #7285",
];

fn branch_info(name: &str, id: &str) -> (i32, String) {
    (0, format!("Branch {name}\n  ID: {id}\n  Latest: r1\n"))
}

/// The scripted Lore answers of a first submit: the scan, stage, commit and push, then the branch ids of the create.
fn first_submit(scan: (i32, String)) -> Vec<(i32, String)> {
    let status = (0, format!("Repository {REPO}\nOn branch swg-7 revision 3 -> abc\n"));
    vec![
        scan,
        ok(),
        ok(),
        ok(),
        status,
        branch_info("swg-7", BRANCH_ID),
        branch_info("main", MAIN_ID),
    ]
}

fn create_body(ran: &Ran) -> Value {
    let create = ran
        .seen
        .iter()
        .find(|seen| seen.line == "POST /review/merge-requests HTTP/1.1")
        .expect("a create request");
    serde_json::from_str(&create.body).unwrap()
}

#[test]
fn a_first_submit_creates_the_merge_request_and_logs_the_event() {
    let dir = caller();
    let mut flags = FULL.to_vec();
    flags.extend(["--desc", "What changed."]);
    let mut http = task("");
    http.extend([(200, NO_DRAFTS), (201, CREATED), (200, EVENT)]);
    let ran = run_full(&dir, &flags, http, first_submit(changed(WORK)));
    assert_eq!(ran.code, 0, "{}", ran.out);
    let create = create_body(&ran);
    assert_eq!(create["title"], "feat(x): add x (plan step 6)");
    assert_eq!(create["description"], "What changed.\n\nCloses SWG-7");
    assert_eq!(create["reviewers"], json!(["reviewer #7285"]));
    assert_eq!(create["draft"], 0);
    let document = ran.document();
    assert_eq!(
        (document["action"].as_str(), document["number"].as_i64()),
        (Some("created"), Some(9))
    );
    assert_eq!(document["state"], "waiting-for-review");
    let event = ran.seen.last().unwrap();
    assert_eq!(event.line, "POST /tracker/items/SWG-7/step-events HTTP/1.1");
    let event: Value = serde_json::from_str(&event.body).unwrap();
    assert_eq!(event["command"], "submit");
    assert_eq!(event["model"], "claude-x");
    assert_eq!(event["detail"]["changed"], json!(["docs/guide.md", "portal/app.js"]));
    assert_eq!(event["detail"]["merge_request"]["action"], "created");
}

fn existing(description: &str, draft: i64, state: &str) -> &'static str {
    leak(json!({
        "merge_request": { "id": MR, "number": 9, "title": "feat(x): add x", "description": description, "source_branch": BRANCH_ID, "state": state, "draft": draft },
        "reviewers": [], "merge_allowed": false, "comments": [], "next_cursor": "",
    }))
}

fn linked(view: &'static str) -> Vec<(u16, &'static str)> {
    vec![(200, item("", &[MR])), (200, view), (200, claims()), (200, claims())]
}

fn push_only(scan: (i32, String)) -> Vec<(i32, String)> {
    vec![scan, branch_info("swg-7", BRANCH_ID), ok(), ok(), ok()]
}

/// What `lore --json branch diff main --source swg-7` prints for the branch's files.
fn branch_diff(files: &[&str]) -> (i32, String) {
    let mut out = String::from("{\"tagName\":\"filterExclude\",\"data\":{\"reason\":1,\"path\":\".agents\"}}\n");
    for path in files {
        out.push_str(&json!({ "tagName": "branchDiffChange", "data": { "change": { "action": "keep", "path": path, "automerged": false, "fromPath": "" } } }).to_string());
        out.push('\n');
    }
    (0, out)
}

/// `answers` with the branch diff answer put at `at` (where the merge request half runs it, after the push).
fn with_diff(mut answers: Vec<(i32, String)>, at: usize, files: &[&str]) -> Vec<(i32, String)> {
    answers.insert(at, branch_diff(files));
    answers
}

#[test]
fn without_project_or_repo_the_request_opens_in_the_task_keys_project() {
    let dir = caller();
    let mut flags = vec!["-m", "feat(x): add x (plan step 6)", "--reviewer", "reviewer #7285"];
    flags.extend(["--desc", "What changed."]);
    let mut http = task("");
    http.extend([
        (200, r#"{"projects":[{"id":"p-swg","key":"SWG"}],"next":""}"#),
        (200, leak(json!({ "repository": REPO }))),
        (200, NO_DRAFTS),
        (201, CREATED),
        (200, EVENT),
    ]);
    let ran = run_full(&dir, &flags, http, first_submit(changed(WORK)));
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert!(
        ran.seen
            .iter()
            .any(|seen| seen.line == "POST /tracker/projects/p-swg/get HTTP/1.1"),
        "{:?}",
        ran.seen.iter().map(|seen| &seen.line).collect::<Vec<_>>()
    );
    assert_eq!(ran.document()["action"], "created");
}

#[test]
fn a_second_submit_updates_the_description_without_a_second_request() {
    let dir = caller();
    let old = "Old.\n\nCloses SWG-7\n\n## Out of scope\n\n- `old.md`";
    let mut http = linked(existing(old, 0, "open"));
    http.extend([(200, CREATED), (200, EVENT)]);
    let ran = run_full(
        &dir,
        &["-m", "feat(x): add x", "--desc", "New."],
        http,
        push_only(changed(WORK)),
    );
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert!(
        ran.seen
            .iter()
            .all(|seen| seen.line != "POST /review/merge-requests HTTP/1.1"),
        "no second request"
    );
    let edit = ran
        .seen
        .iter()
        .find(|seen| seen.line == format!("POST /review/merge-requests/{MR}/edit HTTP/1.1"))
        .expect("an edit");
    let edit: Value = serde_json::from_str(&edit.body).unwrap();
    assert_eq!(edit["description"], "New.\n\nCloses SWG-7");
    assert_eq!(ran.document()["action"], "updated");
}

#[test]
fn a_review_fix_submit_inside_the_area_keeps_the_warn_files_an_earlier_submit_committed() {
    let dir = caller();
    let old = "Body.\n\nCloses SWG-7\n\n## Out of scope\n\n- `old.md`";
    let http = vec![
        (200, item(AREA, &[MR])),
        (200, existing(old, 0, "open")),
        (200, claims()),
        (200, claims()),
        (200, scope("warn", &["portal/**"])),
        (200, CREATED),
        (200, EVENT),
    ];
    let only_in_area = [("portal/app.js", "modify", "")];
    let ran = run_full(
        &dir,
        &["-m", "feat(x): add x"],
        http,
        with_diff(push_only(changed(&only_in_area)), 5, &["old.md", "portal/app.js"]),
    );
    assert_eq!(ran.code, 0, "{}", ran.out);
    let edit = ran
        .seen
        .iter()
        .find(|seen| seen.line.contains("/edit "))
        .expect("an edit");
    let edit: Value = serde_json::from_str(&edit.body).unwrap();
    assert_eq!(
        edit["description"],
        "Body.\n\nCloses SWG-7\n\n## Out of scope\n\n- `old.md`"
    );
    assert!(
        ran.commands
            .iter()
            .any(|command| command == "--json branch diff main --source swg-7"),
        "{:?}",
        ran.commands
    );
}

#[test]
fn a_later_enforce_submit_keeps_the_extensions_an_earlier_submit_recorded() {
    let dir = caller();
    let old = "Body.\n\nCloses SWG-7\n\n## Out of scope\n\n- path `docs/guide.md`: the guide names the flag";
    let http = vec![
        (200, item(AREA, &[MR])),
        (200, existing(old, 0, "open")),
        (200, claims()),
        (200, claims()),
        (200, scope("enforce", &["portal/**"])),
        (200, CREATED),
        (200, EVENT),
    ];
    let only_in_area = [("portal/app.js", "modify", "")];
    let ran = run_full(&dir, &["-m", "feat(x): add x"], http, push_only(changed(&only_in_area)));
    assert_eq!(ran.code, 0, "{}", ran.out);
    let edit = ran
        .seen
        .iter()
        .find(|seen| seen.line.contains("/edit "))
        .expect("an edit");
    let edit: Value = serde_json::from_str(&edit.body).unwrap();
    assert_eq!(edit["description"], old);
}

#[test]
fn the_out_of_scope_section_lists_the_warn_files_and_the_enforce_extensions_and_closes_is_not_duplicated() {
    let dir = caller();
    let mut flags = FULL.to_vec();
    flags.extend(["--desc", "Does x.\n\nCloses SWG-7"]);
    let mut http = in_mode("warn");
    http.extend([(200, NO_DRAFTS), (201, CREATED), (200, EVENT)]);
    let warn = run_full(
        &dir,
        &flags,
        http,
        with_diff(first_submit(changed(WORK)), 4, &["docs/guide.md", "portal/app.js"]),
    );
    assert_eq!(warn.code, 0, "{}", warn.out);
    let description = create_body(&warn)["description"].as_str().unwrap().to_string();
    assert_eq!(
        description,
        "Does x.\n\nCloses SWG-7\n\n## Out of scope\n\n- `docs/guide.md`"
    );
    assert_eq!(description.matches("Closes SWG-7").count(), 1);

    let mut flags = FULL.to_vec();
    flags.extend(["--extend", "docs/guide.md", "--why", "the guide names the flag"]);
    let mut http = in_mode("enforce");
    http.extend([(200, NO_DRAFTS), (201, CREATED), (200, EVENT)]);
    let enforce = run_full(&dir, &flags, http, first_submit(changed(WORK)));
    assert_eq!(enforce.code, 0, "{}", enforce.out);
    assert_eq!(
        create_body(&enforce)["description"],
        "Closes SWG-7\n\n## Out of scope\n\n- path `docs/guide.md`: the guide names the flag"
    );
    let event: Value = serde_json::from_str(&enforce.seen.last().unwrap().body).unwrap();
    assert_eq!(
        event["extensions"],
        json!([{ "kind": "path", "value": "docs/guide.md", "why": "the guide names the flag" }])
    );
}

#[test]
fn a_draft_is_made_ready_and_a_closed_request_is_reported_with_123() {
    let dir = caller();
    let mut http = linked(existing("Closes SWG-7", 1, "open"));
    http.extend([(200, CREATED), (200, CREATED), (200, EVENT)]);
    let ran = run_full(&dir, &["-m", "feat(x): add x"], http, push_only(changed(WORK)));
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert!(
        ran.seen
            .iter()
            .any(|seen| seen.line == format!("POST /review/merge-requests/{MR}/ready HTTP/1.1")),
        "ready"
    );

    let closed = run_full(
        &dir,
        &["-m", "feat(x): add x"],
        linked(existing("Closes SWG-7", 0, "closed")),
        push_only(changed(WORK)),
    );
    assert_eq!(closed.code, 123, "{}", closed.out);
    assert_eq!(closed.document()["state"], "closed");
    assert!(
        closed.document()["next"].is_null(),
        "a closed request has no next: {}",
        closed.out
    );
    assert!(
        closed
            .commands
            .iter()
            .all(|command| !command.starts_with("stage") && !command.starts_with("commit") && command != "push"),
        "a closed request changes nothing: {:?}",
        closed.commands
    );
}

#[test]
fn a_first_submit_without_a_message_cannot_title_the_request() {
    let dir = caller();
    let only_baseline = [("notes.md", "add", "")];
    let ran = run_full(&dir, &[], task(""), vec![scan("swg-7", &only_baseline, false, true)]);
    assert_eq!(ran.code, 2, "{}", ran.out);
}

#[test]
fn a_staged_directory_move_with_an_unstaged_edit_below_it_is_refused() {
    let dir = caller();
    let moved = json!({ "tagName": "repositoryStatusFile", "data": { "path": "e", "action": "move", "type": "directory", "flagStaged": true, "fromPath": "d" } });
    let edited = json!({ "tagName": "repositoryStatusFile", "data": { "path": "e/x.rs", "action": "modify", "type": "file", "flagStaged": false, "fromPath": "" } });
    let ran = run(&dir, &M, task(""), vec![scan_of(&[moved, edited])]);
    assert_eq!(ran.code, 110, "{}", ran.out);
    assert!(ran.out.contains("e/"), "{}", ran.out);
    assert_eq!(ran.commands, ["--json status --scan"]);
}

/// Recorded with `lore --json branch diff swg-16 --source swg-6`: swg-16 changed other files (tools/tracker-cli, docs)
/// after the common base, as main does when it moves ahead of a step branch.
#[test]
fn branch_diff_lists_only_the_source_files_when_the_target_moved_ahead() {
    let runner = Scripted::new(vec![(
        0,
        include_str!("../tests/data/lore_branch_diff_target_ahead.jsonl").to_string(),
    )]);
    let steps = LoreSteps {
        runner: &runner,
        program: "lore".into(),
        token: "t".into(),
    };
    let files = branch_files(&steps, "swg-6").unwrap();
    assert_eq!(
        files,
        [
            "portal/src/tracker_chrome_tests.rs",
            "portal/src/tracker_docs_pages.rs",
            "portal/src/tracker_docs_pages_tests.rs",
            "portal/src/tracker_docs_view.rs",
            "portal/src/tracker_item_detail.rs",
            "portal/src/tracker_items_pages_tests.rs",
            "portal/src/tracker_pages.rs",
        ]
    );
}

/// Recorded with `lore --json branch diff main --source swg-74` after swg-74 was merged: nothing is listed.
#[test]
fn branch_diff_of_a_merged_branch_lists_nothing() {
    let runner = Scripted::new(vec![(
        0,
        include_str!("../tests/data/lore_branch_diff_merged.jsonl").to_string(),
    )]);
    let steps = LoreSteps {
        runner: &runner,
        program: "lore".into(),
        token: "t".into(),
    };
    assert!(branch_files(&steps, "swg-74").unwrap().is_empty());
}
