use super::*;
use crate::host::tests::argv;
use crate::run::parse;

fn args(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_string).collect()
}

fn bench() -> Remote {
    Remote { alias: "bench".to_string(), dir: DEFAULT_DIR.to_string() }
}

#[test]
fn parse_reads_remote_and_its_dir() {
    assert_eq!(parse(&args("--smoke-only")).unwrap().remote, None);
    assert_eq!(parse(&args("--smoke-only --remote bench")).unwrap().remote, Some(bench()));
    let custom = parse(&args("--players 10 --duration-secs 60 --remote bench --remote-dir /srv/loadgen/")).unwrap();
    assert_eq!(custom.remote, Some(Remote { alias: "bench".to_string(), dir: "/srv/loadgen".to_string() }));
}

#[test]
fn parse_refuses_a_remote_dir_the_host_shell_would_misread() {
    for (line, needle) in [
        ("--smoke-only --remote-dir /srv/x", "--remote-dir needs --remote"),
        ("--smoke-only --remote bench --remote-dir srv/x", "absolute"),
        ("--smoke-only --remote bench --remote-dir ~/x", "absolute"),
        ("--smoke-only --remote bench --remote-dir /", "not a checkout"),
        ("--smoke-only --remote bench --remote-dir /opt/swarog", "never touches"),
        ("--smoke-only --remote bench --remote-dir /opt/swarog/sub", "never touches"),
        ("--smoke-only --remote bench --remote-dir /opt//swarog", "segment"),
        ("--smoke-only --remote bench --remote-dir /opt/./swarog", "segment"),
        ("--smoke-only --remote bench --remote-dir /srv/../opt/swarog", "segment"),
        ("--smoke-only --remote -oProxyCommand=x", "not an ssh host alias"),
        ("--smoke-only --remote", "--remote needs a value"),
    ] {
        let err = parse(&args(line)).unwrap_err();
        assert!(err.contains(needle), "{line}: {err}");
    }
    assert_eq!(Remote::parse("bench".to_string(), Some("/opt/swarog-loadgen".to_string())).unwrap(), bench());
}

#[test]
fn a_local_run_records_no_remote_in_its_args() {
    let local = serde_json::to_value(parse(&args("--smoke-only")).unwrap()).unwrap();
    assert!(local.get("remote").is_none(), "{local}");
    let remote = serde_json::to_value(parse(&args("--smoke-only --remote bench")).unwrap()).unwrap();
    assert_eq!(remote["remote"]["alias"], "bench");
}

#[test]
fn dirty_paths_lists_tracked_changes_only() {
    assert!(dirty_paths("").is_empty());
    assert!(dirty_paths("?? scratch.txt\n!! target/\n").is_empty());
    assert_eq!(dirty_paths(" M tools/a.rs\nM  b.rs\nR  old.rs -> new.rs\n?? c\n"), ["tools/a.rs", "b.rs", "old.rs -> new.rs"]);
}

#[test]
fn bundle_range_sends_only_what_the_host_lacks() {
    let head = "a".repeat(40);
    let old = "b".repeat(40);
    assert_eq!(bundle_range(None, &head, HostCommit::Unknown), Some("HEAD".to_string()));
    assert_eq!(bundle_range(Some(&old), &head, HostCommit::Behind), Some(format!("{old}..HEAD")));
    assert_eq!(bundle_range(Some(&old), &head, HostCommit::Unknown), Some("HEAD".to_string()), "an unknown remote commit cannot be a bundle prerequisite");
    assert_eq!(bundle_range(Some(&head), &head, HostCommit::Behind), None);
    assert_eq!(bundle_range(Some(&old), &head, HostCommit::Contains), None, "old..HEAD is empty when the host is ahead of HEAD");
}

#[test]
fn parse_remote_head_reads_a_commit_or_none() {
    assert_eq!(parse_remote_head("\n").unwrap(), None);
    let head = "0123456789abcdef0123456789abcdef01234567";
    assert_eq!(parse_remote_head(&format!("{head}\n")).unwrap(), Some(head.to_string()));
    assert!(parse_remote_head("fatal: not a git repository").is_err());
}

#[test]
fn checkout_script_fetches_the_bundle_only_when_one_is_sent() {
    assert_eq!(checkout_script("abc", false), "git -c advice.detachedHead=false checkout -q -f --detach 'abc'");
    assert_eq!(
        checkout_script("abc", true),
        "cat > .git/loadgen.bundle && git fetch -q --no-tags .git/loadgen.bundle HEAD && rm -f .git/loadgen.bundle \
&& git -c advice.detachedHead=false checkout -q -f --detach 'abc'"
    );
    let command = bench().script("true");
    assert_eq!(
        argv(&command),
        [
            "ssh", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=5", "-o", "ServerAliveCountMax=3",
            "bench", "cd -- '/opt/swarog-loadgen' && true",
        ]
    );
}

#[test]
fn a_held_lock_refuses_with_its_path_and_the_command_that_removes_it() {
    assert!(lock_reply(&bench(), "locked\n").is_ok());
    let err = lock_reply(&bench(), "held\n").unwrap_err();
    assert_eq!(
        err,
        "loadgen run: /opt/swarog-loadgen/.git/loadgen-run.lock exists on bench, so another run holds it; when no loadgen run \
is live, remove it with: ssh bench rmdir -- '/opt/swarog-loadgen/.git/loadgen-run.lock'"
    );
    assert!(lock_reply(&bench(), "").is_err());
    let err = lock_reply(&bench(), "foreign\n").unwrap_err();
    assert!(err.contains("/opt/swarog-loadgen on bench is not empty and not a git checkout"), "{err}");
}

#[test]
fn the_lock_is_taken_by_mkdir_alone_and_a_foreign_directory_is_refused_before_git_init() {
    let script = lock_script(&bench());
    assert!(script.contains("if mkdir .git/loadgen-run.lock 2>/dev/null; then echo locked; elif [ -d .git/loadgen-run.lock ]; then echo held;"), "{script}");
    assert!(!script.contains("[ -e"), "a check before the mkdir races: {script}");
    let foreign = script.find("echo foreign").unwrap();
    assert!(foreign < script.find("git init").unwrap(), "{script}");
}

#[test]
fn the_server_host_is_the_ssh_hostname_with_ipv6_bracketed() {
    let config = "user bench\nhostname 10.0.0.7\nport 22\n";
    assert_eq!(ssh_config_hostname(config).unwrap(), "10.0.0.7");
    assert!(ssh_config_hostname("user bench\n").is_err());
    assert_eq!(server_host("10.0.0.7").unwrap(), "10.0.0.7");
    assert_eq!(server_host("bench.example").unwrap(), "bench.example");
    assert_eq!(server_host("2001:db8::7").unwrap(), "[2001:db8::7]");
    assert_eq!(server_host("[2001:db8::7]").unwrap(), "[2001:db8::7]");
    assert!(server_host("fe80::1%eth0").unwrap_err().contains("zone"));
}
