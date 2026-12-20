//! `main commit` with a stub main folder, a fake git and a fake Lore runner sharing one journal.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use super::*;
use crate::slots::Held;
use crate::step::EXIT_WRONG_BRANCH;
use crate::test_support::TempDir;

const MESSAGE: &str = "feat(x): add y (some-plan step 1)\n\nBody line.\n\nCo-Authored-By: Someone <s@example.com>\n";
const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
const LOG: &str = "log --first-parent -n 50 -z --format=%H%n%B";

type Journal = RefCell<Vec<String>>;

struct FakeGit<'j> {
    journal: &'j Journal,
    logs: RefCell<VecDeque<String>>,
    status: String,
}

impl GitRunner for FakeGit<'_> {
    fn run(&self, args: &[&str]) -> Result<String, Fail> {
        self.journal.borrow_mut().push(format!("git {}", args.join(" ")));
        Ok(match args[0] {
            "log" => self.logs.borrow_mut().pop_front().unwrap_or_default(),
            "status" => self.status.clone(),
            _ => String::new(),
        })
    }
}

struct FakeLore<'j> {
    journal: &'j Journal,
    codes: RefCell<VecDeque<i32>>,
    targets: RefCell<Option<String>>,
}

impl Runner for FakeLore<'_> {
    fn run(
        &self,
        program: &str,
        args: &[String],
        env: &[(&str, &str)],
        remove: &[&str],
        dir: Option<&Path>,
    ) -> Result<i32, Fail> {
        assert_eq!(program, "lore");
        assert_eq!(env, [(TOKEN_VAR, "token-1")]);
        assert_eq!(remove, REMOVED_VARS);
        if args[0] == "stage" {
            *self.targets.borrow_mut() = Some(fs::read_to_string(&args[2]).unwrap());
        }
        let dir = dir.map_or("-".to_string(), |dir| dir.display().to_string());
        self.journal
            .borrow_mut()
            .push(format!("lore {} @{dir}", args.join(" ")));
        Ok(self.codes.borrow_mut().pop_front().unwrap_or(0))
    }

    fn capture(
        &self,
        _: &str,
        args: &[String],
        _: &[(&str, &str)],
        _: &[&str],
        _: Option<&Path>,
    ) -> Result<(i32, String), Fail> {
        panic!("main commit captures no Lore output: {args:?}")
    }
}

struct StubMain<'j> {
    dir: PathBuf,
    journal: &'j Journal,
}

struct Hold<'a>(&'a Journal);

impl Drop for Hold<'_> {
    fn drop(&mut self) {
        self.0.borrow_mut().push("release".to_string());
    }
}

impl MainFolder for StubMain<'_> {
    fn dir(&self) -> Result<PathBuf, Fail> {
        Ok(self.dir.clone())
    }

    fn lock<'a>(&'a self, _: &Store, _: &str, _: &mut dyn Write) -> Result<Box<dyn Held + 'a>, Fail> {
        self.journal.borrow_mut().push("acquire".to_string());
        Ok(Box::new(Hold(self.journal)))
    }
}

struct Setup {
    config: TempDir,
    folder: TempDir,
    files: TempDir,
}

impl Setup {
    fn new(git_dir: bool) -> Self {
        let folder = TempDir::new();
        fs::create_dir_all(folder.path.join(".lore")).unwrap();
        if git_dir {
            fs::create_dir_all(folder.path.join(".git")).unwrap();
        }
        Setup {
            config: TempDir::new(),
            folder,
            files: TempDir::new(),
        }
    }

    fn root(&self) -> String {
        self.folder.path.display().to_string().replace('\\', "/")
    }

    fn request(&self, paths: &str) -> Result<Request, Fail> {
        let message = self.files.path.join("msg.txt");
        let listed = self.files.path.join("paths.txt");
        fs::write(&message, MESSAGE).unwrap();
        fs::write(&listed, paths).unwrap();
        read_request(&self.folder.path, &message, &listed)
    }
}

struct Ran {
    result: Result<i32, Fail>,
    journal: Vec<String>,
    targets: Option<String>,
}

