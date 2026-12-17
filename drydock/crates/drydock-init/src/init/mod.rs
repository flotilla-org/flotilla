mod copy;
mod network;

use drydock_init::{AGENT_PATH, AGENT_SOCKET, Config};
use rustix::{
    mount::{MountFlags, UnmountFlags, mount, mount_bind, mount_move, unmount},
    process::{Resource, Rlimit, pivot_root, setrlimit},
    system::{RebootCommand, reboot, sethostname},
};
use std::{
    ffi::CStr,
    fs,
    io::{self, Write},
    os::unix::{fs::DirBuilderExt, process::CommandExt},
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

/// The base mounted again as the overlay's lower layer, the writable drive,
/// the overlay being assembled, and the data drive: directories the base
/// image carries (see [`drydock_init::MOUNT_DIRECTORIES`]).
const LOWER: &str = "/opt/drydock/mnt/lower";
const UPPER: &str = "/opt/drydock/mnt/upper";
const ROOT: &str = "/opt/drydock/mnt/root";
const DATA: &str = "/opt/drydock/mnt/data";
/// How long processes have to end after SIGTERM at shutdown.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);
/// The agent's restart delay doubles from the first to the last; a run of
/// at least `STEADY` resets it.
const RESTART_FIRST: Duration = Duration::from_millis(250);
const RESTART_LAST: Duration = Duration::from_secs(4);
const STEADY: Duration = Duration::from_secs(30);

fn log(message: std::fmt::Arguments) {
    let _ = writeln!(io::stderr(), "drydock-init: {message}");
}
macro_rules! log {
    ($($arg:tt)*) => { log(format_args!($($arg)*)) };
}

pub fn main() {
    if std::process::id() != 1 {
        log!("runs only as PID 1, booted with init=");
        std::process::exit(2);
    }
    // Ctrl-alt-del (Firecracker's SendCtrlAltDel) becomes a SIGINT to init
    // rather than the kernel's immediate, unsynced restart.
    if let Err(error) = reboot(RebootCommand::CadOff) {
        log!("ctrl-alt-del stays a hard reset: {error}");
    }
    // Every signal is taken synchronously by sigtimedwait below. An
    // unhandled signal to PID 1 would be dropped by the kernel anyway.
    let signals = blocked_signals();
    match setup() {
        Ok(config) => supervise(&config, &signals),
        Err(error) => {
            log!("cannot start the guest: {error}");
            shutdown(&signals)
        }
    }
}

fn blocked_signals() -> libc::sigset_t {
    // SAFETY: plain signal-set manipulation on a local set.
    unsafe {
        let mut set = std::mem::zeroed::<libc::sigset_t>();
        libc::sigfillset(&mut set);
        libc::sigprocmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        set
    }
}

fn context<T>(what: &str, result: Result<T, impl Into<io::Error>>) -> io::Result<T> {
    result.map_err(|e| {
        let e: io::Error = e.into();
        io::Error::new(e.kind(), format!("{what}: {e}"))
    })
}

fn directory(path: &str, mode: u32) -> io::Result<()> {
    context(&format!("mkdir {path}"), fs::DirBuilder::new().recursive(true).mode(mode).create(path))
}

fn mounted(source: &str, target: &str, fs: &str, flags: MountFlags, data: Option<&CStr>) -> io::Result<()> {
    directory(target, 0o755)?;
    context(&format!("mount {fs} {source} on {target}"), mount(source, target, fs, flags, data))
}

/// Everything before the agent starts: the configuration, the root, the
/// filesystems, the network, the hostname, the resolver and the limits.
fn setup() -> io::Result<Config> {
    let quiet = MountFlags::NOSUID | MountFlags::NODEV | MountFlags::NOEXEC;
    // /proc first: the configuration is on the kernel command line.
    context("mount /proc", mount("proc", "/proc", "proc", quiet, None))?;
    let command_line = context("read /proc/cmdline", fs::read_to_string("/proc/cmdline"))?;
    let config = Config::decode(&command_line).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
    switch_root(&config)?;
    mounted("sysfs", "/sys", "sysfs", quiet, None)?;
    mounted("cgroup2", "/sys/fs/cgroup", "cgroup2", quiet, Some(c"nsdelegate"))?;
    mounted("devpts", "/dev/pts", "devpts", MountFlags::NOSUID | MountFlags::NOEXEC, Some(c"ptmxmode=0666,mode=0620"))?;
    mounted("tmpfs", "/dev/shm", "tmpfs", MountFlags::NOSUID | MountFlags::NODEV, Some(c"mode=1777"))?;
    // devtmpfs makes device nodes only; programs such as nft open /dev/stdin.
    context("/dev links", drydock_init::link_standard_streams(Path::new("/dev")))?;
    mounted("tmpfs", "/run", "tmpfs", MountFlags::NOSUID | MountFlags::NODEV, Some(c"mode=0755"))?;
    data(&config)?;
    context("network", network::configure())?;
    context("sethostname", sethostname(config.hostname.as_bytes()))?;
    resolver()?;
    let nofile = Rlimit { current: Some(config.nofile), maximum: Some(config.nofile) };
    context("RLIMIT_NOFILE", setrlimit(Resource::Nofile, nofile))?;
    Ok(config)
}

/// The root becomes an overlay: the read-only base the kernel mounted as
/// lower, the writable drive as upper. `/dev` (the kernel's devtmpfs) and
/// `/proc` move with it, and the base's own mount is let go.
fn switch_root(config: &Config) -> io::Result<()> {
    // A plain bind of / is the base alone, without the mounts on it.
    context("bind the base", mount_bind("/", LOWER))?;
    context(&format!("mount {}", config.upper), mount(&config.upper, UPPER, "ext4", MountFlags::NOATIME, None))?;
    directory(&format!("{UPPER}/upper"), 0o755)?;
    directory(&format!("{UPPER}/work"), 0o700)?;
    let layers =
        std::ffi::CString::new(format!("lowerdir={LOWER},upperdir={UPPER}/upper,workdir={UPPER}/work")).map_err(io::Error::other)?;
    context("mount the overlay", mount("overlay", ROOT, "overlay", MountFlags::empty(), Some(layers.as_c_str())))?;
    for moved in ["/dev", "/proc"] {
        let target = format!("{ROOT}{moved}");
        directory(&target, 0o755)?;
        context(&format!("move {moved}"), mount_move(moved, &target))?;
    }
    // pivot_root(2)'s own idiom: the old root is stacked under the new one at
    // ".", then detached.
    context("chdir to the new root", std::env::set_current_dir(ROOT))?;
    context("pivot_root", pivot_root(".", "."))?;
    context("detach the old root", unmount(".", UnmountFlags::DETACH))?;
    context("chdir /", std::env::set_current_dir("/"))
}

/// The data drive, and each of its directories bound at its target. A
/// directory the drive does not have yet is made from what the image holds
/// at the target, so the first boot keeps the image's own files there.
fn data(config: &Config) -> io::Result<()> {
    mounted(&config.data, DATA, "ext4", MountFlags::NOATIME, None)?;
    for bind in &config.binds {
        let source = format!("{DATA}/{}", bind.source);
        if !Path::new(&source).exists() {
            let staged = format!("{DATA}/.{}.new", bind.source);
            let _ = fs::remove_dir_all(&staged);
            if Path::new(&bind.target).is_dir() {
                context(&format!("seed {source} from {}", bind.target), copy::tree(Path::new(&bind.target), Path::new(&staged)))?;
            } else {
                directory(&staged, 0o755)?;
            }
            context(&format!("rename {staged}"), fs::rename(&staged, &source))?;
        }
        directory(&bind.target, 0o755)?;
        context(&format!("bind {source} on {}", bind.target), mount_bind(source.as_str(), bind.target.as_str()))?;
    }
    Ok(())
}

/// The agent needs a resolver entry: DNS libraries must have a nameserver to
/// contact before capture redirects port 53 to fake DNS, whatever address it
/// names. An image without one, or whose file is a link to nothing (a
/// resolver daemon's stub), gets a loopback entry.
fn resolver() -> io::Result<()> {
    let path = "/etc/resolv.conf";
    let names = fs::read_to_string(path).is_ok_and(|text| text.lines().any(|line| line.trim_start().starts_with("nameserver")));
    if names {
        return Ok(());
    }
    let _ = fs::remove_file(path);
    directory("/etc", 0o755)?;
    context("write /etc/resolv.conf", fs::write(path, "nameserver 127.0.0.1\n"))
}

/// The agent, as init's child: in a session of its own, with only the
/// configured PATH in its environment, the limits init set, and its bounding
/// set cut to the configured capabilities.
fn start_agent(config: &Config) -> io::Result<u32> {
    // Fail closed: without the kernel's count, try every bit the mask has;
    // the kernel answers EINVAL past its last capability, and numbers its
    // capabilities without gaps, so the first EINVAL ends them. Only the
    // child's bounding set is cut: init keeps its own capabilities, as the
    // guest's trusted root that mounts, reaps and powers off.
    let last: u32 = fs::read_to_string("/proc/sys/kernel/cap_last_cap").ok().and_then(|n| n.trim().parse().ok()).unwrap_or(63);
    let keep = config.capabilities;
    let mut command = Command::new(AGENT_PATH);
    command
        .args(["--vsock-port", &config.vsock_port.to_string(), "--socket", AGENT_SOCKET])
        .env_clear()
        .env("PATH", &config.path)
        .env("HOME", "/");
    // SAFETY: setsid and prctl are async-signal-safe and touch no shared state.
    unsafe {
        command.pre_exec(move || {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            for capability in (0..=last.min(63)).filter(|c| keep & (1 << c) == 0) {
                if libc::prctl(libc::PR_CAPBSET_DROP, capability as libc::c_ulong, 0, 0, 0) != 0 {
                    let error = io::Error::last_os_error();
                    // Past the kernel's last capability: nothing more to drop.
                    if error.raw_os_error() == Some(libc::EINVAL) {
                        break;
                    }
                    return Err(error);
                }
            }
            Ok(())
        });
    }
    // The child is reaped by the waitpid loop, never through `Child`.
    Ok(command.spawn()?.id())
}

/// Reaps every exited child, returning the agent's status if it was one of them.
fn reap(agent: Option<u32>) -> Option<i32> {
    let mut agent_status = None;
    loop {
        let mut status = 0;
        // SAFETY: waitpid writes only `status`.
        let pid = unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) };
        if pid <= 0 {
            return agent_status;
        }
        if Some(pid as u32) == agent {
            agent_status = Some(status);
        }
    }
}

