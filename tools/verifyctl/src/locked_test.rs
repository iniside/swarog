//! `verifyctl test -- <cargo test args>`: an ad-hoc `cargo test` under the machine's
//! rollout lock. The compile (`cargo test --no-run`) runs without the lock, so builds of
//! parallel sessions overlap; only the run, which touches the shared Postgres, is serialized.
//! Both cargo runs are owned children (killed with verifyctl) and never see
//! `SWAROG_ROLLOUT_LOCK`: everything under this lock holder already holds the machine lock,
//! so a test that resolves a lock path for its own temp root must get that root's lock.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, Context as _, Result};
use processctl::{
    rollout_lock_path, LeaseError, OutputDestination, OwnedChild, OwnedLease, ProcessGroupPolicy, RolloutLock,
    ShutdownPolicy, SpawnSpec, ROLLOUT_LOCK_ENV,
};

const RETRY: Duration = Duration::from_secs(5);
const GIVE_UP: Duration = Duration::from_secs(60 * 60);
const POLL: Duration = Duration::from_millis(25);
const SHUTDOWN: ShutdownPolicy = ShutdownPolicy {
    graceful_timeout: Duration::from_secs(1),
    force_timeout: Duration::from_secs(5),
};

/// The cargo arguments when `args` (argv without the program name) is
/// `test [--] <args>...`; `None` for any other command line.
pub fn parse(args: &[String]) -> Option<Vec<String>> {
    let (first, rest) = args.split_first()?;
    if first != "test" {
        return None;
    }
    let rest = rest.strip_prefix(&["--".to_string()]).unwrap_or(rest);
    Some(rest.to_vec())
}

/// Calls `attempt` until it yields `Some`, sleeping `retry` between tries and giving up
/// once the slept time reaches `give_up`. `on_wait(n)` runs before each sleep (n = tries so
/// far); `sleep` is injected so tests run on a fake clock. `Ok(None)` when `interrupted`
/// turns true: it is checked before every try, so an interrupted wait takes nothing.
pub fn wait_for<T>(
    mut attempt: impl FnMut() -> Result<Option<T>>,
    mut interrupted: impl FnMut() -> bool,
    mut on_wait: impl FnMut(u32),
    mut sleep: impl FnMut(Duration),
    retry: Duration,
    give_up: Duration,
) -> Result<Option<T>> {
    let mut waited = Duration::ZERO;
    let mut tries = 0;
    loop {
        if interrupted() {
            return Ok(None);
        }
        if let Some(value) = attempt()? {
            return Ok(Some(value));
        }
        if waited >= give_up {
            bail!("gave up waiting for the rollout lock after {waited:?}");
        }
        tries += 1;
        on_wait(tries);
        sleep(retry);
        waited += retry;
    }
}

/// The environment of the cargo children: this process's, without `SWAROG_ROLLOUT_LOCK`.
pub fn child_environment(vars: impl IntoIterator<Item = (OsString, OsString)>) -> BTreeMap<OsString, OsString> {
    vars.into_iter()
        .filter(|(key, _)| {
            !key.to_str()
                .is_some_and(|key| key.eq_ignore_ascii_case(ROLLOUT_LOCK_ENV))
        })
        .collect()
}

/// One try at the exclusive lease: `None` while another holder has it.
pub fn try_acquire(path: &Path, run_id: &str) -> Result<Option<OwnedLease>> {
    match RolloutLock::acquire_exclusive(path, run_id) {
        Ok(lease) => Ok(Some(lease)),
        Err(LeaseError::AlreadyOwned) => Ok(None),
        Err(error) => Err(error).context("acquire shared rollout lease"),
    }
}

