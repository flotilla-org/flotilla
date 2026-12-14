//! Process activity in the vessel, as facts: which process trees exist and
//! how much CPU each has used, sampled on a fixed period, read with
//! `GET /activity`. What counts as idle is the client's to decide; the agent
//! holds no threshold.
//!
//! A tree is rooted at a process whose parent is the vessel's init (PID 1),
//! one of the agent's own ancestors, the agent itself, or outside the vessel's
//! PID namespace (parent 0, as `docker exec` leaves it). So each process the
//! agent starts is a tree, and so is everything detached with `nohup` or by a
//! script, whose orphans the kernel hands to init. Kernel threads and the
//! processes the roots hang from are in no tree. Only Linux is observed.
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// How often the agent samples, unless [`crate::Agent::with_activity_period`]
/// says otherwise.
pub const ACTIVITY_PERIOD: Duration = Duration::from_secs(10);

/// The reply to `GET /activity`: the latest sample.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Activity {
    /// Whether this agent observed the vessel's processes. Only Linux does,
    /// and only while `/proc` shows the agent itself; otherwise nothing was
    /// looked at, so `trees` is empty and says nothing about what runs.
    pub observed: bool,
    /// When the latest sample was taken, in Unix milliseconds. Absent before
    /// the first.
    #[serde(default)]
    pub sampled_at_ms: Option<u64>,
    /// The window the `window_cpu_ms` figures cover: from the sample before
    /// to the latest. Absent until there are two samples.
    #[serde(default)]
    pub window_ms: Option<u64>,
    /// Every tree in the latest sample, by root PID.
    #[serde(default)]
    pub trees: Vec<ProcessTree>,
}
/// One process tree in a sample.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProcessTree {
    /// The root's PID. With `started_at_ms` it names the tree, since a PID
    /// can be reused.
    pub pid: u32,
    /// When the root started, in Unix milliseconds (to the second the kernel
    /// gives the boot time).
    pub started_at_ms: u64,
    /// The root's command line; its name in brackets when the kernel gives no
    /// command line (an exited root not yet reaped).
    pub argv: Vec<String>,
    /// The ID of the agent process this root is, if the agent started it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
    /// The name of the service this root is, if it is one of the agent's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    /// Processes in the tree, the root included.
    pub processes: u32,
    /// CPU time, user and system, used by the tree's processes and by the
    /// exited descendants they waited for, in milliseconds. It drops when a
    /// process leaves the tree.
    pub cpu_ms: u64,
    /// CPU time the tree used within the window. Absent where the tree's CPU
    /// at the window's start is unknown: in the agent's first sample, and for
    /// a tree that became one during the window but started before it (a
    /// process whose parent exited). A tree that started within the window
    /// used all its CPU within it. When a process leaves the tree (it is
    /// reparented, or exits without anyone in the tree waiting for it), the
    /// CPU it used goes with it, so the figure can understate the window.
    #[serde(default)]
    pub window_cpu_ms: Option<u64>,
    /// The latest sample at which the tree had used CPU in its window, in
    /// Unix milliseconds. Absent if it has used none since the agent began
    /// watching it, which may be only a sample ago (the agent restarted, or
    /// the tree split off another): absent means unknown, not idle.
    #[serde(default)]
    pub last_active_at_ms: Option<u64>,
}

/// Whether this build observes processes: what [`Activity::observed`] says.
#[cfg(unix)]
pub(crate) const OBSERVED: bool = cfg!(target_os = "linux");
/// What `GET /activity` says before the first sample.
#[cfg(unix)]
pub(crate) fn unsampled() -> Activity {
    Activity { observed: OBSERVED, ..Activity::default() }
}

#[cfg(target_os = "linux")]
pub(crate) use linux::Sampler;
#[cfg(all(unix, not(target_os = "linux")))]
pub(crate) use other::Sampler;

