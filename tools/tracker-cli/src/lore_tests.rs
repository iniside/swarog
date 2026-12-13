use std::cell::RefCell;

use super::*;
use crate::args;
use crate::auth::Tokens;
use crate::config::{Env, Settings};
use crate::test_support::{profile, TempDir};

/// One child the runner was asked to start.
#[derive(Debug)]
struct Call {
    program: String,
    args: Vec<String>,
    env: Vec<(String, String)>,
    remove: Vec<String>,
}

/// Records each call and answers with a fixed exit code.
struct Recording {
    calls: RefCell<Vec<Call>>,
    code: i32,
}

impl Recording {
    fn new(code: i32) -> Self {
        Recording { calls: RefCell::new(Vec::new()), code }
    }

    fn record(&self, program: &str, args: &[String], env: &[(&str, &str)], remove: &[&str]) {
        let env = env.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect();
        let remove = remove.iter().map(|name| name.to_string()).collect();
        self.calls.borrow_mut().push(Call { program: program.to_string(), args: args.to_vec(), env, remove });
    }
}

impl Runner for Recording {
    fn run(&self, program: &str, args: &[String], env: &[(&str, &str)], remove: &[&str]) -> Result<i32, Fail> {
        self.record(program, args, env, remove);
        Ok(self.code)
    }

    fn capture(&self, program: &str, args: &[String], env: &[(&str, &str)], remove: &[&str]) -> Result<(i32, String), Fail> {
        self.record(program, args, env, remove);
        Ok((self.code, String::new()))
    }
}

/// A config root whose default profile `me` holds a fresh Lore session, unless `lore` is false.
fn root(lore: bool, inherited: bool) -> TempDir {
    let dir = TempDir::new();
    let store = dir.store();
    let mut me = profile("http://127.0.0.1:9");
    me.lore_client_id = "lore-cli".into();
    me.api_key_inherited = inherited;
    store.save_profile("me", &me).unwrap();
    store.save_settings(&Settings { default_profile: Some("me".into()) }).unwrap();
    let main = Tokens { access_token: "main-access".into(), refresh_token: None, expires_at: auth::now_secs() + 900 };
    auth::save(&store, "me", Slot::Main, &main).unwrap();
    if lore {
        let tokens = Tokens { access_token: "lore-access".into(), refresh_token: None, expires_at: auth::now_secs() + 900 };
        auth::save(&store, "me", Slot::Lore, &tokens).unwrap();
    }
    dir
}

/// Runs `tracker <argv>` through the lore command with the recording runner.
fn lore_with(env: &Env, argv: &[&str], runner: &Recording) -> Result<i32, Fail> {
    let argv: Vec<String> = argv.iter().map(|arg| arg.to_string()).collect();
    let args = args::parse(&argv).unwrap();
    let ctx = Ctx { env, json: args.json, profile: args.profile.clone() };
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
    assert!(call.args.iter().all(|arg| !arg.contains("lore-access") && !arg.contains("main-access")));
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
    assert!(message.contains("tracker agent session") && message.contains("--lore-client"), "{message}");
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
    assert!(matches!(lore_with(&dir.env(), &["lore", "--project", "x", "--", "status"], &runner), Err(Fail::Usage(_))));
    assert!(runner.calls.borrow().is_empty());
}

#[test]
fn lore_access_token_is_removed_from_the_child_env_for_run_and_capture() {
    let dir = root(true, false);
    let runner = Recording::new(0);
    assert_eq!(lore_with(&dir.env(), &["lore", "--", "status"], &runner), Ok(0));
    runner.capture("lore", &[], &[], REMOVED_VARS).unwrap();
    let calls = runner.calls.borrow();
    assert_eq!(calls.len(), 2);
    for call in calls.iter() {
        assert!(call.remove.iter().any(|name| name == "LORE_ACCESS_TOKEN"), "{call:?}");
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
        assert!(matches!(lore_with(&dir.env(), argv, &runner), Err(Fail::Usage(_))), "{argv:?}");
    }
    assert!(runner.calls.borrow().is_empty());
}

#[test]
fn json_after_the_separator_goes_to_the_child() {
    let dir = root(true, false);
    let runner = Recording::new(0);
    assert_eq!(lore_with(&dir.env(), &["lore", "--profile", "me", "--", "status", "--json"], &runner), Ok(0));
    assert_eq!(runner.calls.borrow()[0].args, ["status", "--json"]);
}