pub fn run(root: &Path, args: &[String], run_id: &str) -> Result<i32> {
    let _aside = exe_aside::move_aside(root);
    crate::runner::install_interrupt_handler()?;
    let environment = child_environment(std::env::vars_os());
    let lookup: BTreeMap<String, String> = environment
        .iter()
        .filter_map(|(key, value)| Some((key.to_str()?.to_owned(), value.to_str()?.to_owned())))
        .collect();
    let cargo = crate::runner::find_on_path("cargo", &lookup).context("cargo is not on PATH")?;
    let mut build_args: Vec<OsString> = vec!["test".into(), "--no-run".into()];
    build_args.extend(args.iter().map(OsString::from));
    let code = cargo_child(&cargo, root, &environment, build_args)?;
    if code != 0 {
        return Ok(code);
    }
    std::fs::create_dir_all(root.join("run")).context("create shared rollout directory")?;
    let path = rollout_lock_path(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).context("create rollout lock directory")?;
    }
    let lease = wait_for(
        || try_acquire(&path, run_id),
        crate::runner::interrupted,
        |tries| {
            if tries == 1 {
                let holder = std::fs::read_to_string(&path).unwrap_or_else(|_| "holder unknown".into());
                eprintln!(
                    "verifyctl: waiting for the rollout lock {}: {}",
                    path.display(),
                    holder.trim()
                );
            }
        },
        sleep_unless_interrupted,
        RETRY,
        GIVE_UP,
    )?;
    // The handler above swallows Ctrl-C, so an interrupt seen here must end the run.
    let Some(lease) = lease else {
        return Ok(crate::Exit::Interrupted as i32);
    };
    if crate::runner::interrupted() {
        drop(lease);
        return Ok(crate::Exit::Interrupted as i32);
    }
    let mut test_args: Vec<OsString> = vec!["test".into()];
    test_args.extend(args.iter().map(OsString::from));
    let code = cargo_child(&cargo, root, &environment, test_args);
    drop(lease);
    code
}

/// Sleeps `total` in short slices, returning early once Ctrl-C has been seen.
fn sleep_unless_interrupted(total: Duration) {
    let deadline = std::time::Instant::now() + total;
    while !crate::runner::interrupted() {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return;
        }
        std::thread::sleep(left.min(POLL));
    }
}

/// The exit code this process ends with for cargo's `code`. One that does not fit a byte is a failure: Windows
/// reports a crash as a negative number, which must never end as `0`.
pub fn exit_byte(code: i32) -> u8 {
    u8::try_from(code).unwrap_or(crate::Exit::Failed as u8)
}

/// Runs cargo as an owned child (its process tree dies with verifyctl) and returns its exit
/// code; on Ctrl-C it stops the tree and returns the interrupted exit.
fn cargo_child(cargo: &Path, root: &Path, env: &BTreeMap<OsString, OsString>, args: Vec<OsString>) -> Result<i32> {
    let mut child = OwnedChild::spawn(SpawnSpec {
        label: "verifyctl-test-cargo".into(),
        executable: cargo.to_path_buf(),
        args,
        env: env.clone(),
        cwd: root.to_path_buf(),
        stdout: OutputDestination::Inherit,
        stderr: OutputDestination::Inherit,
        process_group: ProcessGroupPolicy::Owned,
    })
    .context("start cargo")?;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status.code().unwrap_or(1));
        }
        if crate::runner::interrupted() {
            if let Err(error) = child.shutdown(SHUTDOWN) {
                eprintln!("verifyctl: interrupted cleanup failed: {error}");
            }
            return Ok(crate::Exit::Interrupted as i32);
        }
        std::thread::sleep(POLL);
    }
}

/// Windows refuses to replace a running exe, so `cargo test` of a package that builds
/// verifyctl fails to re-link `target/debug/verifyctl.exe` while this process runs from it.
/// Renaming a running exe is allowed: when the exe lives in the workspace, move it aside for
/// the run and back afterwards unless cargo has put a new one in its place. An aside copy left
/// behind is removed by the next run.
mod exe_aside {
    use super::*;

    pub struct Aside {
        #[cfg_attr(not(windows), allow(dead_code))]
        original: PathBuf,
        #[cfg_attr(not(windows), allow(dead_code))]
        aside: PathBuf,
    }