/// Waits up to `timeout` for a signal; `None` when none came.
fn wait(signals: &libc::sigset_t, timeout: Duration) -> Option<i32> {
    let timeout = libc::timespec { tv_sec: timeout.as_secs() as libc::time_t, tv_nsec: timeout.subsec_nanos() as libc::c_long };
    // SAFETY: the set and timeout are valid; info is not requested.
    let signal = unsafe { libc::sigtimedwait(signals, std::ptr::null_mut(), &timeout) };
    (signal > 0).then_some(signal)
}

fn describe(status: i32) -> String {
    if libc::WIFEXITED(status) {
        format!("exited {}", libc::WEXITSTATUS(status))
    } else if libc::WIFSIGNALED(status) {
        format!("killed by signal {}", libc::WTERMSIG(status))
    } else {
        format!("ended with status {status}")
    }
}

/// Starts the agent, restarts it whenever it exits, reaps orphans, and shuts
/// down on SIGTERM, SIGINT (ctrl-alt-del) or SIGPWR. Never returns.
fn supervise(config: &Config, signals: &libc::sigset_t) -> ! {
    let mut agent: Option<(u32, Instant)> = None;
    let mut delay = RESTART_FIRST;
    let mut restart_at = Some(Instant::now());
    loop {
        if restart_at.is_some_and(|at| at <= Instant::now()) {
            restart_at = None;
            match start_agent(config) {
                Ok(pid) => agent = Some((pid, Instant::now())),
                Err(error) => {
                    log!("cannot start the agent: {error}");
                    restart_at = Some(Instant::now() + delay);
                    delay = (delay * 2).min(RESTART_LAST);
                }
            }
        }
        let timeout = restart_at.map_or(Duration::from_secs(60), |at| at.saturating_duration_since(Instant::now()));
        match wait(signals, timeout) {
            Some(libc::SIGCHLD) => {
                if let Some(status) = reap(agent.map(|(pid, _)| pid)) {
                    let (_, started) = agent.take().expect("the agent was running");
                    if started.elapsed() >= STEADY {
                        delay = RESTART_FIRST;
                    }
                    log!("the agent {}; starting it again in {delay:?}", describe(status));
                    restart_at = Some(Instant::now() + delay);
                    delay = (delay * 2).min(RESTART_LAST);
                }
            }
            Some(libc::SIGTERM | libc::SIGINT | libc::SIGPWR) => shutdown(signals),
            _ => {}
        }
    }
}

