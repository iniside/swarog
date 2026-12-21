//! Fixtures shared by the `mr` test modules: the signed-in caller and the scripted Lore runner.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use crate::auth::{self, Tokens};
use crate::config::Settings;
use crate::lore::Runner;
use serde_json::Value;

use crate::test_support::{profile, Seen, TempDir};
use crate::Fail;

pub(super) const PROJECT_ID: &str = "0b0b0b0b-0000-4000-8000-000000000001";

pub(super) fn caller(base: &str) -> TempDir {
    let dir = TempDir::new();
    let store = dir.store();
    let mut stored = profile(base);
    stored.project = Some("TRK".into());
    stored.projects.insert("TRK".into(), PROJECT_ID.into());
    store.save_profile("me", &stored).unwrap();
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
    dir
}

/// One Lore command the runner was asked to start, as its argument words.
pub(super) struct LoreCall {
    pub(super) args: String,
    pub(super) words: Vec<String>,
    pub(super) env: Vec<(String, String)>,
    pub(super) remove: Vec<String>,
    pub(super) dir: Option<PathBuf>,
}

/// Answers each Lore command in turn with a scripted exit code and stdout.
pub(super) struct Scripted {
    pub(super) answers: RefCell<VecDeque<(i32, String)>>,
    pub(super) calls: RefCell<Vec<LoreCall>>,
}

impl Scripted {
    pub(super) fn new(answers: Vec<(i32, String)>) -> Self {
        Scripted {
            answers: RefCell::new(answers.into()),
            calls: RefCell::new(Vec::new()),
        }
    }

    pub(super) fn answer(
        &self,
        program: &str,
        args: &[String],
        env: &[(&str, &str)],
        remove: &[&str],
        dir: Option<&Path>,
    ) -> (i32, String) {
        assert_eq!(program, "lore");
        let env = env
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();
        let remove = remove.iter().map(|name| name.to_string()).collect();
        self.calls.borrow_mut().push(LoreCall {
            args: args.join(" "),
            words: args.to_vec(),
            env,
            remove,
            dir: dir.map(Path::to_path_buf),
        });
        self.answers
            .borrow_mut()
            .pop_front()
            .expect("an unscripted lore command")
    }

    pub(super) fn commands(&self) -> Vec<String> {
        self.calls.borrow().iter().map(|call| call.args.clone()).collect()
    }

    pub(super) fn dirs(&self) -> Vec<Option<PathBuf>> {
        self.calls.borrow().iter().map(|call| call.dir.clone()).collect()
    }
}

impl Runner for Scripted {
    fn run(
        &self,
        program: &str,
        args: &[String],
        env: &[(&str, &str)],
        remove: &[&str],
        dir: Option<&Path>,
    ) -> Result<i32, Fail> {
        Ok(self.answer(program, args, env, remove, dir).0)
    }

    fn capture(
        &self,
        program: &str,
        args: &[String],
        env: &[(&str, &str)],
        remove: &[&str],
        dir: Option<&Path>,
    ) -> Result<(i32, String), Fail> {
        Ok(self.answer(program, args, env, remove, dir))
    }
}

/// `lore branch info` output for branch `feature` as v0.16.0 prints it, with its colour codes.
pub(super) fn info(latest: &str) -> (i32, String) {
    info_of("feature", latest)
}

/// `lore branch info` output for branch `name`.
pub(super) fn info_of(name: &str, latest: &str) -> (i32, String) {
    (0, format!("\u{1b}[1mBranch\u{1b}[32m {name}\u{1b}[0m\n  \u{1b}[1mID: \u{1b}[0mb-1\n  \u{1b}[1mLatest: \u{1b}[0m{latest}\n  \u{1b}[1mRemote Latest: \u{1b}[0mremote\n"))
}

pub(super) fn ok() -> (i32, String) {
    (0, String::new())
}

/// `caller` with a fresh Lore session in the profile's Lore slot.
pub(super) fn lore_caller(base: &str) -> TempDir {
    let dir = caller(base);
    let store = dir.store();
    let mut me = store.profile("me").unwrap().unwrap();
    me.lore_client_id = "lore-cli".into();
    store.save_profile("me", &me).unwrap();
    let tokens = Tokens {
        access_token: "lore-access".into(),
        refresh_token: None,
        expires_at: auth::now_secs() + 900,
    };
    auth::save(&store, "me", auth::Slot::Lore, &tokens).unwrap();
    dir
}

pub(super) fn body(seen: &Seen) -> Value {
    serde_json::from_str(&seen.body).unwrap()
}

pub(super) fn post(path: &str) -> String {
    format!("POST {path} HTTP/1.1")
}

pub(super) fn refusal(result: Result<(), Fail>) -> String {
    match result {
        Err(Fail::Failed { message, .. }) => message,
        other => panic!("expected a refusal, got {other:?}"),
    }
}
