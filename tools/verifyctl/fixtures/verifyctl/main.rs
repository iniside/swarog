use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

fn main() -> ExitCode {
    if let Some(code) = processctl::dispatch_guardian_from_current_exe() {
        return code;
    }
    let executable = std::env::current_exe().expect("fixture executable");
    let stem = executable
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or_default();
    if stem.eq_ignore_ascii_case("splitproof") {
        return splitproof();
    }
    if stem.eq_ignore_ascii_case("cargo-audit") {
        return audit();
    }
    cargo(executable)
}

fn cargo(executable: PathBuf) -> ExitCode {
    let args: Vec<_> = std::env::args().skip(1).collect();
    record(&format!("cargo {}", args.join(" ")));
    if control("sleep-decoy") {
        std::thread::sleep(Duration::from_secs(30));
        return ExitCode::SUCCESS;
    }
    if args.first().map(String::as_str) == Some("tree") {
        return tree(&args);
    }
    if args == ["fuzz", "--help"] {
        // Simulates `cargo-fuzz` NOT being on PATH: the real `cargo fuzz --help`
        // fails this way when the subcommand plugin is missing. The fuzz stage
        // never re-probes after a successful `cargo install cargo-fuzz` (it
        // trusts the install and proceeds straight to the run loop below), so a
        // constant FAILURE here still lets `ctx.options.install` decide
        // skip-vs-install exactly like production.
        return ExitCode::FAILURE;
    }
    if args.iter().any(|arg| arg == "public-api") {
        if let Some(index) = args.iter().position(|arg| arg == "-p") {
            let root = std::env::current_dir().expect("fixture cwd");
            let snapshot = std::fs::read_to_string(
                root.join("docs/reference/public-api-baseline")
                    .join(format!("{}.txt", args[index + 1])),
            )
            .expect("public-api fixture snapshot");
            for line in snapshot.lines().filter(|line| !line.starts_with("# cargo-public-api")) {
                println!("{line}");
            }
        } else {
            println!("cargo-public-api 0.52.0");
        }
    }
    if let Some(index) = args.iter().position(|arg| arg == "--out") {
        let out = PathBuf::from(&args[index + 1]);
        let cwd = std::env::current_dir().expect("fixture cwd");
        if args.iter().any(|arg| arg == "opscatalog-gen") {
            // opscatalog-gen's `--out` is a FILE (opscatalog/src/generated.rs), unlike
            // csharp-client-gen's `--out` DIRECTORY. Writing it as a file (mirroring the
            // committed artifact) makes the freshness diff match -> PASS; treating it as a
            // dir (copy_tree) would create `generated.rs` as a directory, and the stage's
            // `std::fs::read` of a directory fails "Access is denied (os error 5)".
            if let Some(parent) = out.parent() {
                std::fs::create_dir_all(parent).expect("create fake opscatalog out dir");
            }
            let committed = cwd.join("opscatalog/src/generated.rs");
            let bytes = std::fs::read(&committed).unwrap_or_default();
            std::fs::write(&out, bytes).expect("write fake opscatalog generated.rs");
        } else {
            copy_tree(&cwd.join("clients/csharp/Generated"), &out);
        }
    }
    if control("sleep-build") && args.join(" ").contains("build --workspace") {
        record("sleeping");
        std::thread::sleep(Duration::from_secs(30));
    }
    if args.first().map(String::as_str) == Some("install") {
        if control("install-fail") {
            return ExitCode::FAILURE;
        }
        let bin = executable.parent().expect("fake bin directory");
        let target = bin.join(format!("cargo-audit{}", std::env::consts::EXE_SUFFIX));
        std::fs::copy(executable, target).expect("install fake cargo-audit");
        return ExitCode::SUCCESS;
    }
    if control("route-fail") && args.join(" ").contains("routecheck") {
        return ExitCode::FAILURE;
    }
    if control("advisory-fail") && args.iter().any(|arg| arg == "public-api") && args.iter().any(|arg| arg == "-p") {
        return ExitCode::FAILURE;
    }
    if control("slow-fail") && args.iter().any(|arg| arg == "mutants") && !args.iter().any(|arg| arg == "--version") {
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// Fake `cargo tree -e features` output for the `weles-async-island` stage.
///
/// Shaped like the real rendering (`<crate> feature "<name>"`) and, by default,
/// CLEAN — so the fake path exercises the stage's pass branch. Each variant
/// emits the positive control that stage half insists on, because a stage that
/// cannot see its control correctly refuses to pass: `-p weles` must show
/// weles's own `net`, and the workspace-wide inverted tree must show core/app's
/// `signal`. The `island-*` controls drive the failing branches.
fn tree(args: &[String]) -> ExitCode {
    if control("tree-fail") {
        return ExitCode::FAILURE;
    }
    // `island-no-control` omits the positive control each half depends on,
    // simulating a changed cargo rendering: the stage must FAIL rather than
    // pass on a check that can no longer see anything.
    let control_present = !control("island-no-control");
    if args.iter().any(|arg| arg == "libsqlite3-sys") {
        return sqlite_premise(args);
    }
    if args.iter().any(|arg| arg == "lore-wire") {
        return lore_wire_tree(args);
    }
    if args.iter().any(|arg| arg == "--workspace") {
        // `cargo tree -i tokio`: who enables tokio, and with what features.
        println!("tokio v1.52.3");
        if control_present {
            println!("├── tokio feature \"signal\"");
            println!("│   └── app v0.1.0 (fake/core/app)");
        }
        if control("island-workspace-process") {
            println!("├── tokio feature \"process\"");
            println!("│   └── someone v0.1.0 (fake/someone)");
        }
        return ExitCode::SUCCESS;
    }
    println!("weles v0.1.0 (fake/weles)");
    if control_present {
        println!("├── tokio feature \"net\"");
        println!("│   └── tokio v1.52.3");
    }
    println!("└── tokio feature \"rt-multi-thread\"");
    if control("island-weles-signal") {
        println!("├── tokio feature \"signal\"");
    }
    ExitCode::SUCCESS
}

/// Fake `cargo tree -p lore-wire` for the `dep-invariants` stage, argv pinned exactly.
/// By default a pure-Rust tree; `dep-native` adds a C-building `-sys` crate and
/// `dep-tree-error` fails the way a stale lock under `--locked` does.
fn lore_wire_tree(args: &[String]) -> ExitCode {
    if args
        != [
            "tree",
            "-p",
            "lore-wire",
            "--target",
            "all",
            "-e",
            "normal,build",
            "--locked",
            "--prefix",
            "none",
        ]
    {
        record("cargo tree lore-wire argv mismatch");
        return ExitCode::FAILURE;
    }
    if control("dep-tree-error") {
        eprintln!("error: the lock file needs to be updated but --locked was passed");
        return ExitCode::from(101);
    }
    println!("lore-wire v0.1.0 (fake/vendor/lore-wire)");
    println!("tonic v0.14.9");
    println!("windows-sys v0.61.2");
    if control("dep-native") {
        println!("libz-sys v1.1.22");
    }
    ExitCode::SUCCESS
}

/// Fake `cargo tree -i libsqlite3-sys` for the audit stage's premise check.
///
/// The argv is pinned exactly, like `audit`'s: a stage that drops a flag gets
/// a failing exit with no "did not match" text, so the stage reports a cargo
/// failure and every audit test that expects a pass goes red. By default it
/// gives real cargo's answer for a crate that is in the lock but not in the
/// build graph. Each `sqlite-*` control gives one of the other answers the
/// stage must refuse.
fn sqlite_premise(args: &[String]) -> ExitCode {
    if args
        != [
            "tree",
            "-i",
            "libsqlite3-sys",
            "--workspace",
            "--target",
            "all",
            "-e",
            "all",
            "--locked",
        ]
    {
        record("cargo tree premise argv mismatch");
        return ExitCode::FAILURE;
    }
    if control("sqlite-stale") {
        // The crate left the lock.
        eprintln!("error: package ID specification `libsqlite3-sys` did not match any packages");
        return ExitCode::from(101);
    }
    if control("sqlite-compiled") {
        // The crate is in the build graph.
        println!("libsqlite3-sys v0.30.1");
        println!("└── sqlx-sqlite v0.8.6");
        println!("    └── sqlx v0.8.6");
        return ExitCode::SUCCESS;
    }
    if control("sqlite-tree-error") {
        // Any other cargo failure, e.g. a lock that needs updating.
        eprintln!("error: the lock file needs to be updated but --locked was passed");
        return ExitCode::from(101);
    }
    if control("sqlite-silent") {
        // Exit 0 and empty stdout, but without the warning that says why.
        return ExitCode::SUCCESS;
    }
    eprintln!("warning: nothing to print.");
    ExitCode::SUCCESS
}

fn copy_tree(source: &std::path::Path, target: &std::path::Path) {
    std::fs::create_dir_all(target).expect("create fake generated tree");
    for entry in std::fs::read_dir(source).expect("read generated tree") {
        let path = entry.expect("generated entry").path();
        if path.is_file() {
            std::fs::copy(&path, target.join(path.file_name().unwrap())).expect("copy generated file");
        }
    }
}

fn audit() -> ExitCode {
    let args: Vec<_> = std::env::args().skip(1).collect();
    record(&format!("cargo-audit {}", args.join(" ")));
    if args
        != [
            "audit",
            "--ignore",
            "RUSTSEC-2023-0071",
            "--ignore",
            "RUSTSEC-2026-0459",
        ]
    {
        record("cargo-audit argv mismatch");
        return ExitCode::FAILURE;
    }
    if control("audit-network-fail") {
        record("audit network failure");
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn splitproof() -> ExitCode {
    match processctl::BorrowedLease::consume_inherited_if_present("splitproof") {
        Ok(Some(lease)) => record(&format!("splitproof borrowed {}", lease.run_id())),
        Ok(None) => {
            record("splitproof lease error: missing lease");
            return ExitCode::FAILURE;
        }
        Err(error) => {
            record(&format!("splitproof lease error: {error}"));
            return ExitCode::FAILURE;
        }
    }
    record(&format!(
        "splitproof skip-build {}",
        std::env::var("SPLITPROOF_SKIP_BUILD").unwrap_or_else(|_| "missing".into())
    ));
    ExitCode::SUCCESS
}

fn control(name: &str) -> bool {
    std::env::var("RUSTFLAGS")
        .ok()
        .is_some_and(|value| value.split(',').any(|item| item == name))
}

fn record(message: &str) {
    let Some(target) = std::env::var_os("CARGO_TARGET_DIR") else {
        return;
    };
    let path = PathBuf::from(target)
        .parent()
        .expect("target parent")
        .join("record.log");
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .expect("open record");
    writeln!(file, "{message}").expect("write record");
    if std::env::var_os("VERIFYCTL_POISON").is_some() {
        writeln!(file, "POISON LEAKED").expect("write poison marker");
    }
    if std::env::var_os("SWAROG_ROLLOUT_LOCK").is_some() {
        writeln!(file, "ROLLOUT LOCK LEAKED").expect("write rollout lock marker");
    }
}
