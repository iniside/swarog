//! Process primitives for the native `loadgen run`: CPU lists, SMT siblings, spawning a child pinned to a CPU
//! set inside a kill group, and reading a process's affinity and CPU time back from the OS; the native server env,
//! the host `psql` and the Postgres preflight; the run's child fleet, its drive loop and CPU sampler.

use crate::report::GenExit;
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fmt;
use std::io::{self, Write};
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// Linux `CPU_SETSIZE`; a parsed CPU list may not name an index at or past it.
pub const MAX_CPUS: usize = 1024;

/// A set of logical CPU indexes, written as a Linux CPU list (`"8-45,47"`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CpuSet(BTreeSet<usize>);

impl CpuSet {
    pub fn single(cpu: usize) -> CpuSet {
        CpuSet(BTreeSet::from([cpu]))
    }

    /// Parses a CPU list: comma-separated indexes and inclusive `lo-hi` ranges, no spaces, no CPU twice.
    pub fn parse(text: &str) -> io::Result<CpuSet> {
        let invalid = |why: String| io::Error::new(io::ErrorKind::InvalidInput, format!("cpu list {text:?}: {why}"));
        if text.is_empty() {
            return Err(invalid("empty".to_string()));
        }
        let mut set = BTreeSet::new();
        for item in text.split(',') {
            let (lo, hi) = item.split_once('-').unwrap_or((item, item));
            let (Some(lo), Some(hi)) = (parse_index(lo), parse_index(hi)) else {
                return Err(invalid(format!("bad item {item:?}")));
            };
            if lo > hi {
                return Err(invalid(format!("reversed range {item:?}")));
            }
            if hi >= MAX_CPUS {
                return Err(invalid(format!("cpu {hi} is past {}", MAX_CPUS - 1)));
            }
            for cpu in lo..=hi {
                if !set.insert(cpu) {
                    return Err(invalid(format!("cpu {cpu} named twice")));
                }
            }
        }
        Ok(CpuSet(set))
    }

    pub fn contains(&self, cpu: usize) -> bool {
        self.0.contains(&cpu)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.0.iter().copied()
    }

    pub fn is_disjoint(&self, other: &CpuSet) -> bool {
        self.0.is_disjoint(&other.0)
    }

    pub fn is_subset(&self, other: &CpuSet) -> bool {
        self.0.is_subset(&other.0)
    }

    pub fn difference(&self, other: &CpuSet) -> CpuSet {
        CpuSet(self.0.difference(&other.0).copied().collect())
    }
}

fn parse_index(digits: &str) -> Option<usize> {
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

impl FromIterator<usize> for CpuSet {
    fn from_iter<I: IntoIterator<Item = usize>>(iter: I) -> CpuSet {
        CpuSet(iter.into_iter().collect())
    }
}

impl fmt::Display for CpuSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut cpus = self.iter().peekable();
        let mut first = true;
        while let Some(lo) = cpus.next() {
            let mut hi = lo;
            while cpus.peek() == Some(&(hi + 1)) {
                hi += 1;
                cpus.next();
            }
            if !first {
                f.write_str(",")?;
            }
            first = false;
            if hi == lo {
                write!(f, "{lo}")?;
            } else {
                write!(f, "{lo}-{hi}")?;
            }
        }
        Ok(())
    }
}

#[cfg(any(windows, target_os = "linux"))]
fn named(call: &str, err: io::Error) -> io::Error {
    io::Error::new(err.kind(), format!("{call}: {err}"))
}

#[cfg(any(windows, target_os = "linux"))]
fn os_error(call: &str) -> io::Error {
    named(call, io::Error::last_os_error())
}

/// Spawns `command` with every thread confined to `cpus` from its first instruction, adds it to `group`
/// and reads the affinity back; a mismatch kills the child and errors. On Linux the child's `PDEATHSIG` fires
/// when the spawning thread exits, so spawn from a thread that outlives the child.
pub fn spawn_pinned(command: Command, cpus: &CpuSet, group: &KillGroup) -> io::Result<Child> {
    if cpus.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "spawn_pinned: empty cpu set",
        ));
    }
    let mut child = imp::spawn_pinned(command, cpus, group)?;
    let pid = child.id();
    let mismatch = match affinity_of(pid) {
        Ok(actual) if actual == *cpus => return Ok(child),
        Ok(actual) => io::Error::other(format!("pid {pid}: affinity {actual} read back, {cpus} set")),
        Err(err) => err,
    };
    let _ = child.kill();
    let _ = child.wait();
    Err(mismatch)
}

/// The logical CPUs loadgen's own affinity allows; an empty set (Windows: loadgen spans processor groups) is an error.
pub fn logical_cpus() -> io::Result<CpuSet> {
    let cpus = imp::logical_cpus()?;
    if cpus.is_empty() {
        return Err(io::Error::other("logical_cpus: the OS reports an empty cpu set"));
    }
    Ok(cpus)
}

pub use imp::{affinity_of, core_siblings, cpu_time, KillGroup};

/// The user plus system CPU clock ticks of a `/proc/<pid>/stat` line (fields 14 and 15).
#[cfg(any(target_os = "linux", test))]
fn stat_cpu_ticks(stat: &str) -> Option<u64> {
    let (_, after_comm) = stat.rsplit_once(')')?;
    let mut fields = after_comm.split_whitespace().skip(11);
    let user: u64 = fields.next()?.parse().ok()?;
    let system: u64 = fields.next()?.parse().ok()?;
    Some(user + system)
}

