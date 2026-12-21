//! `step finish` with a slot lease: the merge in the slot, the sync and the copy in the main folder under one hold of the
//! main-folder lock, then the lease freed and the slot swept.

use std::cell::RefCell;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use super::*;
use crate::config::Store;
use crate::slots::{leased, main_lock, Held};
use crate::test_support::lease;

const SWEEP: [(&str, &str); 1] = [("TRACKER_SLOT_SWEEP", "sweeper")];

/// A main folder in `dir` whose lock records the Lore and git command counts at acquire and at release.
struct FakeMain<'r> {
    dir: PathBuf,
    runner: &'r Scripted,
    git: &'r FakeGit,
    log: RefCell<Vec<(&'static str, usize, usize)>>,
}

impl FakeMain<'_> {
    fn mark(&self, what: &'static str) {
        let counts = (what, self.runner.commands().len(), self.git.calls.borrow().len());
        self.log.borrow_mut().push(counts);
    }
}

struct Hold<'a, 'r>(&'a FakeMain<'r>);

impl Drop for Hold<'_, '_> {
    fn drop(&mut self) {
        self.0.mark("release");
    }
}

impl MainFolder for FakeMain<'_> {
    fn dir(&self) -> Result<PathBuf, Fail> {
        Ok(self.dir.clone())
    }

    fn lock<'a>(&'a self, _: &Store, _: &str, _: &mut dyn Write) -> Result<Box<dyn Held + 'a>, Fail> {
        self.mark("acquire");
        Ok(Box::new(Hold(self)))
    }
}

/// A main folder in `dir` under the real [`main_lock`].
struct RealMain(PathBuf);

impl MainFolder for RealMain {
    fn dir(&self) -> Result<PathBuf, Fail> {
        Ok(self.0.clone())
    }

    fn lock<'a>(&'a self, store: &Store, command: &str, err: &mut dyn Write) -> Result<Box<dyn Held + 'a>, Fail> {
        Ok(Box::new(main_lock(store, command, err)?))
    }
}

/// A folder holding `.lore` and `.git`.
fn main_folder() -> TempDir {
    let folder = TempDir::new();
    fs::create_dir_all(folder.path.join(".lore")).unwrap();
    fs::create_dir_all(folder.path.join(".git")).unwrap();
    folder
}

fn fake<'r>(dir: &Path, runner: &'r Scripted, git: &'r FakeGit) -> FakeMain<'r> {
    FakeMain {
        dir: dir.to_path_buf(),
        runner,
        git,
        log: RefCell::new(Vec::new()),
    }
}

fn mergeable() -> Vec<(u16, &'static str)> {
    vec![
        (200, item("in-progress")),
        (200, view("open", true)),
        (200, claims(true)),
        (200, claims(true)),
        (200, EVENT),
    ]
}

fn merged() -> Vec<(u16, &'static str)> {
    vec![(200, item("in-progress")), (200, view("merged", true)), (200, EVENT)]
}

/// The slot's merge and revision read, then the main folder's sync, status and diff, then the sweep.
fn merge_and_copy() -> Vec<(i32, String)> {
    let mut lore = merging(0);
    lore.extend([
        (0, REVISION_INFO.to_string()),
        on_main(4380),
        ok(),
        on_main(4382),
        (0, REVISION_DIFF.to_string()),
        ok(),
    ]);
    lore
}

fn copy_git(copy: &str) -> Vec<Result<String, Fail>> {
    vec![Ok(String::new()), Ok(String::new()), Ok(String::new()), log_with(copy)]
}

fn swept(slot: &Path) -> String {
    slot.join("target").display().to_string()
}

#[test]
fn the_merge_runs_in_the_slot_and_the_sync_and_copy_in_the_main_folder_inside_one_lock_hold() {
    let dir = caller();
    let slot = lease(&dir, "SWG-74");
    let folder = main_folder();
    let runner = Scripted::new(merge_and_copy());
    let git = FakeGit::new(copy_git(&copy_of(&built_message())));
    let main = fake(&folder.path, &runner, &git);
    let ran = run_with(&dir, &FLAGS, mergeable(), &SWEEP, &runner, &git, &main);
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert_eq!(ran.lore[2], format!("branch switch {MAIN}"));
    assert_eq!(ran.lore[3], format!("sync {MAIN}@LATEST"));
    assert!(ran.lore[5].starts_with("branch merge start "), "{:?}", ran.lore);
    assert_eq!(ran.lore[7], "push");
    assert_eq!(ran.lore[9], "--json status");
    assert_eq!(ran.lore[10], format!("sync {MAIN}@4382"));
    assert_eq!(ran.lore[11], "--json status");
    assert_eq!(ran.lore[13], swept(&slot));
    let mut dirs = vec![Some(slot.clone()); 9];
    dirs.extend([None, None, None, None, None]);
    assert_eq!(ran.dirs, dirs);
    assert_eq!(git.verbs(), ["status", "add", "commit", "log"]);
    assert_eq!(*main.log.borrow(), [("acquire", 1, 0), ("release", 13, 4)]);
    assert!(leased(&dir.store(), "SWG-74").unwrap().is_none(), "the lease is freed");
    assert_eq!(ran.document()["copied"], true);
}