fn run(setup: &Setup, request: &Request, logs: &[String], status: &str, codes: &[i32]) -> Ran {
    let journal = Journal::default();
    let git = FakeGit {
        journal: &journal,
        logs: RefCell::new(logs.iter().cloned().collect()),
        status: status.to_string(),
    };
    let runner = FakeLore {
        journal: &journal,
        codes: RefCell::new(codes.iter().copied().collect()),
        targets: RefCell::new(None),
    };
    let main = StubMain {
        dir: setup.folder.path.clone(),
        journal: &journal,
    };
    let lore = LoreRun {
        runner: &runner,
        program: "lore",
        token: "token-1",
    };
    let store = setup.config.store();
    let result = commit(&store, &main, &git, &lore, request, &mut Vec::new(), &mut Vec::new());
    let targets = runner.targets.borrow().clone();
    Ran {
        result,
        journal: journal.into_inner(),
        targets,
    }
}

fn held(message: &str) -> String {
    format!("{SHA}\n{message}\n")
}

fn lore_steps(dir: &Path, targets: &str) -> Vec<String> {
    let dir = dir.display();
    vec![
        format!("lore sync main@LATEST @{dir}"),
        format!("lore stage --targets {targets} @{dir}"),
        format!("lore commit {MESSAGE} @{dir}"),
        format!("lore push @{dir}"),
    ]
}

fn targets_arg(journal: &[String]) -> String {
    let stage = journal
        .iter()
        .find(|line| line.starts_with("lore stage"))
        .expect("a stage");
    stage["lore stage --targets ".len()..stage.rfind(" @").unwrap()].to_string()
}

#[test]
fn git_add_and_commit_then_the_lore_commit_run_in_order_in_the_main_folder_inside_one_lock_hold() {
    let setup = Setup::new(true);
    let root = setup.root();
    let request = setup.request(&format!("a.rs\ngone.rs\n{root}/new.rs\n")).unwrap();
    let status = " M a.rs\0 D gone.rs\0?? new.rs\0";
    let ran = run(&setup, &request, &["".to_string(), held(MESSAGE)], status, &[]);
    assert_eq!(ran.result, Ok(0));
    let targets = targets_arg(&ran.journal);
    let specs = ":(top,literal)a.rs :(top,literal)gone.rs :(top,literal)new.rs";
    let mut expected = vec![
        "acquire".to_string(),
        format!("git {LOG}"),
        "git status --porcelain -z --untracked-files=all".to_string(),
        "git status --porcelain -z".to_string(),
        format!("git add -- {specs}"),
        format!(
            "git commit --cleanup=verbatim -F {} -- {specs}",
            request.message_file.display()
        ),
        format!("git {LOG}"),
    ];
    expected.extend(lore_steps(&setup.folder.path, &targets));
    expected.push("release".to_string());
    assert_eq!(ran.journal, expected);
    assert!(request.message_file.is_absolute());
    assert!(!Path::new(&targets).exists(), "the targets file is removed");
}

#[test]
fn the_targets_file_lists_every_path_absolute_a_deleted_one_included() {
    let setup = Setup::new(true);
    let root = setup.root();
    let request = setup.request("src/a.rs\nold/name.rs\nnew/name.rs\n").unwrap();
    let status = " M src/a.rs\0R  new/name.rs\0old/name.rs\0";
    let ran = run(&setup, &request, &["".to_string(), held(MESSAGE)], status, &[]);
    assert_eq!(ran.result, Ok(0));
    assert_eq!(
        ran.targets.as_deref(),
        Some(format!("{root}/src/a.rs\n{root}/old/name.rs\n{root}/new/name.rs\n").as_str())
    );
}

#[test]
fn the_lore_commit_message_is_the_git_message_unchanged() {
    let setup = Setup::new(true);
    let request = setup.request("a.rs\n").unwrap();
    let ran = run(&setup, &request, &["".to_string(), held(MESSAGE)], " M a.rs\0", &[]);
    assert_eq!(ran.result, Ok(0));
    let suffix = format!(" @{}", setup.folder.path.display());
    let commit = ran
        .journal
        .iter()
        .find(|line| line.starts_with("lore commit "))
        .unwrap();
    assert_eq!(&commit["lore commit ".len()..commit.len() - suffix.len()], MESSAGE);
    assert!(!commit.contains("Task:") && !commit.contains("Agent:") && !commit.contains("Model:"));
}