#[cfg(windows)]
mod imp {
    use super::{named, os_error, CpuSet};
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Command};
    use std::time::Duration;
    use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, FILETIME, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::SystemInformation::{
        GetLogicalProcessorInformationEx, RelationProcessorCore, GROUP_AFFINITY,
        SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetProcessAffinityMask, GetProcessTimes, OpenProcess, OpenThread, ResumeThread,
        SetProcessAffinityMask, CREATE_SUSPENDED, PROCESS_QUERY_LIMITED_INFORMATION, THREAD_SUSPEND_RESUME,
    };

    fn mask_of(cpus: &CpuSet) -> io::Result<usize> {
        let mut mask = 0usize;
        for cpu in cpus.iter() {
            if cpu >= usize::BITS as usize {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("cpu {cpu}: Windows affinity reaches CPUs 0-63 only (one processor group)"),
                ));
            }
            mask |= 1 << cpu;
        }
        Ok(mask)
    }

    fn set_of(mask: usize) -> CpuSet {
        (0..usize::BITS as usize).filter(|bit| mask & (1 << bit) != 0).collect()
    }

    fn open(pid: u32) -> io::Result<OwnedHandle> {
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return Err(os_error(&format!("OpenProcess({pid})")));
        }
        Ok(unsafe { OwnedHandle::from_raw_handle(handle as RawHandle) })
    }

    fn masks(process: HANDLE) -> io::Result<(usize, usize)> {
        let (mut own, mut system) = (0usize, 0usize);
        if unsafe { GetProcessAffinityMask(process, &mut own, &mut system) } == 0 {
            return Err(os_error("GetProcessAffinityMask"));
        }
        Ok((own, system))
    }

    /// The CPUs loadgen's process affinity mask allows (empty when loadgen spans groups), like Linux
    /// `sched_getaffinity(0)`.
    pub fn logical_cpus() -> io::Result<CpuSet> {
        let (own, _) = masks(unsafe { GetCurrentProcess() })?;
        Ok(set_of(own))
    }

    /// The logical CPUs of loadgen's processor group (the system affinity mask).
    #[cfg(test)]
    pub fn system_cpus() -> io::Result<CpuSet> {
        let (_, system) = masks(unsafe { GetCurrentProcess() })?;
        Ok(set_of(system))
    }

    /// The logical CPUs sharing `cpu`'s physical core, `cpu` included.
    pub fn core_siblings(cpu: usize) -> io::Result<CpuSet> {
        let bit = mask_of(&CpuSet::single(cpu))?;
        let call = "GetLogicalProcessorInformationEx(RelationProcessorCore)";
        let mut len = 0u32;
        if unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, std::ptr::null_mut(), &mut len) } == 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) {
                return Err(named(call, err));
            }
        }
        let mut buffer = vec![0u64; (len as usize).div_ceil(8)];
        let entries = buffer.as_mut_ptr().cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>();
        if unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, entries, &mut len) } == 0 {
            return Err(os_error(call));
        }
        let bytes = buffer.as_ptr().cast::<u8>();
        let mut offset = 0usize;
        while offset < len as usize {
            let entry = unsafe { bytes.add(offset).cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>() };
            let size = unsafe { (&raw const (*entry).Size).read_unaligned() } as usize;
            if size == 0 {
                break;
            }
            let processor = unsafe { &raw const (*entry).Anonymous.Processor };
            let groups = unsafe { (&raw const (*processor).GroupCount).read_unaligned() } as usize;
            let group_masks = unsafe { (&raw const (*processor).GroupMask).cast::<GROUP_AFFINITY>() };
            for index in 0..groups {
                let affinity = unsafe { group_masks.add(index).read_unaligned() };
                if affinity.Group == 0 && affinity.Mask & bit != 0 {
                    return Ok(set_of(affinity.Mask));
                }
            }
            offset += size;
        }
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("{call}: no core in processor group 0 holds cpu {cpu}"),
        ))
    }

    /// Creates the child suspended, adds it to `group`, sets its mask, then resumes its only thread, so it runs
    /// no instruction outside `cpus` or outside the job. Replaces any creation flags set on `command`.
    pub(super) fn spawn_pinned(mut command: Command, cpus: &CpuSet, group: &KillGroup) -> io::Result<Child> {
        let mask = mask_of(cpus)?;
        command.creation_flags(CREATE_SUSPENDED);
        let mut child = command
            .spawn()
            .map_err(|err| named(&format!("spawn {:?}", command.get_program()), err))?;
        let pid = child.id();
        let started = group
            .add(&child)
            .and_then(|()| pin(&child, mask, cpus))
            .and_then(|()| resume(pid));
        if let Err(err) = started {
            let _ = child.kill();
            let _ = child.wait();
            return Err(named(&format!("spawn_pinned: child pid {pid} killed"), err));
        }
        Ok(child)
    }

    fn pin(child: &Child, mask: usize, cpus: &CpuSet) -> io::Result<()> {
        if unsafe { SetProcessAffinityMask(child.as_raw_handle() as HANDLE, mask) } == 0 {
            return Err(os_error(&format!("SetProcessAffinityMask({}, {cpus})", child.id())));
        }
        Ok(())
    }

    /// Resumes the main thread of a process created suspended: std's `Child` keeps no thread handle, so the
    /// thread is found in a ToolHelp snapshot, where a suspended new process has exactly one.
    fn resume(pid: u32) -> io::Result<()> {
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(os_error("CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD)"));
        }
        let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot as RawHandle) };
        let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
        entry.dwSize = size_of::<THREADENTRY32>() as u32;
        let mut threads = Vec::new();
        let mut more = unsafe { Thread32First(snapshot.as_raw_handle() as HANDLE, &mut entry) } != 0;
        while more {
            if entry.th32OwnerProcessID == pid {
                threads.push(entry.th32ThreadID);
            }
            more = unsafe { Thread32Next(snapshot.as_raw_handle() as HANDLE, &mut entry) } != 0;
        }
        let [tid] = threads[..] else {
            return Err(io::Error::other(format!(
                "pid {pid}: {} threads in the snapshot, 1 expected",
                threads.len()
            )));
        };
        let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, tid) };
        if thread.is_null() {
            return Err(os_error(&format!("OpenThread({tid})")));
        }
        let thread = unsafe { OwnedHandle::from_raw_handle(thread as RawHandle) };
        if unsafe { ResumeThread(thread.as_raw_handle() as HANDLE) } == u32::MAX {
            return Err(os_error(&format!("ResumeThread({tid})")));
        }
        Ok(())
    }

    pub fn affinity_of(pid: u32) -> io::Result<CpuSet> {
        let process = open(pid)?;
        let (own, _) = masks(process.as_raw_handle() as HANDLE)?;
        Ok(set_of(own))
    }

    /// Kernel plus user CPU time the process has used so far.
    pub fn cpu_time(pid: u32) -> io::Result<Duration> {
        let process = open(pid)?;
        let zero = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
        let ok = unsafe {
            GetProcessTimes(
                process.as_raw_handle() as HANDLE,
                &mut created,
                &mut exited,
                &mut kernel,
                &mut user,
            )
        };
        if ok == 0 {
            return Err(os_error(&format!("GetProcessTimes({pid})")));
        }
        let ticks = |time: FILETIME| (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
        Ok(Duration::from_nanos((ticks(kernel) + ticks(user)) * 100))
    }

    /// A Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`: dropping it, or loadgen exiting any way, kills every
    /// member. The handle is not inheritable, so no child keeps the job open.
    pub struct KillGroup {
        job: OwnedHandle,
    }

    impl KillGroup {
        pub fn new() -> io::Result<KillGroup> {
            let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if job.is_null() {
                return Err(os_error("CreateJobObjectW"));
            }
            let job = unsafe { OwnedHandle::from_raw_handle(job as RawHandle) };
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = unsafe {
                SetInformationJobObject(
                    job.as_raw_handle() as HANDLE,
                    JobObjectExtendedLimitInformation,
                    (&raw const limits).cast(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if ok == 0 {
                return Err(os_error("SetInformationJobObject(KILL_ON_JOB_CLOSE)"));
            }
            Ok(KillGroup { job })
        }

        fn add(&self, child: &Child) -> io::Result<()> {
            let ok = unsafe {
                AssignProcessToJobObject(self.job.as_raw_handle() as HANDLE, child.as_raw_handle() as HANDLE)
            };
            if ok == 0 {
                return Err(os_error(&format!("AssignProcessToJobObject({})", child.id())));
            }
            Ok(())
        }
    }

    #[cfg(test)]
    pub(crate) fn current_cpu() -> usize {
        unsafe { windows_sys::Win32::System::Threading::GetCurrentProcessorNumber() as usize }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::{named, os_error, stat_cpu_ticks, CpuSet, MAX_CPUS};
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command};
    use std::sync::{Mutex, PoisonError};
    use std::time::Duration;

    fn read_list(path: &str) -> io::Result<CpuSet> {
        let text = std::fs::read_to_string(path).map_err(|err| named(&format!("read {path}"), err))?;
        CpuSet::parse(text.trim())
    }

    /// The CPUs loadgen's affinity allows (`sched_getaffinity` of the calling thread).
    pub fn logical_cpus() -> io::Result<CpuSet> {
        let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
        if unsafe { libc::sched_getaffinity(0, size_of::<libc::cpu_set_t>(), &mut set) } != 0 {
            return Err(os_error("sched_getaffinity(0)"));
        }
        Ok((0..MAX_CPUS)
            .filter(|&cpu| unsafe { libc::CPU_ISSET(cpu, &set) })
            .collect())
    }

    /// The logical CPUs sharing `cpu`'s physical core, `cpu` included.
    pub fn core_siblings(cpu: usize) -> io::Result<CpuSet> {
        read_list(&format!(
            "/sys/devices/system/cpu/cpu{cpu}/topology/thread_siblings_list"
        ))
    }

    fn cpu_set_of(cpus: &CpuSet) -> io::Result<libc::cpu_set_t> {
        let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
        for cpu in cpus.iter() {
            if cpu >= MAX_CPUS {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("cpu {cpu} is past {}", MAX_CPUS - 1),
                ));
            }
            unsafe { libc::CPU_SET(cpu, &mut set) };
        }
        Ok(set)
    }

    pub(super) fn spawn_pinned(mut command: Command, cpus: &CpuSet, group: &KillGroup) -> io::Result<Child> {
        let set = cpu_set_of(cpus)?;
        let parent = std::process::id() as libc::pid_t;
        unsafe {
            command.pre_exec(move || {
                if libc::sched_setaffinity(0, size_of::<libc::cpu_set_t>(), &set) != 0 {
                    return Err(io::Error::last_os_error());
                }
                // A generator holds a UDP socket per user.
                let mut files: libc::rlimit = std::mem::zeroed();
                if libc::getrlimit(libc::RLIMIT_NOFILE, &mut files) != 0 {
                    return Err(io::Error::last_os_error());
                }
                files.rlim_cur = files.rlim_max;
                if libc::setrlimit(libc::RLIMIT_NOFILE, &files) != 0 {
                    return Err(io::Error::last_os_error());
                }
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as libc::c_ulong) != 0 {
                    return Err(io::Error::last_os_error());
                }
                // The parent may have died before PDEATHSIG was armed.
                if libc::getppid() != parent {
                    return Err(io::Error::from_raw_os_error(libc::ESRCH));
                }
                Ok(())
            });
        }
        let program = command.get_program().to_owned();
        let mut child = command.spawn().map_err(|err| {
            named(
                &format!("spawn {program:?} (sched_setaffinity, setrlimit(RLIMIT_NOFILE), prctl in pre_exec)"),
                err,
            )
        })?;
        if let Err(err) = group.add(&child) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(err);
        }
        Ok(child)
    }

    /// The affinity every thread of `pid` shares; threads that disagree are an error.
    pub fn affinity_of(pid: u32) -> io::Result<CpuSet> {
        let dir = format!("/proc/{pid}/task");
        let mut shared: Option<CpuSet> = None;
        for entry in std::fs::read_dir(&dir).map_err(|err| named(&format!("read_dir {dir}"), err))? {
            let entry = entry.map_err(|err| named(&format!("read_dir {dir}"), err))?;
            let Some(tid) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<libc::pid_t>().ok())
            else {
                continue;
            };
            let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
            if unsafe { libc::sched_getaffinity(tid, size_of::<libc::cpu_set_t>(), &mut set) } != 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::ESRCH) {
                    continue;
                }
                return Err(named(&format!("sched_getaffinity({tid})"), err));
            }
            let cpus: CpuSet = (0..MAX_CPUS)
                .filter(|&cpu| unsafe { libc::CPU_ISSET(cpu, &set) })
                .collect();
            match &shared {
                None => shared = Some(cpus),
                Some(first) if *first != cpus => {
                    return Err(io::Error::other(format!(
                        "pid {pid}: thread {tid} affinity {cpus}, another thread {first}"
                    )));
                }
                Some(_) => {}
            }
        }
        shared.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("pid {pid}: no thread in {dir}")))
    }

    /// User plus system CPU time the process has used so far.
    pub fn cpu_time(pid: u32) -> io::Result<Duration> {
        let path = format!("/proc/{pid}/stat");
        let stat = std::fs::read_to_string(&path).map_err(|err| named(&format!("read {path}"), err))?;
        let ticks = stat_cpu_ticks(&stat)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, format!("{path}: no utime/stime fields")))?;
        let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        if hz <= 0 {
            return Err(os_error("sysconf(_SC_CLK_TCK)"));
        }
        Ok(Duration::from_nanos(ticks.saturating_mul(1_000_000_000) / hz as u64))
    }

    /// Every member gets SIGKILL through its pidfd when this drops (a pidfd never names a reused pid); a member
    /// also dies with loadgen through `PDEATHSIG`.
    pub struct KillGroup {
        pidfds: Mutex<Vec<OwnedFd>>,
    }

    impl KillGroup {
        pub fn new() -> io::Result<KillGroup> {
            Ok(KillGroup {
                pidfds: Mutex::new(Vec::new()),
            })
        }

        fn add(&self, child: &Child) -> io::Result<()> {
            let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, child.id() as libc::pid_t, 0) };
            if fd < 0 {
                return Err(os_error(&format!("pidfd_open({})", child.id())));
            }
            let fd = unsafe { OwnedFd::from_raw_fd(fd as RawFd) };
            self.pidfds.lock().unwrap_or_else(PoisonError::into_inner).push(fd);
            Ok(())
        }
    }

    impl Drop for KillGroup {
        fn drop(&mut self) {
            for fd in self.pidfds.get_mut().unwrap_or_else(PoisonError::into_inner).drain(..) {
                unsafe {
                    libc::syscall(
                        libc::SYS_pidfd_send_signal,
                        fd.as_raw_fd(),
                        libc::SIGKILL,
                        std::ptr::null::<libc::siginfo_t>(),
                        0u32,
                    )
                };
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn current_cpu() -> usize {
        unsafe { libc::sched_getcpu() as usize }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod imp {
    use super::CpuSet;
    use std::io;
    use std::process::{Child, Command};
    use std::time::Duration;

    fn unsupported() -> io::Error {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "native loadgen runs on Windows and Linux only",
        )
    }

    pub fn logical_cpus() -> io::Result<CpuSet> {
        Err(unsupported())
    }

    pub fn core_siblings(_cpu: usize) -> io::Result<CpuSet> {
        Err(unsupported())
    }

    pub(super) fn spawn_pinned(_command: Command, _cpus: &CpuSet, _group: &KillGroup) -> io::Result<Child> {
        Err(unsupported())
    }

    pub fn affinity_of(_pid: u32) -> io::Result<CpuSet> {
        Err(unsupported())
    }

    pub fn cpu_time(_pid: u32) -> io::Result<Duration> {
        Err(unsupported())
    }

    pub struct KillGroup;

    impl KillGroup {
        pub fn new() -> io::Result<KillGroup> {
            Err(unsupported())
        }
    }

    #[cfg(test)]
    pub(crate) fn current_cpu() -> usize {
        0
    }
}

/// The database every native run drops and creates. The server and the snapshot connection open it; the dev
/// `gamebackend` database is never named.
pub const NATIVE_DATABASE: &str = "loadgen_native";

/// The database the admin connection opens for the preflight and DROP/CREATE DATABASE.
pub const MAINTENANCE_DATABASE: &str = "postgres";

/// The variable holding the Postgres DSN base (role, password, host, port; no database).
pub const PG_DSN_VAR: &str = "LOADGEN_NATIVE_PG";

pub const DEFAULT_PG_DSN: &str = "postgres://gamebackend:gamebackend@localhost:5432";

pub const SERVER_POOL_MAX_CONNECTIONS: i64 = 100;

/// The server's pgpipe sessions: mirrors of `app::DEFAULT_PIPE_CLIENTS` and
/// `app::DEFAULT_PIPE_TX_CONNECTIONS`.
pub const SERVER_PIPE_CLIENTS: i64 = 4;
pub const SERVER_PIPE_TX_CONNECTIONS: i64 = 4;

/// Free sessions the run needs beyond the server pool: loadgen's own psql calls and other headroom.
pub const SESSION_HEADROOM: i64 = 20;

pub const NATIVE_QUIC_ADDR: &str = "127.0.0.1:19100";

/// The host variables a native child inherits; every other variable comes from its typed list.
pub const INHERITED_ENV: [&str; 3] = ["PATH", "SYSTEMROOT", "TEMP"];

const LIMIT_OFF: &str = "1000000";
const PER_IP_OFF: &str = "100000";

/// The dev profile values of `compose.yaml` + `compose.dev.yaml` the native server gets unchanged.
pub const DEV_PROFILE: [(&str, &str); 16] = [
    ("ACCOUNTS_SIGNING_KEK", "c3dhcm9nLWRldi1hY2NvdW50cy1zaWduaW5nLWtlayE="),
    ("WEBHOOKS_SECRETS_KEK", "c3dhcm9nLWRldi13ZWJob29rcy1zZWNyZXRzLWtlayE="),
    ("LORE_LOGIN_AUDIENCE", "lore-cli"),
    ("LORE_ALLOCATOR", "system"),
    ("APIKEYS_DEV_SEED", "1"),
    ("ACCOUNTS_DEV_SEED", "1"),
    ("ACCOUNTS_OPEN_REGISTRATION", "1"),
    ("ACCOUNTS_COOKIE_SECURE", "0"),
    ("INVENTORY_DEV_GRANT", "1"),
    ("WALLET_DEV_SEED", "1"),
    ("ADMIN_COOKIE_SECURE", "0"),
    ("MAIL_PROVIDER", "log"),
    ("MAIL_FROM", "dev@localhost"),
    ("ERP_PROVIDER", "fake"),
    ("SHIPPING_POINTS_PROVIDER", "fake"),
    ("STORE_RETURN_ORIGINS", "http://127.0.0.1:8080,http://localhost:8080"),
];

/// The load profile: per-IP caps and rate limits raised so the generators' one loopback address is never throttled.
pub const LOAD_PROFILE: [(&str, &str); 12] = [
    ("RATE_LIMIT_RPS", LIMIT_OFF),
    ("RATE_LIMIT_BURST", LIMIT_OFF),
    ("CLIENT_MAX_CONNS_PER_IP", PER_IP_OFF),
    ("PUSH_MAX_CONNECTIONS_PER_IP", PER_IP_OFF),
    ("CLIENT_RATE_LIMIT_RPS", LIMIT_OFF),
    ("CLIENT_RATE_LIMIT_BURST", LIMIT_OFF),
    ("CLIENT_CONN_RATE_LIMIT_RPS", LIMIT_OFF),
    ("CLIENT_CONN_RATE_LIMIT_BURST", LIMIT_OFF),
    ("PUSH_INVOKE_IP_RPS", LIMIT_OFF),
    ("PUSH_INVOKE_IP_BURST", LIMIT_OFF),
    ("PUSH_INBOUND_RPS", LIMIT_OFF),
    ("PUSH_INBOUND_BURST", LIMIT_OFF),
];

/// The `server` keys of `compose.yaml`/`compose.dev.yaml` the native server does not get, each with the reason.
pub const NATIVE_ENV_SKIPPED: &[(&str, &str)] = &[
    ("ACME_CACHE_DIR", "read only under TLS_MODE=acme"),
    ("TLS_CERT_PATH", "TLS_MODE=off"),
    ("TLS_KEY_PATH", "TLS_MODE=off"),
    (
        "CLIENT_TLS_CERT_PATH",
        "the user front serves a certificate of the run CA (EDGE_CA_CERT/EDGE_CA_KEY)",
    ),
    (
        "CLIENT_TLS_KEY_PATH",
        "the user front serves a certificate of the run CA (EDGE_CA_CERT/EDGE_CA_KEY)",
    ),
    ("ACME_DOMAINS", "read only under TLS_MODE=acme"),
    ("ACME_CONTACT", "read only under TLS_MODE=acme"),
    (
        "TRUSTED_PROXY_CIDRS",
        "no proxy: the generators dial the server on loopback",
    ),
    ("ADMIN_DEPLOYMENT_NAME", "a portal label, unset in the dev profile"),
    (
        "WEBHOOKS_OUTBOUND_ALLOWLIST",
        "no webhook targets: the load run creates no subscriptions",
    ),
    ("LORE_AUDIENCE", "Lore integration, unset in the dev profile"),
    ("LORE_RESOURCE_TEMPLATE", "Lore integration, unset in the dev profile"),
    ("LORE_ROOT_DOMAINS", "Lore integration, unset in the dev profile"),
    ("MAIL_SMTP_HOST", "MAIL_PROVIDER=log"),
    ("MAIL_SMTP_PORT", "MAIL_PROVIDER=log"),
    ("MAIL_SMTP_USERNAME", "MAIL_PROVIDER=log"),
    ("MAIL_SMTP_PASSWORD", "MAIL_PROVIDER=log"),
    ("MAIL_SMTP_TLS", "MAIL_PROVIDER=log"),
    ("ERP_ODOO_URL", "ERP_PROVIDER=fake"),
    ("ERP_ODOO_DATABASE", "ERP_PROVIDER=fake"),
    ("ERP_OUTBOUND_ALLOWLIST", "ERP_PROVIDER=fake"),
    ("ERP_SECRETS_KEK", "ERP_PROVIDER=fake: no Odoo secret to store"),
    ("ERP_ANONYMIZE_ON_DELETE", "ERP_PROVIDER=fake"),
    ("STORE_SECRETS_KEK", "the load run registers no payment provider"),
    ("PAYMENTS_SECRETS_KEK", "the load run arms no payment provider"),
    ("STORE_AUTO_REFUND_AFTER", "off in the dev profile"),
    ("STORE_SMALLEST_PAYABLE", "the load run uses no promo code"),
    (
        "SHIPPING_SHOP_BASE_URL",
        "the load run pays no order, so there is none to mail about",
    ),
    ("SHIPPING_SHOP_MAILS_PER_HOUR", "read only with SHIPPING_SHOP_BASE_URL"),
    (
        "SHIPPING_RETURN_DAYS",
        "the load run delivers no order, so none can be returned",
    ),
    ("SHIPPING_CARRIER_PROVIDER", "the load run ships no order"),
    (
        "SHIPPING_FAKE_CARRIER_STEP_SECONDS",
        "read only with SHIPPING_CARRIER_PROVIDER",
    ),
    ("WISHES_SHOP_BASE_URL", "the load run asks for no product alert"),
    ("WISHES_ALERT_READ_SECONDS", "read only with WISHES_SHOP_BASE_URL"),
    ("WISHES_ALERT_DAYS", "the load run asks for no product alert"),
    ("WISHES_ALERT_MAILS", "read only with WISHES_SHOP_BASE_URL"),
    ("WISHES_ALERT_MAILS_PER_HOUR", "read only with WISHES_SHOP_BASE_URL"),
    ("SUBSCRIPTIONS_SHOP_BASE_URL", "the load run starts no subscription"),
    (
        "SUBSCRIPTIONS_MAILS_PER_HOUR",
        "read only with SUBSCRIPTIONS_SHOP_BASE_URL",
    ),
    ("GIFTCARDS_SHOP_BASE_URL", "the load run mails no gift card"),
    ("COMPANIES_SHOP_BASE_URL", "the load run invites nobody to a company"),
    (
        "COMPANIES_INVITATION_MAILS_PER_HOUR",
        "read only with COMPANIES_SHOP_BASE_URL",
    ),
    (
        "COMPANIES_APPROVAL_MAILS_PER_HOUR",
        "read only with COMPANIES_SHOP_BASE_URL",
    ),
];

/// The run-specific values of the native server env.
pub struct ServerEnvInputs<'a> {
    pub database_url: &'a str,
    pub http_port: u16,
    pub ca_cert: &'a Path,
    pub ca_key: &'a Path,
}

/// The native server's whole env besides `INHERITED_ENV`: the dev profile of `compose.yaml` + `compose.dev.yaml`
/// and the load profile, with loopback binds and the run CA. `Fleet::spawn` sets `TOKIO_WORKER_THREADS`.
pub fn server_env(inputs: &ServerEnvInputs) -> Result<Vec<(&'static str, String)>, String> {
    for path in [inputs.ca_cert, inputs.ca_key] {
        if !path.is_absolute() {
            return Err(format!(
                "loadgen run: the server env needs an absolute CA path, got {}",
                path.display()
            ));
        }
    }
    let port = inputs.http_port;
    let mut env: Vec<(&'static str, String)> = vec![
        ("DATABASE_URL", inputs.database_url.to_string()),
        ("PORT", format!("127.0.0.1:{port}")),
        ("CLIENT_EDGE_ADDR", NATIVE_QUIC_ADDR.to_string()),
        ("DATABASE_POOL_MAX_CONNECTIONS", SERVER_POOL_MAX_CONNECTIONS.to_string()),
        ("TLS_MODE", "off".to_string()),
        ("EDGE_CA_CERT", inputs.ca_cert.display().to_string()),
        ("EDGE_CA_KEY", inputs.ca_key.display().to_string()),
        ("ACCOUNTS_OIDC_ISSUER", format!("http://localhost:{port}/accounts/oidc")),
    ];
    env.extend(
        DEV_PROFILE
            .iter()
            .chain(LOAD_PROFILE.iter())
            .map(|(key, value)| (*key, value.to_string())),
    );
    Ok(env)
}

/// Gives `command` exactly `env` plus the `INHERITED_ENV` variables loadgen has.
pub fn set_child_env(command: &mut Command, env: &[(&str, String)]) {
    command.env_clear();
    for key in INHERITED_ENV {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    command.envs(env.iter().map(|(key, value)| (*key, value)));
}

/// The one sslmode of a run, for the server and the run's psql alike: pgpipe has no TLS.
const SSLMODE: &str = "disable";

/// A Postgres connection without a database: the parsed `LOADGEN_NATIVE_PG`. Its DSN must carry the password unless the
/// host trusts the role: psql runs with a cleared env, so neither `PGPASSFILE` nor the Windows `APPDATA` pgpass is seen.
#[derive(Clone, PartialEq, Eq)]
pub struct PgConn {
    pub host: String,
    pub port: u16,
    pub user: String,
    password: Option<String>,
    sslmode: Option<String>,
}

impl fmt::Debug for PgConn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgConn")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("user", &self.user)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .field("sslmode", &self.sslmode)
            .finish()
    }
}

impl PgConn {
    /// Parses `postgres[ql]://user[:password]@host[:port][?sslmode=..]`. A database path is refused: the run opens
    /// only `postgres` and `loadgen_native`. Errors never echo the DSN, which may hold a password.
    pub fn parse(dsn: &str) -> Result<PgConn, String> {
        let bad = |why: &str| format!("loadgen run: {PG_DSN_VAR} {why}");
        let rest = dsn
            .strip_prefix("postgres://")
            .or_else(|| dsn.strip_prefix("postgresql://"))
            .ok_or_else(|| bad("must start with postgres:// or postgresql://"))?;
        let (rest, query) = match rest.split_once('?') {
            Some((rest, query)) => (rest, Some(query)),
            None => (rest, None),
        };
        let mut sslmode = None;
        for pair in query
            .into_iter()
            .flat_map(|query| query.split('&'))
            .filter(|pair| !pair.is_empty())
        {
            match pair.split_once('=') {
                Some(("sslmode", value)) if !value.is_empty() => sslmode = Some(value.to_string()),
                _ => return Err(bad("may carry only the sslmode parameter")),
            }
        }
        let (auth, address) = rest.rsplit_once('@').ok_or_else(|| bad("names no role (user@host)"))?;
        let (address, database) = address.split_once('/').unwrap_or((address, ""));
        if !database.is_empty() {
            return Err(bad(&format!(
                "names a database; give the base only, the run uses {MAINTENANCE_DATABASE} and {NATIVE_DATABASE}"
            )));
        }
        let (host, port) = if let Some(bracketed) = address.strip_prefix('[') {
            let (host, after) = bracketed
                .split_once(']')
                .ok_or_else(|| bad("has an unclosed [ in its host"))?;
            (host, after.strip_prefix(':'))
        } else {
            match address.split_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (address, None),
            }
        };
        if host.is_empty() {
            return Err(bad("names no host"));
        }
        let port = match port {
            Some(port) => port.parse::<u16>().map_err(|_| bad("has a malformed port"))?,
            None => 5432,
        };
        let (user, password) = match auth.split_once(':') {
            Some((user, password)) => (user, Some(password)),
            None => (auth, None),
        };
        let user = percent_decode(user).ok_or_else(|| bad("has a malformed %-escape in its role"))?;
        if user.is_empty() {
            return Err(bad("names no role (user@host)"));
        }
        let password = match password {
            Some(password) => {
                Some(percent_decode(password).ok_or_else(|| bad("has a malformed %-escape in its password"))?)
            }
            None => None,
        };
        Ok(PgConn {
            host: host.to_string(),
            port,
            user,
            password,
            sslmode,
        })
    }

    /// The server's `DATABASE_URL`: this connection on `loadgen_native` with
    /// `sslmode=disable`, the only mode pgpipe connects with; a DSN naming any other sslmode is refused.
    pub fn server_database_url(&self) -> Result<String, String> {
        if let Some(sslmode) = self.sslmode.as_deref().filter(|mode| *mode != SSLMODE) {
            return Err(format!(
                "loadgen run: {PG_DSN_VAR} asks for sslmode={sslmode}, but the tokio-postgres storage trial's pgpipe has no TLS; \
                 use sslmode=disable or leave sslmode out"
            ));
        }
        let mut auth = percent_encode(&self.user);
        if let Some(password) = &self.password {
            auth.push(':');
            auth.push_str(&percent_encode(password));
        }
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        Ok(format!(
            "postgres://{auth}@{host}:{}/{NATIVE_DATABASE}?sslmode={SSLMODE}",
            self.port
        ))
    }
}

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = text.get(index + 1..index + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn percent_encode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (byte as char).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

/// The host `psql`: `explicit` (`--psql`), else `psql` on PATH, else on Windows the newest
/// `C:/Program Files/PostgreSQL/<ver>/bin/psql.exe`.
pub fn find_psql(explicit: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(path) = explicit {
        return if path.is_file() {
            Ok(path.to_path_buf())
        } else {
            Err(format!("loadgen run: --psql {}: no such file", path.display()))
        };
    }
    let name = format!("psql{}", std::env::consts::EXE_SUFFIX);
    let on_path = std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|dir| dir.join(&name))
            .find(|candidate| candidate.is_file())
    });
    if let Some(found) = on_path {
        return Ok(found);
    }
    #[cfg(windows)]
    let installed = newest_installed_psql(Path::new("C:/Program Files/PostgreSQL"));
    #[cfg(not(windows))]
    let installed: Option<PathBuf> = None;
    if let Some(found) = installed {
        return Ok(found);
    }
    Err("loadgen run: no psql found on PATH or in a Postgres install; pass --psql <path>".to_string())
}