    #[cfg(windows)]
    impl Drop for Aside {
        fn drop(&mut self) {
            if !self.original.exists() {
                let _ = std::fs::rename(&self.aside, &self.original);
            }
        }
    }

    pub fn aside_name(original: &Path, pid: u32) -> Option<PathBuf> {
        let name = original.file_name()?.to_str()?;
        Some(original.with_file_name(format!("{name}.{pid}.old")))
    }

    #[cfg(windows)]
    pub fn move_aside(root: &Path) -> Option<Aside> {
        let original = std::env::current_exe().ok()?;
        let root = std::fs::canonicalize(root).ok()?;
        if !std::fs::canonicalize(&original).ok()?.starts_with(&root) {
            return None;
        }
        sweep(&original);
        let aside = aside_name(&original, std::process::id())?;
        std::fs::rename(&original, &aside).ok()?;
        Some(Aside { original, aside })
    }

    #[cfg(not(windows))]
    pub fn move_aside(_root: &Path) -> Option<Aside> {
        None
    }

    /// Removes aside copies of earlier runs; one still running cannot be removed and stays.
    #[cfg(windows)]
    fn sweep(original: &Path) {
        let (Some(directory), Some(name)) = (original.parent(), original.file_name().and_then(|n| n.to_str())) else {
            return;
        };
        let Ok(entries) = std::fs::read_dir(directory) else {
            return;
        };
        let prefix = format!("{name}.");
        for entry in entries.flatten() {
            let file = entry.file_name();
            let Some(file) = file.to_str() else { continue };
            if file.starts_with(&prefix) && file.ends_with(".old") {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|p| p.to_string()).collect()
    }

    #[test]
    fn test_subcommand_splits_cargo_args() {
        assert_eq!(parse(&argv(&["test", "--", "-p", "x"])), Some(argv(&["-p", "x"])));
        assert_eq!(parse(&argv(&["test", "-p", "x"])), Some(argv(&["-p", "x"])));
        assert_eq!(parse(&argv(&["test"])), Some(vec![]));
        assert_eq!(parse(&argv(&["--fast"])), None);
        assert_eq!(parse(&[]), None);
    }

    #[test]
    fn a_crash_never_ends_as_success() {
        assert_eq!(exit_byte(0), 0);
        assert_eq!(exit_byte(101), 101);
        // STATUS_STACK_OVERFLOW, as Windows reports it.
        assert_eq!(exit_byte(0xC000_00FD_u32 as i32), 1);
        assert_eq!(exit_byte(256), 1);
    }

    #[test]
    fn wait_loop_retries_on_a_fake_clock_until_free() {
        let mut slept = Vec::new();
        let mut left = 3;
        let got = wait_for(
            || {
                if left == 0 {
                    return Ok(Some("lease"));
                }
                left -= 1;
                Ok(None)
            },
            || false,
            |_| {},
            |d| slept.push(d),
            Duration::from_secs(5),
            Duration::from_secs(60),
        )
        .unwrap();
        assert_eq!(got, Some("lease"));
        assert_eq!(slept, vec![Duration::from_secs(5); 3]);
    }

    #[test]
    fn wait_loop_gives_up_when_the_lock_stays_held() {
        let mut slept = 0;
        let mut announced = Vec::new();
        let err = wait_for::<()>(
            || Ok(None),
            || false,
            |n| announced.push(n),
            |_| slept += 1,
            Duration::from_secs(5),
            Duration::from_secs(20),
        )
        .unwrap_err();
        assert!(err.to_string().contains("gave up"));
        assert_eq!(slept, 4);
        assert_eq!(announced, vec![1, 2, 3, 4]);
    }

    fn temp_lock(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("verifyctl-locked-test-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("rollout.lock")
    }

    #[test]
    fn wait_loop_waits_for_a_really_held_lock_and_takes_it_once_released() {
        let path = temp_lock("held");
        let mut holder = Some(RolloutLock::acquire_exclusive(&path, "other-session").unwrap());
        let mut slept = 0;
        let lease = wait_for(
            || try_acquire(&path, "waiter"),
            || false,
            |_| {},
            |_| {
                slept += 1;
                if slept == 2 {
                    holder.take();
                }
            },
            Duration::from_secs(5),
            Duration::from_secs(60),
        )
        .unwrap();
        assert_eq!(slept, 2, "the lease must not be taken while the holder lives");
        assert!(lease.is_some());
        assert!(matches!(
            RolloutLock::acquire_exclusive(&path, "third"),
            Err(LeaseError::AlreadyOwned)
        ));
        drop(lease);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn wait_loop_gives_up_on_a_lock_that_stays_held() {
        let path = temp_lock("stuck");
        let holder = RolloutLock::acquire_exclusive(&path, "other-session").unwrap();
        let mut slept = 0;
        let Err(err) = wait_for(
            || try_acquire(&path, "waiter"),
            || false,
            |_| {},
            |_| slept += 1,
            Duration::from_secs(5),
            Duration::from_secs(15),
        ) else {
            panic!("the held lock must not be taken");
        };
        assert!(err.to_string().contains("gave up"));
        assert_eq!(slept, 3);
        drop(holder);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn ctrl_c_during_the_wait_stops_it_without_taking_the_lock() {
        let path = temp_lock("interrupt");
        let mut holder = Some(RolloutLock::acquire_exclusive(&path, "other-session").unwrap());
        let interrupt = std::cell::Cell::new(false);
        let mut tries = 0;
        let got = wait_for(
            || {
                tries += 1;
                try_acquire(&path, "waiter")
            },
            || interrupt.get(),
            |_| {},
            |_| {
                // Ctrl-C arrives while the holder lets go: the freed lock must stay untaken.
                interrupt.set(true);
                holder.take();
            },
            Duration::from_secs(5),
            Duration::from_secs(60 * 60),
        )
        .unwrap();
        assert!(got.is_none());
        assert_eq!(tries, 1, "no try after the interrupt");
        let free = RolloutLock::acquire_exclusive(&path, "third").expect("the waiter must not hold the lock");
        drop(free);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn an_interrupt_before_the_first_try_takes_nothing() {
        let got = wait_for::<()>(
            || panic!("must not try"),
            || true,
            |_| {},
            |_| panic!("must not sleep"),
            Duration::from_secs(5),
            Duration::from_secs(20),
        )
        .unwrap();
        assert!(got.is_none());
    }

    #[test]
    fn child_environment_drops_the_machine_lock_variable_only() {
        let env = child_environment([
            (
                OsString::from(ROLLOUT_LOCK_ENV),
                OsString::from("/machine/rollout.lock"),
            ),
            (OsString::from("DATABASE_URL"), OsString::from("postgres://x")),
            (OsString::from("PATH"), OsString::from("p")),
        ]);
        assert!(!env.contains_key(&OsString::from(ROLLOUT_LOCK_ENV)));
        assert_eq!(env.len(), 2);
        #[cfg(windows)]
        assert!(child_environment([(OsString::from("swarog_rollout_lock"), OsString::from("x"))]).is_empty());
    }

    #[test]
    fn aside_name_keeps_the_exe_directory() {
        let original = Path::new("target").join("debug").join("verifyctl.exe");
        assert_eq!(
            exe_aside::aside_name(&original, 42),
            Some(Path::new("target").join("debug").join("verifyctl.exe.42.old"))
        );
    }

    #[test]
    fn wait_loop_stops_on_a_real_error() {
        let err = wait_for::<()>(
            || bail!("boom"),
            || false,
            |_| {},
            |_| panic!("must not sleep"),
            Duration::from_secs(5),
            Duration::from_secs(20),
        )
        .unwrap_err();
        assert_eq!(err.to_string(), "boom");
    }
}