#[test]
fn a_second_finish_waits_for_the_main_folder_lock() {
    let dir = caller();
    lease(&dir, "SWG-74");
    let folder = main_folder();
    let held = main_lock(&dir.store(), "another finish", &mut Vec::new()).unwrap();
    let (done, finished) = mpsc::channel();
    thread::scope(|scope| {
        scope.spawn(|| {
            let runner = Scripted::new(merge_and_copy());
            let git = FakeGit::new(copy_git(&copy_of(&built_message())));
            let main = RealMain(folder.path.clone());
            let ran = run_with(&dir, &FLAGS, mergeable(), &SWEEP, &runner, &git, &main);
            done.send((ran.code, ran.out)).unwrap();
        });
        thread::sleep(Duration::from_millis(500));
        let early = finished.try_recv();
        drop(held);
        assert!(early.is_err(), "finished while the lock was held: {early:?}");
        let (code, out) = finished.recv_timeout(Duration::from_secs(30)).unwrap();
        assert_eq!(code, 0, "{out}");
    });
}

#[test]
fn a_main_folder_sync_refused_over_local_edits_is_140_with_no_git_command() {
    let dir = caller();
    lease(&dir, "SWG-74");
    let folder = main_folder();
    let mut lore = merging(0);
    lore.extend([(0, REVISION_INFO.to_string()), on_main(4380), (44, String::new())]);
    let runner = Scripted::new(lore);
    let git = FakeGit::new(vec![]);
    let main = fake(&folder.path, &runner, &git);
    let http = mergeable()[..4].to_vec();
    let ran = run_with(&dir, &FLAGS, http, &SWEEP, &runner, &git, &main);
    assert_eq!(ran.code, 140, "{}", ran.out);
    let document = ran.document();
    assert_eq!(document["state"], "main-folder-dirty");
    let message = document["error"]["message"].as_str().unwrap();
    assert!(message.contains("the merge is pushed"), "{message}");
    assert!(git.verbs().is_empty(), "{:?}", git.verbs());
    assert_eq!(*main.log.borrow(), [("acquire", 1, 0), ("release", 11, 0)]);
    assert!(leased(&dir.store(), "SWG-74").unwrap().is_some(), "the lease stays");
}

#[test]
fn the_rerun_after_140_copies_without_merging() {
    let dir = caller();
    let slot = lease(&dir, "SWG-74");
    let folder = main_folder();
    let lore = vec![
        info("swg-74", SOURCE, HEAD),
        (0, REVISION_INFO.to_string()),
        on_main(4380),
        ok(),
        on_main(4382),
        (0, REVISION_DIFF.to_string()),
        ok(),
    ];
    let runner = Scripted::new(lore);
    let mut answers = vec![Ok(String::new())];
    answers.extend(copy_git(&copy_of(&recorded_message())));
    let git = FakeGit::new(answers);
    let main = fake(&folder.path, &runner, &git);
    let ran = run_with(&dir, &["--co-author", CO], merged(), &SWEEP, &runner, &git, &main);
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert!(
        !ran.lore
            .iter()
            .any(|command| command.starts_with("branch merge start ")),
        "{:?}",
        ran.lore
    );
    assert_eq!(ran.lore[3], format!("sync {MAIN}@4382"));
    assert_eq!(ran.dirs[..2], [Some(slot.clone()), Some(slot)]);
    assert_eq!(git.verbs(), ["log", "status", "add", "commit", "log"]);
    assert_eq!(*main.log.borrow(), [("acquire", 2, 1), ("release", 6, 5)]);
    assert_eq!(ran.document()["merged"], false);
    assert_eq!(ran.document()["copied"], true);
}