/// The `<ver>/bin/psql.exe` under `root` with the highest numeric version (`19` over `9.6`).
#[cfg(any(windows, test))]
fn newest_installed_psql(root: &Path) -> Option<PathBuf> {
    std::fs::read_dir(root)
        .ok()?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let version: Vec<u64> = entry
                .file_name()
                .to_str()?
                .split('.')
                .map(|part| part.parse().ok())
                .collect::<Option<_>>()?;
            let psql = entry.path().join("bin").join("psql.exe");
            psql.is_file().then_some((version, psql))
        })
        .max_by(|left, right| left.0.cmp(&right.0))
        .map(|(_, psql)| psql)
}

/// One host `psql` program on one connection and database. The database is `postgres` or `loadgen_native` by
/// construction; the password reaches psql only as `PGPASSWORD`.
pub struct Psql {
    program: PathBuf,
    conn: PgConn,
    database: &'static str,
}

impl Psql {
    /// The admin connection: the preflight and DROP/CREATE DATABASE.
    pub fn admin(program: &Path, conn: &PgConn) -> Psql {
        Psql {
            program: program.to_path_buf(),
            conn: conn.clone(),
            database: MAINTENANCE_DATABASE,
        }
    }

    /// The connection to the run database: snapshots, wait samples, EXPLAIN.
    pub fn native(program: &Path, conn: &PgConn) -> Psql {
        Psql {
            program: program.to_path_buf(),
            conn: conn.clone(),
            database: NATIVE_DATABASE,
        }
    }

