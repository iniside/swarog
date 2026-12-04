use super::*;
use std::io::{BufRead, BufReader};
use std::process::Stdio;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

const HELPER_ENV: &str = "LOADGEN_NATIVE_SPIN_HELPER";
const HELPER_THREADS: usize = 4;

#[test]
fn cpu_list_round_trips() {
    for (text, len) in [("8-45,47", 39), ("0", 1), ("0-1,3,5-7", 6), ("1023", 1)] {
        let set = CpuSet::parse(text).unwrap();
        assert_eq!(set.to_string(), text);
        assert_eq!(set.len(), len);
    }
    assert_eq!(CpuSet::parse("3,1,2").unwrap().to_string(), "1-3");
    assert_eq!([5, 1, 2].into_iter().collect::<CpuSet>().to_string(), "1-2,5");
}

#[test]
fn cpu_list_rejects_malformed_lists() {
    for text in ["", ",", "1,", ",1", "a", "1-", "-1", "1--2", "5-3", "1,1", "0-2,2", " 1", "1 ", "+1", "1024", "0-5000"] {
        let err = CpuSet::parse(text).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{text:?}");
    }
}

#[test]
fn proc_stat_cpu_ticks_are_utime_plus_stime() {
    let stat = "4242 (spin (x) y) R 1 4242 4242 0 -1 4194304 100 0 0 0 7 5 0 0 20 0 3 0 99 1000 50";
    assert_eq!(stat_cpu_ticks(stat), Some(12));
    assert_eq!(stat_cpu_ticks("4242 (spin) R 1"), None);
}

#[test]
fn a_cpu_is_in_its_own_sibling_set() {
    let logical = logical_cpus().unwrap();
    let cpu = logical.iter().last().unwrap();
    let siblings = core_siblings(cpu).unwrap();
    assert!(siblings.contains(cpu), "cpu {cpu} siblings {siblings}");
    assert!(siblings.is_subset(&logical), "siblings {siblings} logical {logical}");
}

#[cfg(windows)]
#[test]
fn windows_cpu_index_past_63_errors() {
    let err = core_siblings(64).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    let group = KillGroup::new().unwrap();
    let err = spawn_pinned(Command::new(std::env::current_exe().unwrap()), &CpuSet::single(64), &group).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    assert!(err.to_string().contains("0-63"), "{err}");
}

/// Not a test on its own: the body of the child that `spawn_helper` starts. It spins on several threads,
/// reports the CPUs they ran on, and keeps spinning until killed (or a minute passes).
#[test]
fn spin_helper() {
    if std::env::var_os(HELPER_ENV).is_none() {
        return;
    }
    let stop = Instant::now() + Duration::from_secs(60);
    let (seen_tx, seen_rx) = mpsc::channel::<CpuSet>();
    let spinners: Vec<_> = (0..HELPER_THREADS)
        .map(|_| {
            let seen_tx = seen_tx.clone();
            thread::spawn(move || {
                let sampled_until = Instant::now() + Duration::from_millis(300);
                let mut seen = BTreeSet::new();
                while Instant::now() < sampled_until {
                    seen.insert(imp::current_cpu());
                }
                seen_tx.send(seen.into_iter().collect()).unwrap();
                while Instant::now() < stop {
                    std::hint::spin_loop();
                }
            })
        })
        .collect();
    let ran_on: CpuSet = seen_rx.iter().take(HELPER_THREADS).flat_map(|set| set.iter().collect::<Vec<_>>()).collect();
    let parallelism = thread::available_parallelism().unwrap().get();
    println!("ready parallelism={parallelism} ran_on={ran_on}");
    for spinner in spinners {
        spinner.join().unwrap();
    }
}

struct Helper {
    child: Child,
    #[cfg(target_os = "linux")]
    parallelism: usize,
    ran_on: CpuSet,
}

