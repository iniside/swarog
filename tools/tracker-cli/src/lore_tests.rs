use std::cell::RefCell;
use std::path::{Path, PathBuf};

use super::*;
use crate::args;
use crate::auth::Tokens;
use crate::config::{Env, Settings};
use crate::lore_steps::LoreSteps;
use crate::test_support::{profile, stub, Scripted, TempDir};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(5);

/// One child the runner was asked to start.
#[derive(Debug)]
struct Call {
    program: String,
    args: Vec<String>,
    env: Vec<(String, String)>,
    remove: Vec<String>,
    dir: Option<PathBuf>,
    /// Came through `capture_all`.
    all: bool,
}

/// Records each call and answers with a fixed exit code, and `stderr` on `capture_all`.
struct Recording {
    calls: RefCell<Vec<Call>>,
    code: i32,
    stderr: String,
}

impl Recording {
    fn new(code: i32) -> Self {
        Recording {
            calls: RefCell::new(Vec::new()),
            code,
            stderr: String::new(),
        }
    }

    fn failing(code: i32, stderr: &str) -> Self {
        Recording {
            stderr: stderr.to_string(),
            ..Recording::new(code)
        }
    }

    fn record(&self, program: &str, args: &[String], env: &[(&str, &str)], remove: &[&str], dir: Option<&Path>) {
        let env = env
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();
        let remove = remove.iter().map(|name| name.to_string()).collect();
        self.calls.borrow_mut().push(Call {
            program: program.to_string(),
            args: args.to_vec(),
            env,
            remove,
            dir: dir.map(Path::to_path_buf),
            all: false,
        });
    }
}

impl Runner for Recording {
    fn run(
        &self,
        program: &str,
        args: &[String],
        env: &[(&str, &str)],
        remove: &[&str],
        dir: Option<&Path>,
    ) -> Result<i32, Fail> {
        self.record(program, args, env, remove, dir);
        Ok(self.code)
    }

    fn capture(
        &self,
        program: &str,
        args: &[String],
        env: &[(&str, &str)],
        remove: &[&str],
        dir: Option<&Path>,
    ) -> Result<(i32, String), Fail> {
        self.record(program, args, env, remove, dir);
        Ok((self.code, String::new()))
    }

    fn capture_all(
        &self,
        program: &str,
        args: &[String],
        env: &[(&str, &str)],
        remove: &[&str],
        dir: Option<&Path>,
    ) -> Result<(i32, String, String), Fail> {
        self.record(program, args, env, remove, dir);
        self.calls.borrow_mut().last_mut().unwrap().all = true;
        Ok((self.code, String::new(), self.stderr.clone()))
    }
}

/// A config root whose default profile `me` holds a fresh Lore session, unless `lore` is false.
fn root(lore: bool, inherited: bool) -> TempDir {
    root_at("http://127.0.0.1:9", lore, inherited)
}

fn root_at(gateway: &str, lore: bool, inherited: bool) -> TempDir {
    let dir = TempDir::new();
    let store = dir.store();
    let mut me = profile(gateway);
    me.lore_client_id = "lore-cli".into();
    me.api_key_inherited = inherited;
    store.save_profile("me", &me).unwrap();
    store
        .save_settings(&Settings {
            default_profile: Some("me".into()),
            ..Settings::default()
        })
        .unwrap();
    let main = Tokens {
        access_token: "main-access".into(),
        refresh_token: None,
        expires_at: auth::now_secs() + 900,
    };
    auth::save(&store, "me", Slot::Main, &main).unwrap();
    if lore {
        let tokens = Tokens {
            access_token: "lore-access".into(),
            refresh_token: None,
            expires_at: auth::now_secs() + 900,
        };
        auth::save(&store, "me", Slot::Lore, &tokens).unwrap();
    }
    dir
}