    /// `-X` skips psqlrc and `-w` never prompts, so a call cannot wait on stdin.
    pub fn args(&self, sql: &str) -> Vec<String> {
        let port = self.conn.port.to_string();
        let fixed: [&str; 14] = [
            "-X",
            "-w",
            "-h",
            &self.conn.host,
            "-p",
            &port,
            "-U",
            &self.conn.user,
            "-d",
            self.database,
            "-v",
            "ON_ERROR_STOP=1",
            "-At",
            "-c",
        ];
        let mut args: Vec<String> = fixed.iter().map(|arg| arg.to_string()).collect();
        args.push(sql.to_string());
        args
    }

    /// The psql command for `sql`; `read_only` sets `default_transaction_read_only` for the session. Its env is
    /// `INHERITED_ENV` plus the PG* variables set here, so no host PGHOSTADDR, PGSERVICE, ... can redirect it.
    pub fn command(&self, read_only: bool, sql: &str) -> Command {
        let mut command = Command::new(&self.program);
        command.args(self.args(sql)).stdin(std::process::Stdio::null());
        let mut env = vec![("PGCONNECT_TIMEOUT", "10".to_string())];
        if let Some(password) = &self.conn.password {
            env.push(("PGPASSWORD", password.clone()));
        }
        env.push(("PGSSLMODE", SSLMODE.to_string()));
        if read_only {
            env.push(("PGOPTIONS", "-c default_transaction_read_only=on".to_string()));
        }
        set_child_env(&mut command, &env);
        command
    }