/// Every other process is asked to end, then killed, the filesystems
/// synced, and the VM reset: with `reboot=k` on x86_64 the reset goes
/// through the i8042, and Firecracker exits. Never returns.
fn shutdown(signals: &libc::sigset_t) -> ! {
    log!("shutting down");
    // SAFETY: kill(-1) signals every process but init itself.
    unsafe { libc::kill(-1, libc::SIGTERM) };
    let deadline = Instant::now() + SHUTDOWN_GRACE;
    while Instant::now() < deadline && !all_gone() {
        wait(signals, Duration::from_millis(100));
    }
    // SAFETY: as above.
    unsafe { libc::kill(-1, libc::SIGKILL) };
    let deadline = Instant::now() + Duration::from_secs(1);
    while Instant::now() < deadline && !all_gone() {
        wait(signals, Duration::from_millis(50));
    }
    if !all_gone() {
        log!("processes remain after SIGKILL (uninterruptible sleep?); syncing and rebooting regardless");
    }
    rustix::fs::sync();
    if let Err(error) = reboot(RebootCommand::Restart) {
        log!("reboot failed: {error}");
    }
    // PID 1 must never exit: that panics the kernel without a sync.
    loop {
        wait(signals, Duration::from_secs(3600));
        reap(None);
    }
}

/// Whether init has no children left, reaping those that exited.
fn all_gone() -> bool {
    reap(None);
    // SAFETY: probing for any child without reaping it.
    let mut info = unsafe { std::mem::zeroed::<libc::siginfo_t>() };
    let probe = unsafe { libc::waitid(libc::P_ALL, 0, &mut info, libc::WEXITED | libc::WNOHANG | libc::WNOWAIT) };
    probe != 0 && io::Error::last_os_error().raw_os_error() == Some(libc::ECHILD)
}
