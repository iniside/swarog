use std::collections::BTreeSet;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::*;

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

fn hash(n: u64) -> String {
    format!("{n:016x}")
}

struct Fixture {
    _dir: tempfile::TempDir,
    profile: PathBuf,
    now: SystemTime,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        let profile = target.join("debug");
        for sub in [".fingerprint", "deps", "build"] {
            fs::create_dir_all(profile.join(sub)).unwrap();
        }
        Self {
            _dir: dir,
            profile,
            now: SystemTime::now(),
        }
    }

    fn unit(&self, name: &str, n: u64, kinds: &[&str], age_days: f64) -> String {
        self.unit_with(name, n, kinds, age_days, 0, &[])
    }

    /// A unit whose fingerprint is `n`, built with `profile`, depending on the
    /// units whose fingerprints are `deps`.
    fn unit_with(&self, name: &str, n: u64, kinds: &[&str], age_days: f64, profile: u64, deps: &[u64]) -> String {
        let dir = format!("{name}-{}", hash(n));
        let path = self.profile.join(".fingerprint").join(&dir);
        fs::create_dir_all(&path).unwrap();
        let mtime = self.now - DAY.mul_f64(age_days);
        let deps: Vec<String> = deps.iter().map(|dep| format!("[1,\"d\",false,{dep}]")).collect();
        let json = format!("{{\"profile\":{profile},\"deps\":[{}]}}", deps.join(","));
        let mut files = vec![("invoked.timestamp".to_string(), String::new())];
        for kind in kinds {
            files.extend([
                (kind.to_string(), fingerprint_hex(n)),
                (format!("{kind}.json"), json.clone()),
                (format!("dep-{kind}"), "x".to_string()),
            ]);
        }
        for (file, content) in files {
            let file_path = path.join(file);
            fs::write(&file_path, content).unwrap();
            File::options()
                .write(true)
                .open(&file_path)
                .unwrap()
                .set_modified(mtime)
                .unwrap();
        }
        dir
    }

    fn file(&self, relative: &str, bytes: usize) -> PathBuf {
        let path = self.profile.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, vec![0u8; bytes]).unwrap();
        path
    }

    fn sweep(&self, dry_run: bool) -> Report {
        sweep_profile(&self.profile, &Options::days(2, dry_run), self.now).unwrap()
    }
}

fn fingerprint_hex(n: u64) -> String {
    n.to_le_bytes().iter().map(|byte| format!("{byte:02x}")).collect()
}

fn swept(report: Report) -> Swept {
    match report.outcome {
        Outcome::Swept(swept) => swept,
        Outcome::Locked => panic!("profile reported locked"),
    }
}

struct Layout {
    fixture: Fixture,
    stale: Vec<PathBuf>,
    kept: Vec<PathBuf>,
    stale_bytes: u64,
}