#[test]
fn a_found_git_commit_skips_the_git_refusals_and_the_git_part() {
    let setup = Setup::new(true);
    let request = setup.request("a.rs\n").unwrap();
    let older = format!("{}\n{}\n", "f".repeat(40), "chore: older");
    let log = format!("{older}\0{}", held(MESSAGE));
    let ran = run(&setup, &request, &[log], "M  other.rs\0", &[]);
    assert_eq!(ran.result, Ok(0));
    let targets = targets_arg(&ran.journal);
    let mut expected = vec!["acquire".to_string(), format!("git {LOG}")];
    expected.extend(lore_steps(&setup.folder.path, &targets));
    expected.push("release".to_string());
    assert_eq!(ran.journal, expected);
}

fn wrote_nothing(journal: &[String]) {
    assert!(
        journal
            .iter()
            .all(|line| !line.starts_with("git add") && !line.starts_with("git commit") && !line.starts_with("lore")),
        "{journal:?}"
    );
}

#[test]
fn a_path_git_does_not_see_changed_is_refused_with_nothing_written() {
    let setup = Setup::new(true);
    let request = setup.request("a.rs\nclean.rs\n").unwrap();
    let ran = run(&setup, &request, &["".to_string()], " M a.rs\0", &[]);
    let fail = ran.result.unwrap_err();
    assert!(fail.message().contains("not changed in git: clean.rs"), "{fail:?}");
    wrote_nothing(&ran.journal);
}

#[test]
fn a_staged_path_outside_the_paths_file_is_refused_with_140_and_nothing_written() {
    let setup = Setup::new(true);
    let request = setup.request("a.rs\n").unwrap();
    let ran = run(&setup, &request, &["".to_string()], " M a.rs\0M  copy.rs\0", &[]);
    match ran.result {
        Err(Fail::Step {
            code, state, message, ..
        }) => {
            assert_eq!((code, state.as_str()), (EXIT_COPY_BLOCKED, "staged-outside"));
            assert!(message.contains("copy.rs"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    wrote_nothing(&ran.journal);
}

#[test]
fn a_folder_that_is_not_the_main_folder_is_refused_before_the_lock() {
    let setup = Setup::new(false);
    let request = setup.request("a.rs\n").unwrap();
    let ran = run(&setup, &request, &[], " M a.rs\0", &[]);
    match ran.result {
        Err(Fail::Step { code, state, .. }) => {
            assert_eq!((code, state.as_str()), (EXIT_WRONG_BRANCH, "not-main-folder"))
        }
        other => panic!("{other:?}"),
    }
    assert!(ran.journal.is_empty(), "{:?}", ran.journal);
}

#[test]
fn an_empty_paths_file_an_empty_message_and_a_path_outside_the_folder_are_refused_before_anything_runs() {
    let setup = Setup::new(true);
    assert!(matches!(setup.request("\n  \n"), Err(Fail::Usage(text)) if text.contains("no path to commit")));
    assert!(
        matches!(setup.request("G:/elsewhere/a.rs\n"), Err(Fail::Usage(text)) if text.contains("not under the main folder"))
    );
    let empty = setup.files.path.join("empty.txt");
    let listed = setup.files.path.join("listed.txt");
    fs::write(&empty, "\n").unwrap();
    fs::write(&listed, "a.rs\n").unwrap();
    assert!(
        matches!(read_request(&setup.folder.path, &empty, &listed), Err(Fail::Usage(text)) if text.contains("the message is empty"))
    );
}

#[test]
fn a_failed_lore_step_stops_the_rest_and_says_the_git_commit_is_made() {
    let setup = Setup::new(true);
    let request = setup.request("a.rs\n").unwrap();
    let ran = run(
        &setup,
        &request,
        &["".to_string(), held(MESSAGE)],
        " M a.rs\0",
        &[0, 0, 7],
    );
    let fail = ran.result.unwrap_err();
    assert!(
        fail.message().contains("`lore commit` exited 7") && fail.message().contains(SHA),
        "{fail:?}"
    );
    assert!(
        !ran.journal.iter().any(|line| line.starts_with("lore push")),
        "{:?}",
        ran.journal
    );
    assert_eq!(ran.journal.last().map(String::as_str), Some("release"));
    assert!(!Path::new(&targets_arg(&ran.journal)).exists());
}