/// Runs `tracker <argv>` through the lore command with the recording runner.
fn lore_with(env: &Env, argv: &[&str], runner: &Recording) -> Result<i32, Fail> {
    let argv: Vec<String> = argv.iter().map(|arg| arg.to_string()).collect();
    let args = args::parse(&argv).unwrap();
    let ctx = Ctx {
        env,
        json: args.json,
        profile: args.profile.clone(),
        session: args.session.clone(),
        config_dir: args.config_dir.clone(),
    };
    let words: Vec<&str> = args.words.iter().map(String::as_str).collect();
    assert_eq!(words.first(), Some(&"lore"));
    lore(&ctx, &args, &words[1..], runner)
}

fn with(dir: &TempDir, extra: &[(&str, &str)]) -> Env {
    let mut pairs = vec![("TRACKER_CONFIG_DIR", dir.path.to_str().unwrap())];
    pairs.extend_from_slice(extra);
    Env::from_pairs(&pairs)
}

#[test]
fn the_args_go_verbatim_and_the_token_only_into_the_env() {
    let dir = root(true, false);
    let runner = Recording::new(0);
    let argv = ["--profile", "me", "lore", "--", "issue", "list", "--json", "--", "x y"];
    assert_eq!(lore_with(&dir.env(), &argv, &runner), Ok(0));
    let calls = runner.calls.borrow();
    assert_eq!(calls.len(), 1);
    let call = &calls[0];
    assert_eq!(call.program, "lore");
    assert_eq!(call.args, ["issue", "list", "--json", "--", "x y"]);
    assert_eq!(call.env, [(TOKEN_VAR.to_string(), "lore-access".to_string())]);
    assert!(call
        .args
        .iter()
        .all(|arg| !arg.contains("lore-access") && !arg.contains("main-access")));
}

#[test]
fn lore_bin_names_the_program_and_its_exit_code_is_returned() {
    let dir = root(true, false);
    let runner = Recording::new(7);
    let env = with(&dir, &[(BIN_VAR, "C:/tools/lore.exe")]);
    assert_eq!(lore_with(&env, &["lore", "--", "status"], &runner), Ok(7));
    assert_eq!(runner.calls.borrow()[0].program, "C:/tools/lore.exe");
}

#[test]
fn no_lore_slot_refuses_before_running_anything() {
    let dir = root(false, false);
    let runner = Recording::new(0);
    let Err(Fail::Failed { message, .. }) = lore_with(&dir.env(), &["lore", "--", "status"], &runner) else {
        panic!("expected a refusal");
    };
    assert!(message.contains("holds no Lore session"), "{message}");
    assert!(
        message.contains("tracker agent session") && message.contains("--lore-client"),
        "{message}"
    );
    assert!(runner.calls.borrow().is_empty());
}

#[test]
fn an_inherited_key_refuses_before_running_anything() {
    let dir = root(true, true);
    let runner = Recording::new(0);
    let Err(Fail::Failed { message, .. }) = lore_with(&dir.env(), &["lore", "--", "status"], &runner) else {
        panic!("expected a refusal");
    };
    assert!(message.contains("tracker profile set-key"), "{message}");
    assert!(runner.calls.borrow().is_empty());
}

#[test]
fn a_tracker_flag_before_the_separator_is_refused() {
    let dir = root(true, false);
    let runner = Recording::new(0);
    assert!(matches!(
        lore_with(&dir.env(), &["lore", "--project", "x", "--", "status"], &runner),
        Err(Fail::Usage(_))
    ));
    assert!(runner.calls.borrow().is_empty());
}

#[test]
fn lore_access_token_is_removed_from_the_child_env_for_run_and_capture() {
    let dir = root(true, false);
    let runner = Recording::new(0);
    assert_eq!(lore_with(&dir.env(), &["lore", "--", "status"], &runner), Ok(0));
    runner.capture("lore", &[], &[], REMOVED_VARS, None).unwrap();
    let calls = runner.calls.borrow();
    assert_eq!(calls.len(), 2);
    for call in calls.iter() {
        assert!(call.remove.iter().any(|name| name == "LORE_ACCESS_TOKEN"), "{call:?}");
        assert_eq!(call.dir, None, "{call:?}");
    }
}