    /// The text psql prints for `sql` (`-At`: unaligned, tuples only).
    pub fn query(&self, sql: &str) -> Result<String, String> {
        self.run(false, sql)
    }

    /// `query` in a session whose transactions are read-only: the server refuses any write in `sql`.
    pub fn query_read_only(&self, sql: &str) -> Result<String, String> {
        self.run(true, sql)
    }

    fn run(&self, read_only: bool, sql: &str) -> Result<String, String> {
        let output = self.command(read_only, sql).output().map_err(|err| {
            format!(
                "loadgen run: start psql {} (pass --psql <path>): {err}",
                self.program.display()
            )
        })?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            Err(format!(
                "loadgen run: psql -d {} exited with {}: {}",
                self.database,
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            ))
        }
    }
}

/// Run before `PREFLIGHT_SQL` and readable by any role: `shared_preload_libraries` is a superuser-only setting, so
/// reading it without superuser or `pg_read_all_settings` fails inside psql with no fix printed.
pub const PRIVILEGE_SQL: &str = "SELECT json_build_object(
    'pg_read_all_settings', pg_has_role(current_user, 'pg_read_all_settings', 'USAGE'),
    'superuser', (SELECT rolsuper FROM pg_roles WHERE rolname = current_user))";

/// Whether the role may read every setting `PREFLIGHT_SQL` reads.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct Privileges {
    pub pg_read_all_settings: bool,
    pub superuser: bool,
}