fn layout() -> Layout {
    let f = Fixture::new();
    let mut stale = Vec::new();
    let mut kept = Vec::new();
    let mut stale_bytes = 0;

    let mut add = |f: &Fixture, dir: String, files: &[(&str, usize)], is_stale: bool, bytes: &mut u64| {
        let fingerprint = f.profile.join(".fingerprint").join(&dir);
        let paths: Vec<PathBuf> = files.iter().map(|(name, size)| f.file(name, *size)).collect();
        if is_stale {
            *bytes += size_of(&fingerprint) + files.iter().map(|(_, size)| *size as u64).sum::<u64>();
            stale.push(fingerprint);
            stale.extend(paths);
        } else {
            kept.push(fingerprint);
            kept.extend(paths);
        }
    };

    let old_lib = f.unit("foo", 0x11, &["lib-foo"], 10.0);
    add(
        &f,
        old_lib,
        &[
            ("deps/libfoo-0000000000000011.rlib", 100),
            ("deps/foo-0000000000000011.d", 10),
        ],
        true,
        &mut stale_bytes,
    );
    let new_lib = f.unit("foo", 0x22, &["lib-foo"], 1.0);
    add(
        &f,
        new_lib,
        &[("deps/libfoo-0000000000000022.rlib", 100)],
        false,
        &mut stale_bytes,
    );
    let newest_old_test = f.unit("foo", 0x33, &["test-lib-foo"], 10.0);
    add(
        &f,
        newest_old_test,
        &[("deps/foo-0000000000000033.exe", 50)],
        false,
        &mut stale_bytes,
    );
    let older_test = f.unit("foo", 0x44, &["test-lib-foo"], 20.0);
    add(
        &f,
        older_test,
        &[
            ("deps/foo-0000000000000044.exe", 50),
            ("deps/foo-0000000000000044.pdb", 70),
        ],
        true,
        &mut stale_bytes,
    );
    let underscore_old = f.unit("my-crate", 0x55, &["lib-my_crate"], 10.0);
    add(
        &f,
        underscore_old,
        &[
            ("deps/libmy_crate-0000000000000055.rlib", 30),
            ("deps/my_crate-0000000000000055.d", 3),
        ],
        true,
        &mut stale_bytes,
    );
    let underscore_new = f.unit("my-crate", 0x66, &["lib-my_crate"], 9.0);
    add(
        &f,
        underscore_new,
        &[("deps/libmy_crate-0000000000000066.rlib", 30)],
        false,
        &mut stale_bytes,
    );
    let script_old = f.unit("bs", 0x77, &["build-script-build-script-build"], 10.0);
    add(
        &f,
        script_old,
        &[("build/bs-0000000000000077/build-script-build.exe", 40)],
        true,
        &mut stale_bytes,
    );
    let script_new = f.unit("bs", 0x88, &["build-script-build-script-build"], 1.0);
    add(
        &f,
        script_new,
        &[("build/bs-0000000000000088/build-script-build.exe", 40)],
        false,
        &mut stale_bytes,
    );
    let run_old = f.unit("bs", 0x99, &["run-build-script-build-script-build"], 10.0);
    add(
        &f,
        run_old,
        &[("build/bs-0000000000000099/out/gen.rs", 5)],
        true,
        &mut stale_bytes,
    );
    let run_new = f.unit("bs", 0x9a, &["run-build-script-build-script-build"], 0.5);
    add(
        &f,
        run_new,
        &[("build/bs-000000000000009a/out/gen.rs", 5)],
        false,
        &mut stale_bytes,
    );
    let bin_old = f.unit("tool-cli", 0xaa, &["bin-tracker"], 10.0);
    add(
        &f,
        bin_old,
        &[("deps/tracker-00000000000000aa.exe", 60)],
        true,
        &mut stale_bytes,
    );
    let bin_new = f.unit("tool-cli", 0xbb, &["bin-tracker"], 3.0);
    add(
        &f,
        bin_new,
        &[("deps/tracker-00000000000000bb.exe", 60)],
        false,
        &mut stale_bytes,
    );
    let in_window = f.unit("bar", 0xcc, &["lib-bar"], 1.5);
    add(
        &f,
        in_window,
        &[("deps/libbar-00000000000000cc.rlib", 9)],
        false,
        &mut stale_bytes,
    );
    let in_window_newer = f.unit("bar", 0xdd, &["lib-bar"], 0.1);
    add(
        &f,
        in_window_newer,
        &[("deps/libbar-00000000000000dd.rlib", 9)],
        false,
        &mut stale_bytes,
    );

    kept.push(f.file("foo.exe", 50));
    kept.push(f.file("tracker.exe", 60));
    kept.push(f.file("libfoo.rlib", 100));
    kept.push(f.file("deps/libunowned-00000000000000ff.rlib", 7));

    Layout {
        fixture: f,
        stale,
        kept,
        stale_bytes,
    }
}

#[test]
fn exactly_the_stale_units_go_and_uplifted_files_stay() {
    let layout = layout();
    let swept = swept(layout.fixture.sweep(false));
    for path in &layout.stale {
        assert!(!path.exists(), "stale path survived: {}", path.display());
    }
    for path in &layout.kept {
        assert!(path.exists(), "kept path deleted: {}", path.display());
    }
    assert_eq!(swept.units, 6);
    assert_eq!(swept.kept, 8);
    assert_eq!(swept.bytes, layout.stale_bytes);
    assert!(swept.errors.is_empty(), "{:?}", swept.errors);
}

#[test]
fn dry_run_deletes_nothing_and_reports_the_same_bytes() {
    let layout = layout();
    let dry = swept(layout.fixture.sweep(true));
    for path in layout.stale.iter().chain(&layout.kept) {
        assert!(path.exists(), "dry run deleted {}", path.display());
    }
    assert_eq!(dry.units, 6);
    assert_eq!(dry.bytes, layout.stale_bytes);
}

#[test]
fn the_fingerprint_goes_first_and_a_failed_fingerprint_keeps_the_rest() {
    let layout = layout();
    let f = &layout.fixture;
    let mut order = Vec::new();
    let failing = f.profile.join(".fingerprint").join(format!("foo-{}", hash(0x44)));
    let report = sweep_profile_with(&f.profile, &Options::days(2, false), f.now, &mut |path: &Path| {
        order.push(path.to_path_buf());
        if path == failing {
            return Err(io::Error::other("denied"));
        }
        remove_path(path)
    })
    .unwrap();
    let swept = swept(report);
    assert_eq!(swept.errors.len(), 1, "{:?}", swept.errors);
    for unit in [
        "foo-0000000000000011",
        "foo-0000000000000044",
        "bs-0000000000000077",
        "tool-cli-00000000000000aa",
    ] {
        let hash = unit.rsplit_once('-').unwrap().1;
        let first = order
            .iter()
            .position(|p| p.to_string_lossy().contains(hash))
            .unwrap_or_else(|| panic!("{unit} never removed"));
        assert_eq!(
            order[first],
            f.profile.join(".fingerprint").join(unit),
            "order: {order:#?}"
        );
    }
    assert!(!order
        .iter()
        .any(|p| p.to_string_lossy().contains("foo-0000000000000044.exe")));
    assert!(f.profile.join("deps/foo-0000000000000044.exe").exists());
    assert!(!f.profile.join("deps/libfoo-0000000000000011.rlib").exists());
}