#[test]
fn lore_words_without_the_separator_are_refused_and_nothing_runs() {
    let dir = root(true, false);
    let runner = Recording::new(0);
    for argv in [
        &["lore", "issue", "list", "--json"][..],
        &["lore", "status"],
        &["lore", "issue", "--", "list"],
        &["lore", "--json", "--", "status"],
    ] {
        assert!(
            matches!(lore_with(&dir.env(), argv, &runner), Err(Fail::Usage(_))),
            "{argv:?}"
        );
    }
    assert!(runner.calls.borrow().is_empty());
}

#[test]
fn json_after_the_separator_goes_to_the_child() {
    let dir = root(true, false);
    let runner = Recording::new(0);
    assert_eq!(
        lore_with(
            &dir.env(),
            &["lore", "--profile", "me", "--", "status", "--json"],
            &runner
        ),
        Ok(0)
    );
    assert_eq!(runner.calls.borrow()[0].args, ["status", "--json"]);
}

const ITEM: &str = r#"{"key":"TRK-5","title":"Fix it","state":"in_progress"}"#;
const ONE_CLAIM: &str = r#"{"items":[{"key":"TRK-7","title":"Mine","state":"in_progress"}],"next":""}"#;
const TWO_CLAIMS: &str = r#"{"items":[{"key":"TRK-7"},{"key":"TRK-8"}],"next":""}"#;

fn signed(base: &str, argv: &[&str]) -> (Result<i32, Fail>, Recording) {
    let dir = root_at(base, true, false);
    let runner = Recording::new(0);
    let result = lore_with(&dir.env(), argv, &runner);
    (result, runner)
}

fn message_of(runner: &Recording) -> String {
    let calls = runner.calls.borrow();
    assert_eq!(calls.len(), 1);
    calls[0].args.last().unwrap().clone()
}

#[test]
fn commit_gains_a_trailer_paragraph_from_the_flags() {
    let (base, _seen) = stub(vec![(200, ITEM)]);
    let argv = [
        "lore",
        "--task",
        "TRK-5",
        "--agent",
        "implementer",
        "--model",
        "opus",
        "--",
        "commit",
        "fix: a thing",
    ];
    let (result, runner) = signed(&base, &argv);
    assert_eq!(result, Ok(0));
    assert_eq!(
        message_of(&runner),
        "fix: a thing\n\nTask: TRK-5\nAgent: implementer\nModel: opus"
    );
}

#[test]
fn the_flag_values_are_trimmed_in_the_trailers() {
    let (base, seen) = stub(vec![(200, ITEM)]);
    let argv = [
        "lore",
        "--task",
        " TRK-5 ",
        "--agent",
        "\timplementer ",
        "--model",
        " opus",
        "--",
        "commit",
        "fix: a thing",
    ];
    let (result, runner) = signed(&base, &argv);
    assert_eq!(result, Ok(0));
    assert_eq!(
        message_of(&runner),
        "fix: a thing\n\nTask: TRK-5\nAgent: implementer\nModel: opus"
    );
    assert!(
        seen.recv_timeout(WAIT).unwrap().line.contains("/TRK-5/"),
        "the trimmed key is checked"
    );
}

#[test]
fn the_one_claim_is_the_task_and_an_existing_paragraph_is_extended() {
    let (base, seen) = stub(vec![(200, ONE_CLAIM)]);
    let (result, runner) = signed(
        &base,
        &[
            "lore",
            "--agent",
            "dev",
            "--",
            "commit",
            "fix: x\n\nbody\n\nSigned-off-by: Me",
        ],
    );
    assert_eq!(result, Ok(0));
    assert_eq!(
        message_of(&runner),
        "fix: x\n\nbody\n\nSigned-off-by: Me\nTask: TRK-7\nAgent: dev"
    );
    assert!(seen.recv_timeout(WAIT).unwrap().line.contains("/tracker/my-claims"));
}