impl Privileges {
    pub fn parse(text: &str) -> Result<Privileges, String> {
        serde_json::from_str(text.trim())
            .map_err(|err| format!("loadgen run: the Postgres privilege answer is not the expected JSON: {err}"))
    }

    pub fn check(&self, role: &str) -> Result<(), String> {
        if self.pg_read_all_settings || self.superuser {
            return Ok(());
        }
        Err(format!(
            "loadgen run: the Postgres preflight failed:
Role {role} cannot read shared_preload_libraries (no \
             pg_read_all_settings, not superuser). As a superuser run:\n    GRANT pg_read_all_settings TO {role};",
            role = quote_ident(role),
        ))
    }
}

/// One round trip for every server-wide setting the preflight checks or records; `reserved_connections` exists from
/// PostgreSQL 16 on, so it is read missing-ok. Without `pg_read_all_stats` (or superuser) other roles' rows of
/// `pg_stat_activity` hide `backend_type`, so `other_sessions` undercounts; the check refuses that.
pub const PREFLIGHT_SQL: &str = "SELECT json_build_object(
    'max_connections', current_setting('max_connections')::bigint,
    'superuser_reserved_connections', current_setting('superuser_reserved_connections')::bigint,
    'reserved_connections', coalesce(current_setting('reserved_connections', true), '0')::bigint,
    'other_sessions', (SELECT count(*) FROM pg_stat_activity WHERE backend_type = 'client backend' AND pid <> pg_backend_pid()),
    'shared_preload_libraries', current_setting('shared_preload_libraries'),
    'pg_stat_statements_track', current_setting('pg_stat_statements.track', true),
    'track_io_timing', current_setting('track_io_timing'),
    'server_version', current_setting('server_version'),
    'pg_read_all_stats', pg_has_role('pg_read_all_stats', 'USAGE'),
    'superuser', (SELECT rolsuper FROM pg_roles WHERE rolname = current_user))";

/// What the preflight read from the server; `track_io_timing` and `server_version` are recorded, not required.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct PgSettings {
    pub max_connections: i64,
    pub superuser_reserved_connections: i64,
    pub reserved_connections: i64,
    pub other_sessions: i64,
    pub shared_preload_libraries: String,
    pub pg_stat_statements_track: Option<String>,
    pub track_io_timing: String,
    pub server_version: String,
    pub pg_read_all_stats: bool,
    pub superuser: bool,
}

impl PgSettings {
    pub fn parse(text: &str) -> Result<PgSettings, String> {
        serde_json::from_str(text.trim())
            .map_err(|err| format!("loadgen run: the Postgres preflight answer is not the expected JSON: {err}"))
    }

    /// Sessions left for this run: ordinary-role slots minus every other live client session.
    pub fn free_sessions(&self) -> i64 {
        self.max_connections - self.superuser_reserved_connections - self.reserved_connections - self.other_sessions
    }

    /// Every unmet condition of the run for `role`, each with the SQL that fixes it; loadgen never changes server config.
    pub fn check(&self, role: &str) -> Result<(), String> {
        let mut problems = Vec::new();
        if !self.pg_read_all_stats && !self.superuser {
            problems.push(format!(
                "Role {role} cannot see other roles' sessions in pg_stat_activity (no pg_read_all_stats, not superuser), so \
                 the free-session count above is too high. As a superuser run:\n    GRANT pg_read_all_stats TO {role};",
                role = quote_ident(role),
            ));
        }
        let pipe = SERVER_PIPE_CLIENTS + SERVER_PIPE_TX_CONNECTIONS;
        let needed = SERVER_POOL_MAX_CONNECTIONS + pipe + SESSION_HEADROOM;
        let free = self.free_sessions();
        if free < needed {
            problems.push(format!(
                "Postgres has {free} free sessions (max_connections {} - superuser_reserved_connections {} - \
                 reserved_connections {} - {} other sessions), below the {needed} the run needs (server pool \
                 {SERVER_POOL_MAX_CONNECTIONS} + pgpipe {pipe} + {SESSION_HEADROOM}). Stop the other sessions, or as a superuser run:\n    \
                 ALTER SYSTEM SET max_connections = {};\nthen restart Postgres.",
                self.max_connections,
                self.superuser_reserved_connections,
                self.reserved_connections,
                self.other_sessions,
                self.max_connections + needed - free,
            ));
        }
        let libraries: Vec<&str> = self
            .shared_preload_libraries
            .split(',')
            .map(|library| library.trim().trim_matches('"').trim())
            .filter(|library| !library.is_empty())
            .collect();
        if !libraries.contains(&"pg_stat_statements") {
            let mut wanted = libraries.clone();
            wanted.push("pg_stat_statements");
            problems.push(format!(
                "pg_stat_statements is not in shared_preload_libraries. As a superuser run:\n    \
                 ALTER SYSTEM SET shared_preload_libraries = '{}';\nthen restart Postgres.",
                wanted.join(","),
            ));
        }
        if self.pg_stat_statements_track.as_deref() != Some("all") {
            problems.push(format!(
                "pg_stat_statements.track is {}, not all. As a superuser run:\n    \
                 ALTER SYSTEM SET pg_stat_statements.track = 'all';\n    SELECT pg_reload_conf();",
                self.pg_stat_statements_track.as_deref().unwrap_or("unset"),
            ));
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "loadgen run: the Postgres preflight failed:\n{}",
                problems.join("\n")
            ))
        }
    }
}