#[cfg(all(unix, not(target_os = "linux")))]
mod other {
    use super::Activity;
    /// Processes are not observed here: the report says so.
    pub(crate) struct Sampler;
    impl Sampler {
        pub(crate) fn new() -> Self {
            Self
        }
        pub(crate) fn sample(&mut self) -> Activity {
            super::unsampled()
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::{Activity, ProcessTree};
    use std::{
        collections::{HashMap, HashSet},
        time::{SystemTime, UNIX_EPOCH},
    };

    /// The kernel's flag for a kernel thread, in `/proc/<pid>/stat`.
    const PF_KTHREAD: u64 = 0x0020_0000;

    struct Proc {
        parent: u32,
        /// Clock ticks after boot.
        started: u64,
        /// Clock ticks: user and system, the process's own and its waited-for children's.
        cpu: u64,
        name: String,
    }
    /// What the sampler remembers of a tree between samples.
    struct Seen {
        cpu: u64,
        last_active: Option<u64>,
    }

    /// Reads `/proc` once per call and compares with the call before.
    pub(crate) struct Sampler {
        ticks: u64,
        /// Boot time in Unix milliseconds, read once so start times stay put.
        boot_ms: Option<u64>,
        /// Ticks after boot and Unix milliseconds of the previous sample.
        previous: Option<(u64, u64)>,
        seen: HashMap<(u32, u64), Seen>,
    }
    impl Sampler {
        pub(crate) fn new() -> Self {
            Self { ticks: rustix::param::clock_ticks_per_second().max(1), boot_ms: None, previous: None, seen: HashMap::new() }
        }
        fn ms(&self, ticks: u64) -> u64 {
            ticks.saturating_mul(1000) / self.ticks
        }
        pub(crate) fn sample(&mut self) -> Activity {
            let now_ms = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
            let now_ticks = uptime_ticks(self.ticks);
            // Without `/proc/stat`, the boot time is now less the time since boot.
            let since_boot = self.ms(now_ticks);
            let boot_ms = *self.boot_ms.get_or_insert_with(|| boot_time_ms().unwrap_or_else(|| now_ms.saturating_sub(since_boot)));
            let procs = processes();
            // An unreadable `/proc`, or one that hides the agent itself, is no
            // sight of the vessel: say so, rather than report nothing running.
            if !procs.contains_key(&std::process::id()) {
                tracing::warn!("process activity unobserved: /proc does not show this agent");
                return Activity { observed: false, sampled_at_ms: Some(now_ms), ..Activity::default() };
            }
            let base = base(&procs);
            // Each process's root, walking up until the parent is a base process.
            let mut roots: HashMap<u32, u32> = HashMap::new();
            let mut trees: HashMap<u32, (u64, u32)> = HashMap::new();
            for &pid in procs.keys() {
                if base.contains(&pid) {
                    continue;
                }
                let mut path = Vec::new();
                let mut at = pid;
                let root = loop {
                    if let Some(&root) = roots.get(&at) {
                        break Some(root);
                    }
                    path.push(at);
                    let Some(parent) = procs.get(&at).map(|p| p.parent) else { break None };
                    if parent == 0 || base.contains(&parent) {
                        break Some(at);
                    }
                    // A parent gone between reads, or a loop from PID reuse: no tree.
                    if !procs.contains_key(&parent) || path.len() > procs.len() {
                        break None;
                    }
                    at = parent;
                };
                let Some(root) = root else { continue };
                for member in path {
                    roots.insert(member, root);
                }
                let tree = trees.entry(root).or_default();
                tree.0 = tree.0.saturating_add(procs[&pid].cpu);
                tree.1 += 1;
            }
            let mut seen = HashMap::new();
            let mut report: Vec<ProcessTree> = trees
                .into_iter()
                .map(|(pid, (cpu, processes))| {
                    let root = &procs[&pid];
                    let key = (pid, root.started);
                    let window = match (self.seen.get(&key), self.previous) {
                        (Some(before), _) => Some(cpu.saturating_sub(before.cpu)),
                        (None, Some((ticks, _))) if root.started >= ticks => Some(cpu),
                        (None, _) => None,
                    };
                    let earlier = self.seen.get(&key).and_then(|s| s.last_active);
                    let last_active = if window.is_some_and(|w| w > 0) { Some(now_ms) } else { earlier };
                    seen.insert(key, Seen { cpu, last_active });
                    ProcessTree {
                        pid,
                        started_at_ms: boot_ms + self.ms(root.started),
                        argv: argv(pid).unwrap_or_else(|| vec![format!("[{}]", root.name)]),
                        process: None,
                        service: None,
                        processes,
                        cpu_ms: self.ms(cpu),
                        window_cpu_ms: window.map(|w| self.ms(w)),
                        last_active_at_ms: last_active,
                    }
                })
                .collect();
            report.sort_by_key(|tree| tree.pid);
            let window_ms = self.previous.map(|(_, at)| now_ms.saturating_sub(at));
            self.previous = Some((now_ticks, now_ms));
            self.seen = seen;
            Activity { observed: super::OBSERVED, sampled_at_ms: Some(now_ms), window_ms, trees: report }
        }
    }

    /// The processes roots hang from: init, and this agent with its ancestors.
    fn base(procs: &HashMap<u32, Proc>) -> HashSet<u32> {
        let mut base = HashSet::from([1]);
        let mut at = std::process::id();
        while at != 0 && base.insert(at) {
            at = procs.get(&at).map_or(0, |p| p.parent);
        }
        base
    }
    fn processes() -> HashMap<u32, Proc> {
        let Ok(entries) = std::fs::read_dir("/proc") else { return HashMap::new() };
        entries
            .filter_map(|entry| {
                let pid: u32 = entry.ok()?.file_name().to_str()?.parse().ok()?;
                // A process can exit between listing and reading.
                Some((pid, stat(pid)?))
            })
            .collect()
    }
    fn stat(pid: u32) -> Option<Proc> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // The name may hold spaces and parentheses; it ends at the last ')'.
        let (head, rest) = stat.rsplit_once(')')?;
        let name = head.split_once('(')?.1.to_owned();
        // Fields from the third, the state: see proc_pid_stat(5).
        let fields: Vec<&str> = rest.split_whitespace().collect();
        let field = |n: usize| -> Option<u64> { fields.get(n - 3)?.parse().ok() };
        if field(9)? & PF_KTHREAD != 0 {
            return None;
        }
        let cpu = [field(14)?, field(15)?, field(16)?, field(17)?].into_iter().fold(0u64, u64::saturating_add);
        Some(Proc { parent: u32::try_from(field(4)?).ok()?, started: field(22)?, cpu, name })
    }
    fn argv(pid: u32) -> Option<Vec<String>> {
        let bytes = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
        let argv: Vec<String> =
            bytes.strip_suffix(b"\0").unwrap_or(&bytes).split(|&b| b == 0).map(|a| String::from_utf8_lossy(a).into_owned()).collect();
        (!bytes.is_empty()).then_some(argv)
    }
    fn boot_time_ms() -> Option<u64> {
        let stat = std::fs::read_to_string("/proc/stat").ok()?;
        let seconds: u64 = stat.lines().find_map(|line| line.strip_prefix("btime "))?.trim().parse().ok()?;
        Some(seconds * 1000)
    }
    /// Clock ticks since boot, on the clock process start times count in:
    /// boot time, suspend included, as `starttime` is on current kernels.
    fn uptime_ticks(ticks: u64) -> u64 {
        let now = rustix::time::clock_gettime(rustix::time::ClockId::Boottime);
        (now.tv_sec as u64).saturating_mul(ticks) + now.tv_nsec as u64 * ticks / 1_000_000_000
    }
}