#[test]
fn amend_is_signed() {
    let (base, _seen) = stub(vec![(200, ITEM)]);
    let argv = ["lore", "--task", "TRK-5", "--", "revision", "amend", "the message"];
    let (result, runner) = signed(&base, &argv);
    assert_eq!(result, Ok(0));
    assert_eq!(
        runner.calls.borrow()[0].args,
        ["revision", "amend", "the message\n\nTask: TRK-5"]
    );
}

#[test]
fn commit_value_flags_are_skipped_to_the_message() {
    let (base, _seen) = stub(vec![(200, ITEM)]);
    let argv = [
        "lore",
        "--task",
        "TRK-5",
        "--",
        "commit",
        "--link",
        "L",
        "--layer-message",
        "A",
        "B",
        "msg",
    ];
    let (result, runner) = signed(&base, &argv);
    assert_eq!(result, Ok(0));
    assert_eq!(
        runner.calls.borrow()[0].args,
        [
            "commit",
            "--link",
            "L",
            "--layer-message",
            "A",
            "B",
            "msg\n\nTask: TRK-5"
        ]
    );
}

#[test]
fn a_global_value_flag_before_or_after_commit_still_signs() {
    for argv in [
        &["lore", "--task", "TRK-5", "--", "commit", "--repository", "R", "msg"][..],
        &["lore", "--task", "TRK-5", "--", "--repository", "R", "commit", "msg"],
        &["lore", "--task", "TRK-5", "--", "--repository=R", "commit", "msg"],
        &[
            "lore",
            "--task",
            "TRK-5",
            "--",
            "--repository",
            "R",
            "revision",
            "--identity",
            "I",
            "commit",
            "msg",
        ],
    ] {
        let (base, _seen) = stub(vec![(200, ITEM)]);
        let (result, runner) = signed(&base, argv);
        assert_eq!(result, Ok(0), "{argv:?}");
        assert_eq!(message_of(&runner), "msg\n\nTask: TRK-5", "{argv:?}");
    }
}

#[test]
fn a_bare_double_dash_ends_the_flags() {
    let (base, _seen) = stub(vec![(200, ITEM)]);
    let (result, runner) = signed(&base, &["lore", "--task", "TRK-5", "--", "commit", "--", "-x"]);
    assert_eq!(result, Ok(0));
    assert_eq!(runner.calls.borrow()[0].args, ["commit", "--", "-x\n\nTask: TRK-5"]);
}

#[test]
fn a_subject_or_body_task_line_is_not_a_held_trailer() {
    let (base, _seen) = stub(vec![(200, ITEM)]);
    let (result, runner) = signed(
        &base,
        &[
            "lore",
            "--task",
            "TRK-5",
            "--",
            "commit",
            "Task: refactor\n\nTask: nothing\n\nbody",
        ],
    );
    assert_eq!(result, Ok(0));
    assert_eq!(
        message_of(&runner),
        "Task: refactor\n\nTask: nothing\n\nbody\n\nTask: TRK-5"
    );
}

#[test]
fn a_crlf_message_extends_its_trailer_paragraph() {
    let (base, _seen) = stub(vec![(200, ITEM)]);
    let (result, runner) = signed(
        &base,
        &["lore", "--task", "TRK-5", "--", "commit", "x\r\n\r\nClaude-Session: s"],
    );
    assert_eq!(result, Ok(0));
    assert_eq!(message_of(&runner), "x\n\nClaude-Session: s\nTask: TRK-5");
}

#[test]
fn a_task_flag_disagreeing_with_the_held_task_is_refused() {
    let (base, _seen) = stub(vec![(200, ITEM)]);
    let (result, runner) = signed(&base, &["lore", "--task", "TRK-6", "--", "commit", "x\n\nTask: TRK-5"]);
    assert!(matches!(result, Err(Fail::Usage(_))), "{result:?}");
    assert!(runner.calls.borrow().is_empty());
}

