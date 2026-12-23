//! `main commit` with a stub main folder, a fake git and a fake Lore runner sharing one journal.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use super::*;
use crate::slots::Held;
use crate::step::EXIT_WRONG_BRANCH;
use crate::test_support::{run as cli, TempDir};

const MESSAGE: &str = "feat(x): add y (some-plan step 1)\n\nBody line.\n\nCo-Authored-By: Someone <s@example.com>\n";
const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
const LOG: &str = "log --first-parent -n 50 -z --format=%H%n%B";
const MAIN_ID: &str = "841d8dc0fb89edd5855665968a8ed2a4";
const OTHER_ID: &str = "01a292da261777689f32c2289fa7e875";
const HEAD: &str = "59ea0898182010c97af9dd761fe0df8076a9a96991d3f53cb7406ed37b3afe93";
const PARENT: &str = "8ca28caa338a24432aedea8b54b9ea74506c404d344673c19cf30d74dc51a1ef";

struct Folder {
    branch: &'static str,
    ahead: bool,
    remote_ahead: bool,
    head_message: String,
}

impl Folder {
    fn on_main(ahead: bool, head_message: &str) -> Self {
        Folder {
            branch: MAIN_ID,
            ahead,
            remote_ahead: false,
            head_message: head_message.to_string(),
        }
    }
}

fn branch_info(id: &str) -> String {
    let id = if id == "main" { MAIN_ID } else { id };
    let name = if id == MAIN_ID { "main" } else { "swg-9" };
    format!("Branch {name}\n  ID: {id}\n  Latest: {HEAD}\n  Remote Latest: {HEAD}\n")
}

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
    folder: Folder,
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
        assert!(env.is_empty() && remove.is_empty(), "{env:?} {remove:?}");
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
        env: &[(&str, &str)],
        remove: &[&str],
        _: Option<&Path>,
    ) -> Result<(i32, String), Fail> {
        assert!(env.is_empty() && remove.is_empty(), "{env:?} {remove:?}");
        self.journal.borrow_mut().push(format!("read lore {}", args.join(" ")));
        let words: Vec<&str> = args.iter().map(String::as_str).collect();
        let folder = &self.folder;
        let name = if folder.branch == MAIN_ID { "main" } else { "swg-9" };
        let complete = r#"{"tagName":"complete","data":{"status":0}}"#;
        Ok(match words.as_slice() {
            ["--json", "status"] => (
                0,
                format!(
                    "{}\n{complete}\n",
                    serde_json::json!({"tagName": "repositoryStatusRevision", "data": {
                        "branch": folder.branch, "branchName": name, "revision": HEAD, "revisionNumber": 7,
                        "isLocalAhead": i64::from(folder.ahead), "isRemoteAhead": i64::from(folder.remote_ahead)
                    }})
                ),
            ),
            ["--json", "revision", "info", HEAD] => (
                0,
                format!(
                    "{}\n{}\n{complete}\n",
                    serde_json::json!({"tagName": "revisionInfo", "data": {"revisionNumber": 7, "parent": [PARENT, ""]}}),
                    serde_json::json!({"tagName": "metadata", "data": {"key": "message", "value": {"tagName": "string", "data": folder.head_message}}})
                ),
            ),
            ["branch", "info", id] => (0, branch_info(id)),
            _ => panic!("unexpected Lore read: {args:?}"),
        })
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
    out: String,
}

fn run(setup: &Setup, request: &Request, logs: &[String], status: &str, codes: &[i32]) -> Ran {
    run_on(
        setup,
        request,
        logs,
        status,
        codes,
        Folder::on_main(false, "chore: older"),
    )
}

fn run_on(setup: &Setup, request: &Request, logs: &[String], status: &str, codes: &[i32], folder: Folder) -> Ran {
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
        folder,
    };
    let main = StubMain {
        dir: setup.folder.path.clone(),
        journal: &journal,
    };
    let lore = LoreRun {
        runner: &runner,
        program: "lore",
        token: None,
    };
    let store = setup.config.store();
    let mut out = Vec::new();
    let result = commit(&store, &main, &git, &lore, request, &mut out, &mut Vec::new());
    let targets = runner.targets.borrow().clone();
    Ran {
        result,
        journal: journal.into_inner(),
        targets,
        out: String::from_utf8(out).unwrap(),
    }
}

fn held(message: &str) -> String {
    format!("{SHA}\n{message}\n")
}

fn before_git() -> Vec<String> {
    vec![
        "acquire".to_string(),
        "read lore branch info main".to_string(),
        "read lore --json status".to_string(),
    ]
}

fn head_read() -> String {
    format!("read lore --json revision info {HEAD}")
}

