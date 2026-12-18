//! `verifyctl test` end to end against a fake root whose `cargo` is the fixture: the
//! build runs without the lock, the test run waits for a really held machine lock, and
//! neither cargo child sees `SWAROG_ROLLOUT_LOCK`.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_verifyctl-fixture"))
}

fn verifyctl() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_verifyctl"))
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

#[test]
fn locked_test_builds_free_runs_under_the_machine_lock_and_hides_it_from_cargo() {
    let root = std::env::temp_dir().join(format!("verifyctl-locked-test-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let bin = root.join("bin");
    let target = root.join("target");
    for dir in [&bin, &target, &root.join("tools/processctl"), &root.join("machine")] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
    std::fs::copy(fixture(), bin.join(format!("cargo{}", std::env::consts::EXE_SUFFIX))).unwrap();
    let record = root.join("record.log");
    let machine_lock = root.join("machine").join("rollout.lock");
    let holder = processctl::RolloutLock::acquire_exclusive(&machine_lock, "other-session").unwrap();

    let mut child = Command::new(verifyctl())
        .current_dir(&root)
        .args(["test", "--", "-p", "x"])
        .env("PATH", &bin)
        .env("CARGO_TARGET_DIR", &target)
        .env(processctl::ROLLOUT_LOCK_ENV, &machine_lock)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stderr = Arc::new(Mutex::new(String::new()));
    let reader = {
        let stderr = Arc::clone(&stderr);
        let mut pipe = child.stderr.take().unwrap();
        std::thread::spawn(move || {
            let mut buffer = [0u8; 1024];
            while let Ok(read) = pipe.read(&mut buffer) {
                if read == 0 {
                    break;
                }
                stderr
                    .lock()
                    .unwrap()
                    .push_str(&String::from_utf8_lossy(&buffer[..read]));
            }
        })
    };

    wait_until("the wait on the held machine lock", || {
        stderr.lock().unwrap().contains("waiting for the rollout lock")
    });
    let built = read(&record);
    assert!(
        built.contains("cargo test --no-run -p x"),
        "the build runs before the lock:\n{built}"
    );
    assert!(
        !built.contains("cargo test -p x"),
        "the tests ran while another session held the lock"
    );
    assert!(
        stderr.lock().unwrap().contains("other-session"),
        "the wait names the holder"
    );

    drop(holder);
    wait_until("verifyctl test to finish", || child.try_wait().unwrap().is_some());
    let status = child.wait().unwrap();
    reader.join().unwrap();
    let after = read(&record);
    assert!(status.success(), "verifyctl test failed: {}", stderr.lock().unwrap());
    assert!(
        after.contains("cargo test -p x"),
        "the tests ran once the lock was free:\n{after}"
    );
    assert!(
        !after.contains("ROLLOUT LOCK LEAKED"),
        "a cargo child saw SWAROG_ROLLOUT_LOCK:\n{after}"
    );
    let _ = std::fs::remove_dir_all(&root);
}