#[test]
fn a_get_item_server_error_refuses_without_running_lore() {
    let (base, _seen) = stub(vec![(503, "unavailable")]);
    let (result, runner) = signed(&base, &["lore", "--task", "TRK-5", "--", "commit", "x"]);
    assert!(matches!(result, Err(Fail::Failed { .. })), "{result:?}");
    assert!(runner.calls.borrow().is_empty());
    let (result, runner) = signed("http://127.0.0.1:9", &["lore", "--task", "TRK-5", "--", "commit", "x"]);
    assert!(matches!(result, Err(Fail::Failed { .. })), "{result:?}");
    assert!(runner.calls.borrow().is_empty());
}

#[test]
fn co_authored_by_suppresses_the_model_trailer() {
    let (base, _seen) = stub(vec![(200, ITEM)]);
    let argv = [
        "lore",
        "--task",
        "TRK-5",
        "--model",
        "opus",
        "--",
        "commit",
        "x\n\nCo-Authored-By: A <a@b>",
    ];
    let (result, runner) = signed(&base, &argv);
    assert_eq!(result, Ok(0));
    assert_eq!(message_of(&runner), "x\n\nCo-Authored-By: A <a@b>\nTask: TRK-5");
}

#[test]
fn a_message_holding_task_is_checked_not_doubled() {
    let (base, seen) = stub(vec![(200, ITEM)]);
    let (result, runner) = signed(&base, &["lore", "--", "commit", "x\n\nTask: TRK-5"]);
    assert_eq!(result, Ok(0));
    assert_eq!(message_of(&runner), "x\n\nTask: TRK-5");
    assert!(seen.recv_timeout(WAIT).unwrap().line.contains("TRK-5"));
}

#[test]
fn no_claim_or_several_claims_without_task_are_refused() {
    for answer in [r#"{"items":[],"next":""}"#, TWO_CLAIMS] {
        let (base, _seen) = stub(vec![(200, answer)]);
        let (result, runner) = signed(&base, &["lore", "--", "commit", "x"]);
        assert!(matches!(result, Err(Fail::Usage(_))), "{result:?}");
        assert!(runner.calls.borrow().is_empty());
    }
}

#[test]
fn an_unknown_key_is_refused_before_lore_runs() {
    let (base, _seen) = stub(vec![(404, "tracker: not found")]);
    let (result, runner) = signed(&base, &["lore", "--task", "TRK-99", "--", "commit", "x"]);
    assert!(
        matches!(result, Err(Fail::Failed { status: Some(404), .. })),
        "{result:?}"
    );
    assert!(runner.calls.borrow().is_empty());
}

#[test]
fn other_lore_commands_pass_through_untouched() {
    let (result, runner) = signed("http://127.0.0.1:9", &["lore", "--", "revision", "merge", "a message"]);
    assert_eq!(result, Ok(0));
    assert_eq!(runner.calls.borrow()[0].args, ["revision", "merge", "a message"]);
    let (result, _) = signed("http://127.0.0.1:9", &["lore", "--task", "TRK-5", "--", "status"]);
    assert!(matches!(result, Err(Fail::Usage(_))));
}

#[test]
fn lore_steps_with_a_dir_hand_it_to_the_runner_on_capture_run_and_info() {
    let dir = PathBuf::from("G:/slots/slot-1");
    let runner = Scripted::new(vec![
        (0, String::new()),
        (0, String::new()),
        (0, "  Latest: r1\n".into()),
    ]);
    let steps = LoreSteps {
        runner: &runner,
        program: "lore".into(),
        token: Some("t".into()),
        dir: Some(dir.clone()),
    };
    steps.capture(&["status"]).unwrap();
    steps.run(&["sync"]).unwrap();
    assert_eq!(steps.info("main").unwrap().0, "r1");
    assert_eq!(runner.commands(), ["status", "sync", "branch info main"]);
    assert_eq!(runner.dirs(), vec![Some(dir); 3]);
}

#[test]
fn lore_steps_set_the_token_and_remove_the_access_token_only_with_a_profile_token() {
    let runner = Scripted::new(vec![]);
    let steps = |token: Option<&str>| LoreSteps {
        runner: &runner,
        program: "lore".into(),
        token: token.map(String::from),
        dir: None,
    };
    let profile = steps(Some("t"));
    assert_eq!(profile.env(), [(TOKEN_VAR, "t")]);
    assert_eq!(profile.removed(), REMOVED_VARS);
    let operator = steps(None);
    assert!(operator.env().is_empty());
    assert!(operator.removed().is_empty());
}