fn spawn_helper(cpus: &CpuSet, group: &KillGroup) -> Helper {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "native::tests::spin_helper", "--nocapture", "--test-threads=1"])
        .env(HELPER_ENV, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = spawn_pinned(command, cpus, group).unwrap();
    let stdout = child.stdout.take().unwrap();
    let (line_tx, line_rx) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Some((_, ready)) = line.split_once("ready ") {
                let _ = line_tx.send(ready.to_string());
                return;
            }
        }
    });
    let ready = line_rx.recv_timeout(Duration::from_secs(30)).expect("helper reports ready");
    let field = |key: &str| {
        ready.split(' ').find_map(|pair| pair.strip_prefix(key)).unwrap_or_else(|| panic!("{key} in {ready:?}")).to_string()
    };
    Helper {
        child,
        #[cfg(target_os = "linux")]
        parallelism: field("parallelism=").parse().unwrap(),
        ran_on: CpuSet::parse(&field("ran_on=")).unwrap(),
    }
}

/// The two highest logical CPUs (one on a single-CPU host).
fn target_cpus() -> CpuSet {
    let logical = logical_cpus().unwrap();
    let skip = logical.len().saturating_sub(2);
    logical.iter().skip(skip).collect()
}

#[test]
fn a_pinned_child_runs_only_on_its_set_and_burns_cpu() {
    let cpus = target_cpus();
    let group = KillGroup::new().unwrap();
    let helper = spawn_helper(&cpus, &group);
    let pid = helper.child.id();

    assert_eq!(affinity_of(pid).unwrap(), cpus);
    assert!(helper.ran_on.is_subset(&cpus), "threads ran on {}, pinned to {cpus}", helper.ran_on);
    #[cfg(target_os = "linux")]
    assert_eq!(helper.parallelism, cpus.len());

    let before = cpu_time(pid).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let now = cpu_time(pid).unwrap();
        if now >= before + Duration::from_millis(200) {
            break;
        }
        assert!(Instant::now() < deadline, "cpu time {before:?} -> {now:?} in 30 s");
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn spawning_never_changes_loadgens_own_affinity() {
    let me = std::process::id();
    let own = affinity_of(me).unwrap();
    let group = KillGroup::new().unwrap();

    let mut helper = spawn_helper(&target_cpus(), &group);
    assert_eq!(affinity_of(me).unwrap(), own, "after a pinned spawn");
    let _ = helper.child.kill();
    let _ = helper.child.wait();

    // A CPU the OS does not have: the spawn (Linux) or the child's SetProcessAffinityMask (Windows) fails.
    #[cfg(windows)]
    let present = logical_cpus().unwrap();
    #[cfg(target_os = "linux")]
    let present = CpuSet::parse(std::fs::read_to_string("/sys/devices/system/cpu/online").unwrap().trim()).unwrap();
    let bound = if cfg!(windows) { usize::BITS as usize } else { MAX_CPUS };
    let Some(absent) = (0..bound).find(|cpu| !present.contains(*cpu)) else {
        return;
    };
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args(["--exact", "native::tests::spin_helper"]).stdout(Stdio::null()).stderr(Stdio::null());
    let err = spawn_pinned(command, &CpuSet::single(absent), &group).unwrap_err();
    assert_eq!(affinity_of(me).unwrap(), own, "after a failed pinned spawn ({err})");
    #[cfg(target_os = "linux")]
    assert!(err.to_string().contains("sched_setaffinity"), "{err}");
    // The child existed (created suspended) and must be gone: killed and reaped, so no handle keeps it open.
    #[cfg(windows)]
    {
        let text = err.to_string();
        assert!(text.contains("SetProcessAffinityMask"), "{err}");
        let pid: u32 = text
            .split_once("child pid ")
            .and_then(|(_, rest)| rest.split(' ').next())
            .and_then(|pid| pid.parse().ok())
            .unwrap_or_else(|| panic!("no child pid in {err}"));
        assert!(affinity_of(pid).is_err(), "failed child {pid} still exists ({err})");
    }
}

#[test]
fn dropping_the_kill_group_kills_the_child() {
    let group = KillGroup::new().unwrap();
    let mut helper = spawn_helper(&target_cpus(), &group);
    assert!(helper.child.try_wait().unwrap().is_none());

    drop(group);
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = helper.child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "child {} still running after the group dropped", helper.child.id());
        thread::sleep(Duration::from_millis(20));
    };
    // The helper spins for a minute on its own; a Job Object kill exits it with code 0.
    #[cfg(target_os = "linux")]
    assert_eq!(std::os::unix::process::ExitStatusExt::signal(&status), Some(libc::SIGKILL), "{status}");
    let _ = status;
}