#[test]
fn a_held_cargo_lock_skips_the_directory() {
    let layout = layout();
    let f = &layout.fixture;
    let lock = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(f.profile.join(".cargo-lock"))
        .unwrap();
    lock.lock_shared().unwrap();
    assert!(matches!(f.sweep(false).outcome, Outcome::Locked));
    lock.unlock().unwrap();
    lock.lock().unwrap();
    assert!(matches!(f.sweep(false).outcome, Outcome::Locked));
    for path in layout.stale.iter().chain(&layout.kept) {
        assert!(path.exists(), "locked sweep deleted {}", path.display());
    }
    lock.unlock().unwrap();
    assert_eq!(swept(f.sweep(false)).units, 6);
}

#[test]
fn kinds_are_the_fingerprint_file_names() {
    let f = Fixture::new();
    f.unit("foo", 1, &["bin-foo", "bin-foo-fixture"], 1.0);
    fs::write(
        f.profile
            .join(".fingerprint")
            .join("foo-0000000000000001")
            .join("output-bin-foo"),
        "",
    )
    .unwrap();
    let units = read_units(&f.profile.join(".fingerprint")).unwrap();
    let expected: BTreeSet<String> = ["bin-foo", "bin-foo-fixture"].iter().map(|s| s.to_string()).collect();
    assert_eq!(units[0].kind, expected);
}

#[test]
fn profile_dirs_and_slots_are_found() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("slot-1").join("target");
    for profile in [
        "debug",
        "release",
        "x86_64-pc-windows-msvc/debug",
        "verifyctl-self/debug",
    ] {
        fs::create_dir_all(target.join(profile).join(".fingerprint")).unwrap();
    }
    fs::create_dir_all(target.join("doc/debug")).unwrap();
    fs::create_dir_all(dir.path().join("slot-2")).unwrap();
    fs::create_dir_all(dir.path().join("other/target/debug/.fingerprint")).unwrap();
    let found = profile_dirs(&target).unwrap();
    let expected: Vec<PathBuf> = [
        "debug",
        "release",
        "verifyctl-self/debug",
        "x86_64-pc-windows-msvc/debug",
    ]
    .iter()
    .map(|p| target.join(p))
    .collect();
    assert_eq!(found, expected);
    assert_eq!(slot_targets(dir.path()).unwrap(), vec![target.clone()]);
    assert!(profile_dirs(&dir.path().join("missing")).unwrap().is_empty());
    let reports = sweep_target(&dir.path().join("missing"), &Options::default(), SystemTime::now()).unwrap();
    assert!(reports.is_empty());
}

#[test]
fn a_hash_file_is_the_hex_of_the_little_endian_fingerprint() {
    assert_eq!(parse_hash("44300bd875ea177e"), Some(9085988565099950148));
    assert_eq!(parse_hash(&fingerprint_hex(0x1234)), Some(0x1234));
    assert_eq!(parse_hash("44300bd875ea17"), None);
    assert_eq!(parse_hash("zz300bd875ea177e"), None);
}

fn fingerprint_dir(f: &Fixture, dir: &str) -> PathBuf {
    f.profile.join(".fingerprint").join(dir)
}

#[test]
fn an_old_version_a_kept_unit_depends_on_stays_and_an_unreferenced_twin_goes() {
    let f = Fixture::new();
    let unreferenced = f.unit("ws", 0x100, &["lib-ws"], 20.0);
    let depended_on = f.unit("ws", 0x101, &["lib-ws"], 10.0);
    let newest = f.unit("ws", 0x102, &["lib-ws"], 3.0);
    let app = f.unit_with("app", 0x103, &["lib-app"], 1.0, 0, &[0x101, 0x9999]);
    f.file("deps/libws-0000000000000101.rlib", 5);
    f.file("deps/libws-0000000000000100.rlib", 5);
    let swept = swept(f.sweep(false));
    assert!(!fingerprint_dir(&f, &unreferenced).exists());
    assert!(!f.profile.join("deps/libws-0000000000000100.rlib").exists());
    for dir in [&depended_on, &newest, &app] {
        assert!(fingerprint_dir(&f, dir).exists(), "{dir} deleted");
    }
    assert!(f.profile.join("deps/libws-0000000000000101.rlib").exists());
    assert_eq!(
        (swept.units, swept.kept, swept.kept_as_deps, swept.unreadable),
        (1, 3, 1, 0)
    );
}