fn lore_steps(dir: &Path, targets: &str) -> Vec<String> {
    let dir = dir.display();
    vec![
        head_read(),
        format!("lore sync main@LATEST @{dir}"),
        format!("lore stage --targets {targets} --offline @{dir}"),
        format!("lore commit {MESSAGE} @{dir}"),
        format!("lore push @{dir}"),
    ]
}

fn targets_arg(journal: &[String]) -> String {
    let stage = journal
        .iter()
        .find(|line| line.starts_with("lore stage"))
        .expect("a stage");
    stage["lore stage --targets ".len()..stage.rfind(" --offline @").unwrap()].to_string()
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
    let mut expected = before_git();
    expected.extend([
        format!("git {LOG}"),
        "git status --porcelain -z --untracked-files=all".to_string(),
        "git status --porcelain -z".to_string(),
        format!("git add -- {specs}"),
        format!(
            "git commit --cleanup=verbatim -F {} -- {specs}",
            request.message_file.display()
        ),
        format!("git {LOG}"),
    ]);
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
    let mut expected = before_git();
    expected.push(format!("git {LOG}"));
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
    match ran.result {
        Err(Fail::Step {
            code,
            state,
            next,
            message,
        }) => {
            assert_eq!((code, state.as_str(), next), (EXIT_NOT_CHANGED, "not-changed", None));
            assert!(message.contains("not changed in git: clean.rs"), "{message}");
        }
        other => panic!("{other:?}"),
    }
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
fn a_profile_without_a_lore_session_gets_no_token_lookup() {
    let setup = Setup::new(true);
    let dir = TempDir::new();
    let message = setup.files.path.join("message.txt");
    let paths = setup.files.path.join("paths.txt");
    fs::write(&message, MESSAGE).unwrap();
    fs::write(&paths, "a.rs\n").unwrap();
    let (code, _, err) = cli(
        &dir.env(),
        &[
            "main",
            "commit",
            "--message-file",
            message.to_str().unwrap(),
            "--paths-file",
            paths.to_str().unwrap(),
        ],
    );
    assert!(!err.contains("holds no Lore session"), "{err}");
    assert!(
        err.contains("not-main-folder") || err.contains("main folder"),
        "{code} {err}"
    );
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

fn rerun_of(request: &Request) -> String {
    format!(
        "tracker main commit --message-file {} --paths-file {}",
        request.message_file.display(),
        request.paths_file.display()
    )
}

#[test]
fn a_rerun_after_a_failed_push_runs_only_the_push() {
    let setup = Setup::new(true);
    let request = setup.request("a.rs\n").unwrap();
    let ran = run_on(
        &setup,
        &request,
        &[held(MESSAGE)],
        " M other.rs\0",
        &[],
        Folder::on_main(true, MESSAGE.trim_end()),
    );
    assert_eq!(ran.result, Ok(0));
    let mut expected = before_git();
    expected.extend([
        format!("git {LOG}"),
        head_read(),
        format!("lore push @{}", setup.folder.path.display()),
        "release".to_string(),
    ]);
    assert_eq!(ran.journal, expected);
}

fn is_push_refused(result: &Result<i32, Fail>) {
    match result {
        Err(Fail::Step {
            code,
            state,
            next,
            message,
        }) => {
            assert_eq!(*code, crate::step::EXIT_PUSH_REFUSED, "{result:?}");
            assert_eq!(state, "push-refused");
            assert_eq!(next.as_deref(), Some("tracker lore -- sync main@LATEST"));
            assert!(
                message.contains(SHA) && message.contains("`tracker lore -- push`"),
                "{message}"
            );
        }
        _ => panic!("not a push refusal: {result:?}"),
    }
}

#[test]
fn a_push_only_rerun_whose_push_lore_refuses_with_41_or_42_is_132_with_the_sync_recovery_and_nothing_after_the_push() {
    for refused in [41, 42] {
        let setup = Setup::new(true);
        let request = setup.request("a.rs\n").unwrap();
        let ran = run_on(
            &setup,
            &request,
            &[held(MESSAGE)],
            "",
            &[refused],
            Folder::on_main(true, MESSAGE),
        );
        is_push_refused(&ran.result);
        let mut expected = before_git();
        expected.extend([
            format!("git {LOG}"),
            head_read(),
            format!("lore push @{}", setup.folder.path.display()),
            "release".to_string(),
        ]);
        assert_eq!(ran.journal, expected, "push exit {refused}");
    }
}

#[test]
fn a_push_only_rerun_with_the_remote_ahead_is_132_before_any_push() {
    let setup = Setup::new(true);
    let request = setup.request("a.rs\n").unwrap();
    let mut folder = Folder::on_main(true, MESSAGE);
    folder.remote_ahead = true;
    let ran = run_on(&setup, &request, &[held(MESSAGE)], "", &[], folder);
    is_push_refused(&ran.result);
    let mut expected = before_git();
    expected.extend([format!("git {LOG}"), head_read(), "release".to_string()]);
    assert_eq!(ran.journal, expected);
}

#[test]
fn a_first_run_whose_push_lore_refuses_with_41_is_132_with_the_sync_recovery() {
    let setup = Setup::new(true);
    let request = setup.request("a.rs\n").unwrap();
    let ran = run(
        &setup,
        &request,
        &["".to_string(), held(MESSAGE)],
        " M a.rs\0",
        &[0, 0, 0, 41],
    );
    is_push_refused(&ran.result);
    assert_eq!(
        ran.journal.iter().rev().nth(1).map(String::as_str),
        Some(format!("lore push @{}", setup.folder.path.display()).as_str())
    );
    assert_eq!(ran.journal.last().map(String::as_str), Some("release"));
}

#[test]
fn a_rerun_after_a_failed_lore_commit_runs_sync_stage_commit_and_push() {
    let setup = Setup::new(true);
    let request = setup.request("a.rs\n").unwrap();
    let first = run(
        &setup,
        &request,
        &["".to_string(), held(MESSAGE)],
        " M a.rs\0",
        &[0, 0, 9],
    );
    assert!(
        matches!(
            first.result,
            Err(Fail::Step {
                code: EXIT_LORE_UNFINISHED,
                ..
            })
        ),
        "{:?}",
        first.result
    );
    let again = run(&setup, &request, &[held(MESSAGE)], "M  a.rs\0", &[]);
    assert_eq!(again.result, Ok(0));
    let targets = targets_arg(&again.journal);
    let mut expected = before_git();
    expected.push(format!("git {LOG}"));
    expected.extend(lore_steps(&setup.folder.path, &targets));
    expected.push("release".to_string());
    assert_eq!(again.journal, expected);
}

#[test]
fn a_pushed_head_with_the_message_is_already_committed_and_nothing_runs() {
    let setup = Setup::new(true);
    let request = setup.request("a.rs\n").unwrap();
    let ran = run_on(
        &setup,
        &request,
        &[held(MESSAGE)],
        "",
        &[],
        Folder::on_main(false, MESSAGE),
    );
    assert_eq!(ran.result, Ok(0));
    assert!(ran.out.contains("already committed"), "{}", ran.out);
    let mut expected = before_git();
    expected.extend([format!("git {LOG}"), head_read(), "release".to_string()]);
    assert_eq!(ran.journal, expected);
}

#[test]
fn each_failed_lore_step_exits_142_with_the_rerun_as_next_and_runs_nothing_after_it() {
    let setup = Setup::new(true);
    let request = setup.request("a.rs\n").unwrap();
    let words = ["sync", "stage", "commit", "push"];
    for (at, word) in words.iter().enumerate() {
        let mut codes = vec![0; at];
        codes.push(5);
        let ran = run(&setup, &request, &[held(MESSAGE)], "", &codes);
        match &ran.result {
            Err(Fail::Step {
                code,
                state,
                next,
                message,
            }) => {
                assert_eq!((*code, state.as_str()), (EXIT_LORE_UNFINISHED, "lore-unfinished"));
                assert_eq!(next.as_deref(), Some(rerun_of(&request).as_str()));
                assert!(message.contains(&format!("`lore {word}` exited 5")), "{message}");
            }
            other => panic!("{other:?}"),
        }
        let writes = ran.journal.iter().filter(|line| line.starts_with("lore ")).count();
        assert_eq!(writes, at + 1, "{:?}", ran.journal);
        assert_eq!(ran.journal.last().map(String::as_str), Some("release"));
    }
    let ran = run_on(
        &setup,
        &request,
        &[held(MESSAGE)],
        "",
        &[5],
        Folder::on_main(true, MESSAGE),
    );
    assert!(
        matches!(&ran.result, Err(Fail::Step { code: EXIT_LORE_UNFINISHED, next: Some(next), .. }) if *next == rerun_of(&request)),
        "{:?}",
        ran.result
    );
}

#[test]
fn a_main_folder_on_another_branch_is_refused_with_111_before_any_git_or_lore_step_and_the_lock_released() {
    let setup = Setup::new(true);
    let request = setup.request("a.rs\n").unwrap();
    let folder = Folder {
        remote_ahead: false,
        branch: OTHER_ID,
        ahead: false,
        head_message: "chore: older".to_string(),
    };
    let ran = run_on(&setup, &request, &["".to_string()], " M a.rs\0", &[], folder);
    match ran.result {
        Err(Fail::Step {
            code,
            state,
            next,
            message,
        }) => {
            assert_eq!((code, state.as_str(), next), (EXIT_WRONG_BRANCH, "wrong-branch", None));
            assert!(message.contains("is on swg-9, not on main"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    let mut expected = before_git();
    expected.extend([format!("read lore branch info {MAIN_ID}"), "release".to_string()]);
    assert_eq!(ran.journal, expected);
}