#[test]
fn a_rerun_after_another_merge_moved_the_main_folder_on_syncs_latest_never_the_older_merge() {
    let dir = caller();
    lease(&dir, "SWG-74");
    let folder = main_folder();
    let lore = vec![
        info("swg-74", SOURCE, HEAD),
        (0, REVISION_INFO.to_string()),
        on_main(4390),
        ok(),
        on_main(4391),
        (0, REVISION_DIFF.to_string()),
        ok(),
    ];
    let runner = Scripted::new(lore);
    let mut answers = vec![Ok(String::new())];
    answers.extend(copy_git(&copy_of(&recorded_message())));
    let git = FakeGit::new(answers);
    let main = fake(&folder.path, &runner, &git);
    let ran = run_with(&dir, &["--co-author", CO], merged(), &SWEEP, &runner, &git, &main);
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert_eq!(ran.lore[2], "--json status");
    assert_eq!(ran.lore[3], format!("sync {MAIN}@LATEST"));
    assert!(
        !ran.lore.iter().any(|command| command.contains("@4382")),
        "{:?}",
        ran.lore
    );
    assert_eq!(git.verbs(), ["log", "status", "add", "commit", "log"]);
    assert_eq!(ran.document()["copied"], true);
}

#[test]
fn a_push_refused_in_the_slot_is_132_naming_the_slot() {
    let dir = caller();
    let slot = lease(&dir, "SWG-74");
    let folder = main_folder();
    let mut lore = merging(41);
    lore.push(info("trunk", MAIN, MERGE));
    let runner = Scripted::new(lore);
    let git = FakeGit::new(vec![]);
    let main = fake(&folder.path, &runner, &git);
    let ran = run_with(&dir, &FLAGS, mergeable()[..4].to_vec(), &SWEEP, &runner, &git, &main);
    assert_eq!(ran.code, 132, "{}", ran.out);
    let document = ran.document();
    assert_eq!(document["state"], "push-refused");
    let repository = format!("tracker lore -- --repository {}", slot.display());
    assert_eq!(document["next"], format!("{repository} sync trunk@LATEST"));
    let message = document["error"]["message"].as_str().unwrap();
    assert!(message.contains(&format!("`{repository} push`")), "{message}");
    assert!(message.contains(&format!("`cd {}` first", slot.display())), "{message}");
    assert!(git.verbs().is_empty());
    assert!(leased(&dir.store(), "SWG-74").unwrap().is_some(), "the lease stays");
}

#[test]
fn a_main_folder_on_another_branch_is_111_before_any_sync() {
    let dir = caller();
    lease(&dir, "SWG-74");
    let folder = main_folder();
    let lore = vec![
        info("swg-74", SOURCE, HEAD),
        (0, REVISION_INFO.to_string()),
        on_branch("branch-swg-9", "swg-9", 4391),
        info("trunk", MAIN, MERGE),
    ];
    let runner = Scripted::new(lore);
    let git = FakeGit::new(vec![Ok(String::new())]);
    let main = fake(&folder.path, &runner, &git);
    let ran = run_with(&dir, &["--co-author", CO], merged(), &SWEEP, &runner, &git, &main);
    assert_eq!(ran.code, 111, "{}", ran.out);
    let document = ran.document();
    assert_eq!(document["state"], "wrong-branch");
    let message = document["error"]["message"].as_str().unwrap();
    assert!(message.contains(&folder.path.display().to_string()), "{message}");
    assert!(message.contains("is on swg-9"), "{message}");
    assert!(
        !ran.lore.iter().any(|command| command.starts_with("sync ")),
        "{:?}",
        ran.lore
    );
    assert_eq!(git.verbs(), ["log"], "only the copy lookup, no copy");
    assert_eq!(*main.log.borrow(), [("acquire", 2, 1), ("release", 4, 1)]);
    assert!(leased(&dir.store(), "SWG-74").unwrap().is_some(), "the lease stays");
}

#[test]
fn an_existing_copy_skips_the_lock_frees_the_lease_and_sweeps_the_slot() {
    let dir = caller();
    let slot = lease(&dir, "SWG-74");
    let folder = main_folder();
    let lore = vec![info("swg-74", SOURCE, HEAD), (0, REVISION_INFO.to_string()), ok()];
    let runner = Scripted::new(lore);
    let git = FakeGit::new(vec![log_with(&copy_of(&recorded_message()))]);
    let main = fake(&folder.path, &runner, &git);
    let ran = run_with(&dir, &["--co-author", CO], merged(), &SWEEP, &runner, &git, &main);
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert!(main.log.borrow().is_empty(), "{:?}", main.log.borrow());
    assert_eq!(ran.lore[2], swept(&slot));
    assert_eq!(ran.dirs, [Some(slot.clone()), Some(slot), None]);
    assert!(leased(&dir.store(), "SWG-74").unwrap().is_none(), "the lease is freed");
    assert_eq!(ran.document()["copied"], false);
}