#[test]
fn a_build_and_a_check_unit_of_one_crate_both_stay() {
    let f = Fixture::new();
    let build = f.unit_with("c", 0x201, &["lib-c"], 10.0, 1, &[]);
    let check = f.unit_with("c", 0x202, &["lib-c"], 5.0, 2, &[]);
    let old_check = f.unit_with("c", 0x203, &["lib-c"], 9.0, 2, &[]);
    let swept = swept(f.sweep(false));
    assert!(fingerprint_dir(&f, &build).exists());
    assert!(fingerprint_dir(&f, &check).exists());
    assert!(!fingerprint_dir(&f, &old_check).exists());
    assert_eq!((swept.units, swept.kept), (1, 2));
}

#[test]
fn a_transitive_dependency_chain_stays() {
    let f = Fixture::new();
    let top = f.unit_with("top", 0x301, &["lib-top"], 0.5, 0, &[0x302]);
    let mid = f.unit_with("mid", 0x302, &["lib-mid"], 10.0, 0, &[0x303]);
    f.unit("mid", 0x312, &["lib-mid"], 4.0);
    let low = f.unit("low", 0x303, &["lib-low"], 12.0);
    f.unit("low", 0x313, &["lib-low"], 4.0);
    let swept = swept(f.sweep(false));
    for dir in [&top, &mid, &low] {
        assert!(fingerprint_dir(&f, dir).exists(), "{dir} deleted");
    }
    assert_eq!((swept.units, swept.kept_as_deps), (0, 2));
}

#[test]
fn unreadable_units_stay_and_an_emptied_hash_file_is_not_unreadable() {
    let f = Fixture::new();
    let broken = f.unit("u", 0x401, &["lib-u"], 10.0);
    let missing = f.unit("u", 0x402, &["lib-u"], 11.0);
    let bad_hash = f.unit("u", 0x403, &["lib-u"], 12.0);
    let stale = f.unit("u", 0x404, &["lib-u"], 13.0);
    let invalidated = f.unit("u", 0x406, &["lib-u"], 14.0);
    let emptied = fingerprint_dir(&f, &invalidated).join("lib-u");
    fs::write(&emptied, "").unwrap();
    File::options()
        .write(true)
        .open(&emptied)
        .unwrap()
        .set_modified(f.now - DAY * 14)
        .unwrap();
    f.unit("u", 0x405, &["lib-u"], 1.0);
    fs::write(fingerprint_dir(&f, &broken).join("lib-u.json"), "{").unwrap();
    fs::remove_file(fingerprint_dir(&f, &missing).join("lib-u.json")).unwrap();
    fs::write(fingerprint_dir(&f, &bad_hash).join("lib-u"), "nothex").unwrap();
    let swept = swept(f.sweep(false));
    for dir in [&broken, &missing, &bad_hash] {
        assert!(fingerprint_dir(&f, dir).exists(), "{dir} deleted");
    }
    assert!(!fingerprint_dir(&f, &stale).exists());
    assert!(!fingerprint_dir(&f, &invalidated).exists());
    assert_eq!((swept.units, swept.unreadable), (2, 3));
}

#[test]
fn slashed_renders_mixed_separators_with_forward_slashes() {
    let joined = PathBuf::from("G:/Projects/swarog/target").join("debug");
    assert_eq!(
        slashed(&PathBuf::from("G:/Projects/swarog/target\\debug")),
        "G:/Projects/swarog/target/debug"
    );
    assert_eq!(slashed(&joined), "G:/Projects/swarog/target/debug");
    assert_eq!(slashed(Path::new("plain/unix/path")), "plain/unix/path");
}

#[test]
fn report_line_uses_forward_slashes_for_a_mixed_separator_profile() {
    let swept = Swept {
        units: 27521,
        ..Swept::default()
    };
    let report = Report {
        profile: PathBuf::from("G:/Projects/swarog/target\\debug"),
        outcome: Outcome::Swept(swept),
    };
    let line = report.to_string();
    assert!(
        line.starts_with("G:/Projects/swarog/target/debug: deleted 27521 stale units"),
        "{line}"
    );
    assert!(!line.contains('\\'), "{line}");
    let locked = Report {
        profile: PathBuf::from("a\\b/c"),
        outcome: Outcome::Locked,
    };
    assert!(locked.to_string().starts_with("a/b/c: skipped"), "{locked}");
}