#[test]
fn lore_command_sets_the_cwd_only_when_a_dir_is_given() {
    let dir = Path::new("G:/slots/slot-1");
    assert_eq!(command("lore", &[], &[], &[], Some(dir)).get_current_dir(), Some(dir));
    assert_eq!(command("lore", &[], &[], &[], None).get_current_dir(), None);
}

fn repository_call(argv: &[&str]) -> (Option<PathBuf>, Vec<String>) {
    let dir = root(true, false);
    let runner = Recording::new(0);
    assert_eq!(lore_with(&dir.env(), argv, &runner), Ok(0));
    let calls = runner.calls.borrow();
    (calls[0].dir.clone(), calls[0].args.clone())
}

#[test]
fn a_repository_flag_sets_the_cwd_before_or_after_the_subcommand_and_with_equals() {
    let repo = TempDir::new();
    let abs = repo.path.to_str().unwrap().to_string();
    let (dir, args) = repository_call(&["lore", "--", "--repository", &abs, "status"]);
    assert_eq!(
        (dir, args),
        (
            Some(repo.path.clone()),
            vec!["--repository".into(), abs.clone(), "status".into()]
        )
    );
    let (dir, args) = repository_call(&["lore", "--", "stage", "a.rs", "--repository", &abs]);
    assert_eq!(
        (dir, args),
        (
            Some(repo.path.clone()),
            vec!["stage".into(), "a.rs".into(), "--repository".into(), abs.clone()]
        )
    );
    let eq = format!("--repository={abs}");
    let (dir, args) = repository_call(&["lore", "--", "status", &eq]);
    assert_eq!((dir, args), (Some(repo.path.clone()), vec!["status".into(), eq]));
}

#[test]
fn a_relative_repository_is_made_absolute_in_the_cwd_and_the_argument() {
    let cwd = std::env::current_dir().unwrap();
    let want = cwd.join("../x");
    let (dir, args) = repository_call(&["lore", "--", "status", "--repository", "../x"]);
    assert_eq!(dir, Some(want.clone()));
    assert_eq!(
        args,
        ["status".to_string(), "--repository".into(), want.display().to_string()]
    );
    let (dir, args) = repository_call(&["lore", "--", "status", "--repository=../x"]);
    assert_eq!(dir, Some(want.clone()));
    assert_eq!(args, ["status".to_string(), format!("--repository={}", want.display())]);
}

#[test]
fn a_repository_after_a_bare_double_dash_or_none_leaves_the_cwd_alone() {
    let (dir, args) = repository_call(&["lore", "--", "stage", "--", "--repository", "../x"]);
    assert_eq!(dir, None);
    assert_eq!(args, ["stage", "--", "--repository", "../x"]);
    let (dir, _) = repository_call(&["lore", "--", "status"]);
    assert_eq!(dir, None);
}

fn find_with(runner: &Recording) -> Result<Option<String>, Fail> {
    let steps = LoreSteps {
        runner,
        program: "lore".into(),
        token: Some("t".into()),
        dir: None,
    };
    steps.find("swg-1")
}

#[test]
fn find_on_not_found_is_quiet_and_returns_none() {
    let runner = Recording::failing(crate::lore_steps::LORE_NOT_FOUND, "[Error] Not found");
    assert_eq!(find_with(&runner), Ok(None));
    let calls = runner.calls.borrow();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].all, "the probe must capture stderr instead of inheriting it");
}

#[test]
fn find_on_another_failure_carries_the_stderr() {
    let runner = Recording::failing(1, "[Error] boom\n");
    let Err(Fail::Failed { message, .. }) = find_with(&runner) else {
        panic!("expected a refusal");
    };
    assert!(
        message.contains("exited 1") && message.contains("[Error] boom"),
        "{message}"
    );
}