/// Run in `loadgen_native` after CREATE: the extension came from `template1` and the role may reset it.
pub const DATABASE_CHECK_SQL: &str = "SELECT json_build_object(
    'extension', EXISTS (SELECT 1 FROM pg_extension WHERE extname = 'pg_stat_statements'),
    'reset', coalesce((SELECT bool_and(has_function_privilege(oid, 'EXECUTE')) FROM pg_proc WHERE proname = 'pg_stat_statements_reset'), false))";

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct DatabaseCheck {
    pub extension: bool,
    pub reset: bool,
}

impl DatabaseCheck {
    pub fn parse(text: &str) -> Result<DatabaseCheck, String> {
        serde_json::from_str(text.trim())
            .map_err(|err| format!("loadgen run: the {NATIVE_DATABASE} check answer is not the expected JSON: {err}"))
    }

    pub fn check(&self, role: &str) -> Result<(), String> {
        let missing = match (self.extension, self.reset) {
            (true, true) => return Ok(()),
            (false, _) => "has no pg_stat_statements extension",
            (true, false) => "does not let the role execute pg_stat_statements_reset()",
        };
        let role = quote_ident(role);
        Err(format!(
            "loadgen run: {NATIVE_DATABASE} {missing}. One-time setup, as a superuser connected to template1:\n    \
             CREATE EXTENSION IF NOT EXISTS pg_stat_statements;\n    \
             GRANT EXECUTE ON FUNCTION pg_stat_statements_reset TO {role};\n    \
             GRANT pg_read_all_stats TO {role};\n    \
             GRANT pg_read_all_settings TO {role};"
        ))
    }
}

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

pub fn drop_database_sql() -> String {
    format!("DROP DATABASE IF EXISTS {NATIVE_DATABASE} WITH (FORCE)")
}

pub fn create_database_sql() -> String {
    format!("CREATE DATABASE {NATIVE_DATABASE} TEMPLATE template1")
}

/// The privilege check, the preflight, then a fresh `loadgen_native` and its extension check; fails closed before anything starts.
/// DROP and CREATE DATABASE are separate calls: psql runs a multi-statement `-c` as one transaction, and neither may run in one.
pub fn prepare_database(program: &Path, conn: &PgConn) -> Result<PgSettings, String> {
    let admin = Psql::admin(program, conn);
    Privileges::parse(&admin.query(PRIVILEGE_SQL)?)?.check(&conn.user)?;
    let settings = PgSettings::parse(&admin.query(PREFLIGHT_SQL)?)?;
    settings.check(&conn.user)?;
    admin.query(&drop_database_sql())?;
    admin.query(&create_database_sql())?;
    let native = Psql::native(program, conn);
    DatabaseCheck::parse(&native.query(DATABASE_CHECK_SQL)?)?.check(&conn.user)?;
    Ok(settings)
}

/// A fleet child's kind, as `process-stats.jsonl` names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Server,
    Generator,
    /// The smoke generator: waited on before the drive, so never a drive generator.
    Smoke,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Server => "server",
            Role::Generator => "generator",
            Role::Smoke => "smoke",
        }
    }
}

/// The state of a generator whose exit the fleet never read (its wait failed).
pub const NOT_OBSERVED: &str = "not observed";

/// The `loadgen drive` flags every generator and the smoke run share.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DriveTarget {
    pub http_port: u16,
    pub ca: PathBuf,
    pub fronts: String,
    pub api_key: String,
}

/// One generator's share of the load.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GeneratorLoad {
    pub users: u64,
    pub ramp_per_sec: u64,
    pub duration_secs: u64,
    pub party_hold_secs: u64,
}

fn drive_args(target: &DriveTarget) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec![
        "drive".into(),
        "--http-base".into(),
        format!("http://127.0.0.1:{}", target.http_port).into(),
    ];
    args.extend([
        "--quic-addr".into(),
        NATIVE_QUIC_ADDR.into(),
        "--ca".into(),
        target.ca.clone().into_os_string(),
    ]);
    args.extend([
        "--fronts".into(),
        target.fronts.clone().into(),
        "--api-key".into(),
        target.api_key.clone().into(),
    ]);
    args
}

/// A `loadgen drive` generator writing into `out_dir`; its env is only `INHERITED_ENV` (the fleet adds the worker count).
pub fn generator_command(program: &Path, target: &DriveTarget, load: GeneratorLoad, out_dir: &Path) -> Command {
    let mut command = Command::new(program);
    command.args(drive_args(target));
    for (flag, value) in [
        ("--users", load.users),
        ("--ramp-per-sec", load.ramp_per_sec),
        ("--duration-secs", load.duration_secs),
        ("--party-hold-secs", load.party_hold_secs),
    ] {
        command.args([flag, &value.to_string()]);
    }
    command.arg("--out-dir").arg(out_dir).stdin(Stdio::null());
    set_child_env(&mut command, &[]);
    command
}

/// The smoke generator: the drive flags plus `--smoke`, with no party hold (`drive` refuses `--smoke` with one).
pub fn smoke_command(program: &Path, target: &DriveTarget, out_dir: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .args(drive_args(target))
        .arg("--smoke")
        .arg("--out-dir")
        .arg(out_dir)
        .stdin(Stdio::null());
    set_child_env(&mut command, &[("LOADGEN_PARTY_HOLD_SECS", "0".to_string())]);
    command
}

/// The cadence of `Fleet::drive`: generators get `duration` plus `drain_grace` before they are killed.
#[derive(Clone, Copy, Debug)]
pub struct DriveTiming {
    pub duration: Duration,
    pub drain_grace: Duration,
    pub sample_every: Duration,
}

/// What a drive saw: every generator's exit, and the server's exit status when the server exited during the drive.
#[derive(Debug)]
pub struct DriveOutcome {
    pub generators: Vec<GenExit>,
    pub server_exit: Option<ExitStatus>,
}

/// A spawned child: its pid and the `TOKIO_WORKER_THREADS` it got.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spawned {
    pub pid: u32,
    pub worker_threads: usize,
}

struct Member {
    role: Role,
    name: String,
    child: Child,
    status: Option<ExitStatus>,
    killed: bool,
    last_cpu: Option<(Instant, Duration)>,
}

/// Every child of one native run, in one kill group, so each one is gone when the fleet drops or loadgen dies.
/// The fleet is not `Send`: it spawns on the thread that created it, because a Linux child's `PDEATHSIG` fires when
/// the spawning thread exits; create it on the thread that runs the whole run, never in `spawn_blocking`. Other
/// spawns (psql, git) never run beside a pinned spawn because the run makes every call from that one thread.
pub struct Fleet {
    group: KillGroup,
    members: Vec<Member>,
    _one_thread: PhantomData<*const ()>,
}

impl Fleet {
    pub fn new() -> Result<Fleet, String> {
        let group = KillGroup::new().map_err(|err| format!("loadgen run: kill group: {err}"))?;
        Ok(Fleet {
            group,
            members: Vec::new(),
            _one_thread: PhantomData,
        })
    }