#[test]
fn a_failing_sweep_is_a_warning() {
    let dir = caller();
    lease(&dir, "SWG-74");
    let folder = main_folder();
    let lore = vec![
        info("swg-74", SOURCE, HEAD),
        (0, REVISION_INFO.to_string()),
        (3, String::new()),
    ];
    let runner = Scripted::new(lore);
    let git = FakeGit::new(vec![log_with(&copy_of(&recorded_message()))]);
    let main = fake(&folder.path, &runner, &git);
    let ran = run_with(&dir, &["--co-author", CO], merged(), &SWEEP, &runner, &git, &main);
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert!(ran.err.contains("warning: the slot sweep"), "{}", ran.err);
    assert!(ran.err.contains("exited 3"), "{}", ran.err);
}

#[test]
fn without_the_sweep_variable_nothing_is_swept() {
    let dir = caller();
    lease(&dir, "SWG-74");
    let folder = main_folder();
    let runner = Scripted::new(vec![info("swg-74", SOURCE, HEAD), (0, REVISION_INFO.to_string())]);
    let git = FakeGit::new(vec![log_with(&copy_of(&recorded_message()))]);
    let main = fake(&folder.path, &runner, &git);
    let ran = run_with(&dir, &["--co-author", CO], merged(), &[], &runner, &git, &main);
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert_eq!(ran.lore.len(), 2, "{:?}", ran.lore);
}

#[test]
fn sweep_from_config_json_runs_when_env_is_unset() {
    let dir = caller();
    let mut settings = dir.store().settings().unwrap();
    settings.slots = Some(crate::config::SlotSettings {
        sweep: Some("sweeper".into()),
        ..Default::default()
    });
    dir.store().save_settings(&settings).unwrap();
    let slot = lease(&dir, "SWG-74");
    let folder = main_folder();
    let runner = Scripted::new(vec![info("swg-74", SOURCE, HEAD), (0, REVISION_INFO.to_string()), ok()]);
    let git = FakeGit::new(vec![log_with(&copy_of(&recorded_message()))]);
    let main = fake(&folder.path, &runner, &git);
    let ran = run_with(&dir, &["--co-author", CO], merged(), &[], &runner, &git, &main);
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert_eq!(ran.lore[2], swept(&slot));
}

#[test]
fn a_cwd_that_is_not_the_main_folder_is_111_before_the_lock_and_the_merge() {
    let dir = caller();
    lease(&dir, "SWG-74");
    let folder = TempDir::new();
    fs::create_dir_all(folder.path.join(".lore")).unwrap();
    let runner = Scripted::new(vec![info("swg-74", SOURCE, HEAD)]);
    let git = FakeGit::new(vec![]);
    let main = fake(&folder.path, &runner, &git);
    let ran = run_with(&dir, &FLAGS, mergeable()[..3].to_vec(), &SWEEP, &runner, &git, &main);
    assert_eq!(ran.code, 111, "{}", ran.out);
    let document = ran.document();
    assert_eq!(document["state"], "not-main-folder");
    let message = document["error"]["message"].as_str().unwrap();
    assert!(message.contains(&folder.path.display().to_string()), "{message}");
    assert!(main.log.borrow().is_empty());
    assert_eq!(ran.lore.len(), 1, "{:?}", ran.lore);
}

const UNRELATED: &str = "7d1c0b6e2f4a98531c0d7e6b5a4938271605f4e3d2c1b0a99887766554433221";

#[test]
fn an_unrelated_revision_landing_on_main_before_the_merge_leaves_the_copy_with_the_merge_paths_only() {
    let dir = caller();
    lease(&dir, "SWG-74");
    let folder = main_folder();
    let moved = REVISION_INFO.replace(BEFORE, UNRELATED);
    let mut lore = merging(0);
    lore.extend([
        (0, moved),
        on_main(4380),
        ok(),
        on_main(4382),
        (0, REVISION_DIFF.to_string()),
        ok(),
    ]);
    let runner = Scripted::new(lore);
    let git = FakeGit::new(copy_git(&copy_of(&built_message())));
    let main = fake(&folder.path, &runner, &git);
    let ran = run_with(&dir, &FLAGS, mergeable(), &SWEEP, &runner, &git, &main);
    assert_eq!(ran.code, 0, "{}", ran.out);
    let diffs: Vec<&String> = ran
        .lore
        .iter()
        .filter(|command| command.contains("revision diff"))
        .collect();
    assert_eq!(diffs, [&format!("--json revision diff {UNRELATED} --target {MERGE}")]);
    assert_eq!(git.call("add").unwrap(), expected_add());
    assert_eq!(git.verbs(), ["status", "add", "commit", "log"]);
    assert_eq!(ran.document()["copied"], true);
}
