//! Process primitives for the native `loadgen run`: CPU lists, SMT siblings, spawning a child pinned to a CPU
//! set inside a kill group, and reading a process's affinity and CPU time back from the OS.

use std::collections::BTreeSet;
use std::fmt;
use std::io;
use std::process::{Child, Command};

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
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "spawn_pinned: empty cpu set"));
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

/// The logical CPUs loadgen may run on; an empty set (Windows: loadgen spans processor groups) is an error.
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
        GetLogicalProcessorInformationEx, RelationProcessorCore, GROUP_AFFINITY, SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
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

    /// The logical CPUs of loadgen's processor group (empty when loadgen spans groups).
    pub fn logical_cpus() -> io::Result<CpuSet> {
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
        Err(io::Error::new(io::ErrorKind::NotFound, format!("{call}: no core in processor group 0 holds cpu {cpu}")))
    }

    /// Creates the child suspended, adds it to `group`, sets its mask, then resumes its only thread, so it runs
    /// no instruction outside `cpus` or outside the job. Replaces any creation flags set on `command`.
    pub(super) fn spawn_pinned(mut command: Command, cpus: &CpuSet, group: &KillGroup) -> io::Result<Child> {
        let mask = mask_of(cpus)?;
        command.creation_flags(CREATE_SUSPENDED);
        let mut child = command.spawn().map_err(|err| named(&format!("spawn {:?}", command.get_program()), err))?;
        let pid = child.id();
        let started = group.add(&child).and_then(|()| pin(&child, mask, cpus)).and_then(|()| resume(pid));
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
            return Err(io::Error::other(format!("pid {pid}: {} threads in the snapshot, 1 expected", threads.len())));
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
        let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
        let ok = unsafe {
            GetProcessTimes(process.as_raw_handle() as HANDLE, &mut created, &mut exited, &mut kernel, &mut user)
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
        Ok((0..MAX_CPUS).filter(|&cpu| unsafe { libc::CPU_ISSET(cpu, &set) }).collect())
    }

    /// The logical CPUs sharing `cpu`'s physical core, `cpu` included.
    pub fn core_siblings(cpu: usize) -> io::Result<CpuSet> {
        read_list(&format!("/sys/devices/system/cpu/cpu{cpu}/topology/thread_siblings_list"))
    }

    fn cpu_set_of(cpus: &CpuSet) -> io::Result<libc::cpu_set_t> {
        let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
        for cpu in cpus.iter() {
            if cpu >= MAX_CPUS {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("cpu {cpu} is past {}", MAX_CPUS - 1)));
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
        let mut child = command
            .spawn()
            .map_err(|err| named(&format!("spawn {program:?} (sched_setaffinity, prctl in pre_exec)"), err))?;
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
            let Some(tid) = entry.file_name().to_str().and_then(|name| name.parse::<libc::pid_t>().ok()) else {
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
            let cpus: CpuSet = (0..MAX_CPUS).filter(|&cpu| unsafe { libc::CPU_ISSET(cpu, &set) }).collect();
            match &shared {
                None => shared = Some(cpus),
                Some(first) if *first != cpus => {
                    return Err(io::Error::other(format!("pid {pid}: thread {tid} affinity {cpus}, another thread {first}")));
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
            Ok(KillGroup { pidfds: Mutex::new(Vec::new()) })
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
        io::Error::new(io::ErrorKind::Unsupported, "native loadgen runs on Windows and Linux only")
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

#[cfg(test)]
#[path = "native_tests.rs"]
mod tests;