    /// Spawns `command` pinned to `cpus` with `TOKIO_WORKER_THREADS` set to the set's size: on Windows the pinned
    /// mask does not size a runtime. The fleet is the one place that sets it.
    pub fn spawn(&mut self, role: Role, name: &str, mut command: Command, cpus: &CpuSet) -> Result<Spawned, String> {
        let worker_threads = cpus.len();
        command.env("TOKIO_WORKER_THREADS", worker_threads.to_string());
        let program = command.get_program().to_string_lossy().into_owned();
        let child = spawn_pinned(command, cpus, &self.group).map_err(|err| {
            format!(
                "loadgen run: spawn {} {name} ({program}) on cpus {cpus}: {err}",
                role.as_str()
            )
        })?;
        let pid = child.id();
        self.members.push(Member {
            role,
            name: name.to_string(),
            child,
            status: None,
            killed: false,
            last_cpu: None,
        });
        Ok(Spawned { pid, worker_threads })
    }

    /// The server's exit status once it has exited; `None` while it runs.
    pub fn server_exit(&mut self) -> Result<Option<ExitStatus>, String> {
        let server = self
            .members
            .iter_mut()
            .find(|member| member.role == Role::Server)
            .ok_or_else(|| "loadgen run: the fleet has no server".to_string())?;
        reap(server)
    }

    /// Waits for the child spawned as `pid` (the smoke run) to exit and keeps its status.
    pub fn wait(&mut self, pid: u32) -> Result<ExitStatus, String> {
        let member = self
            .members
            .iter_mut()
            .find(|member| member.child.id() == pid)
            .ok_or_else(|| format!("loadgen run: the fleet has no child with pid {pid}"))?;
        if let Some(status) = member.status {
            return Ok(status);
        }
        let status = member
            .child
            .wait()
            .map_err(|err| format!("loadgen run: wait for {} {}: {err}", member.role.as_str(), member.name))?;
        member.status = Some(status);
        Ok(status)
    }

    /// Samples CPU and calls `tick` (with the time since the drive started) every `sample_every` until every
    /// generator has exited. Generators still running `duration + drain_grace` after the start are killed and
    /// recorded `killed`, whatever exit code the OS then reports (1 from `TerminateProcess` on Windows, a signal on
    /// Unix). The server is reaped every pass after the generators, so a server that exits in the pass that sees the
    /// last generator end is still returned: the generators still running are killed and the drive returns its exit
    /// status so the caller can abort the run. A fleet without a server is an error before the first pass.
    pub fn drive(
        &mut self,
        timing: DriveTiming,
        stats: &mut dyn Write,
        tick: impl FnMut(Duration),
    ) -> Result<DriveOutcome, String> {
        let deadline = Instant::now() + timing.duration + timing.drain_grace;
        self.drive_until(timing, stats, tick, |now, _| now >= deadline)
    }

    /// `drive` with the kill decision injected: `past_grace(now, running)` is asked once per pass while
    /// generators run, and `true` kills them.
    fn drive_until(
        &mut self,
        timing: DriveTiming,
        stats: &mut dyn Write,
        mut tick: impl FnMut(Duration),
        mut past_grace: impl FnMut(Instant, usize) -> bool,
    ) -> Result<DriveOutcome, String> {
        if !self.members.iter().any(|member| member.role == Role::Server) {
            return Err("loadgen run: the fleet has no server to drive against".to_string());
        }
        let start = Instant::now();
        loop {
            let tick_start = Instant::now();
            self.sample_cpu(start, stats);
            tick(start.elapsed());
            let mut running = 0;
            for member in self.members.iter_mut().filter(|member| member.role == Role::Generator) {
                match reap(member) {
                    Ok(None) => running += 1,
                    Ok(Some(_)) => {}
                    // Unknown counts as running: the kill below still reaches it.
                    Err(err) => {
                        eprintln!("{err}");
                        running += 1;
                    }
                }
            }
            // Read after the generators: a server that died while the last generator ended is not missed.
            let server_exit = match self.server_exit() {
                Ok(status) => status,
                Err(err) => {
                    eprintln!("{err}");
                    None
                }
            };
            if let Some(status) = server_exit {
                eprintln!(
                    "loadgen run: the server exited ({status}) during the drive; killing {running} running generators"
                );
                self.kill_generators();
                return Ok(DriveOutcome {
                    generators: self.generator_exits(),
                    server_exit: Some(status),
                });
            }
            if running == 0 {
                break;
            }
            if past_grace(Instant::now(), running) {
                eprintln!(
                    "loadgen run: {running} generators still run {}s past --duration-secs; killing them",
                    timing.drain_grace.as_secs()
                );
                self.kill_generators();
                break;
            }
            std::thread::sleep(timing.sample_every.saturating_sub(tick_start.elapsed()));
        }
        Ok(DriveOutcome {
            generators: self.generator_exits(),
            server_exit: None,
        })
    }

    fn kill_generators(&mut self) {
        for member in self
            .members
            .iter_mut()
            .filter(|member| member.role == Role::Generator && member.status.is_none())
        {
            kill(member);
        }
    }

    fn generator_exits(&self) -> Vec<GenExit> {
        self.members
            .iter()
            .filter(|member| member.role == Role::Generator)
            .map(|member| {
                let (state, exit_code) = match (member.killed, member.status) {
                    (true, _) => ("killed", None),
                    (false, Some(status)) => ("exited", status.code().map(i64::from)),
                    (false, None) => (NOT_OBSERVED, None),
                };
                GenExit {
                    name: member.name.clone(),
                    state: state.to_string(),
                    exit_code,
                }
            })
            .collect()
    }

    /// One `{t_ms, role, pid, cpu_pct}` row per running member, `cpu_pct` in percent of one CPU since its previous
    /// reading; a member's first reading only sets its baseline.
    fn sample_cpu(&mut self, start: Instant, stats: &mut dyn Write) {
        let t_ms = start.elapsed().as_millis() as u64;
        for member in self.members.iter_mut().filter(|member| member.status.is_none()) {
            let pid = member.child.id();
            let now = Instant::now();
            let used = match cpu_time(pid) {
                Ok(used) => used,
                Err(err) => {
                    eprintln!("loadgen run: cpu time of {} {pid}: {err}", member.role.as_str());
                    continue;
                }
            };
            let previous = member.last_cpu.replace((now, used));
            let Some((at, before)) = previous else {
                continue;
            };
            let wall = now.duration_since(at).as_secs_f64();
            if wall <= 0.0 {
                continue;
            }
            let cpu_pct = used.saturating_sub(before).as_secs_f64() / wall * 100.0;
            let row = serde_json::json!({"t_ms": t_ms, "role": member.role.as_str(), "pid": pid, "cpu_pct": cpu_pct});
            if let Err(err) = writeln!(stats, "{row}") {
                eprintln!("loadgen run: write process-stats.jsonl: {err}");
            }
        }
    }
}

fn reap(member: &mut Member) -> Result<Option<ExitStatus>, String> {
    if member.status.is_none() {
        member.status = member
            .child
            .try_wait()
            .map_err(|err| format!("loadgen run: wait for {} {}: {err}", member.role.as_str(), member.name))?;
    }
    Ok(member.status)
}

/// Kills `member` unless it has already exited; a child that exits between this `try_wait` and the kill is still
/// recorded killed.
fn kill(member: &mut Member) {
    if let Ok(Some(status)) = member.child.try_wait() {
        member.status = Some(status);
        return;
    }
    member.killed = true;
    if let Err(err) = member.child.kill() {
        eprintln!("loadgen run: kill {} {}: {err}", member.role.as_str(), member.name);
    }
    match member.child.wait() {
        Ok(status) => member.status = Some(status),
        Err(err) => eprintln!("loadgen run: wait for {} {}: {err}", member.role.as_str(), member.name),
    }
}

impl Drop for Fleet {
    fn drop(&mut self) {
        for member in self.members.iter_mut().filter(|member| member.status.is_none()) {
            let _ = member.child.kill();
            let _ = member.child.wait();
        }
    }
}

#[cfg(test)]
#[path = "native_tests.rs"]
mod tests;
