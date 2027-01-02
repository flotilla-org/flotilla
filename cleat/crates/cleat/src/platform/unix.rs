use cleat_protocol::protocol::ChildExit;
use std::{
    env,
    ffi::{CString, OsStr, OsString},
    io,
    os::{
        fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd},
        unix::ffi::OsStrExt,
    },
    path::{Path, PathBuf},
};

#[cfg(target_os = "linux")]
use nix::sys::epoll::{Epoll, EpollCreateFlags, EpollEvent, EpollFlags};
#[cfg(target_os = "macos")]
use nix::sys::event::{EvFlags, EventFilter, FilterFlag, KEvent, Kqueue};
use nix::{
    errno::Errno,
    fcntl::{fcntl, FcntlArg, FdFlag, OFlag},
    poll::{poll, PollFd, PollFlags, PollTimeout},
    pty::{forkpty, ForkptyResult, Winsize},
    sys::{
        signal::{killpg, Signal},
        termios::{tcgetattr, LocalFlags},
        wait::{waitpid, WaitPidFlag, WaitStatus},
    },
    unistd::{read as nix_read, tcgetpgrp, write as nix_write, Pid},
};

use crate::{
    host::prompt::ShellState,
    platform::ipc::{SessionListener, SessionStream},
    protocol::SignalTarget,
    runtime::{AmbientSessionCoordinates, SessionMetadata, SessionProgram, AMBIENT_COORDINATE_ENV_NAMES},
};

const STRIP_ENV_VARS: &[&str] = &["SSH_TTY", "SSH_CONNECTION", "SSH_CLIENT"];
const PTY_WRITE_READY_TIMEOUT_MS: i32 = 250;

pub struct PtyChild {
    /// Owned PTY master: dropping `PtyChild` closes it automatically.
    master_fd: OwnedFd,
    pid: Pid,
    ownership: ChildOwnership,
}

/// Who answers for the child's lifetime. Only the forking host can reap,
/// and does so for as long as it runs; after that the system's init does.
enum ChildOwnership {
    /// Forked by this host, which reaps it.
    Owned,
    /// Handed to another host, and reaped by a thread if this one forked it.
    /// This handle must never signal it.
    Released,
    /// Adopted from another host: observed, never reaped.
    Adopted(AdoptedChild),
}

struct AdoptedChild {
    observer: Option<crate::child_observation::ChildObserver>,
    /// False until the transfer commits. An uncommitted adoption must leave
    /// the child alone when it is discarded.
    armed: bool,
}

/// Serializes `forkpty` + `FD_CLOEXEC` below: a concurrent spawn on another
/// thread must not fork in the window where the new master fd exists without
/// close-on-exec, or its child inherits a copy of this master past its exec
/// and this master's close is never the PTY's last close. The daemon
/// serializes session creates in practice, but `host_ffi` embedders may
/// spawn sessions from multiple threads.
static SPAWN_CLOEXEC_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

impl PtyChild {
    pub fn spawn_with_ambient(session: &SessionMetadata, coordinates: Option<&AmbientSessionCoordinates>) -> Result<Self, String> {
        let exec_spec = ChildExecSpec::new(session, coordinates)?;
        let winsize = Winsize { ws_row: session.initial_size.rows, ws_col: session.initial_size.cols, ws_xpixel: 0, ws_ypixel: 0 };
        // The child never touches this lock (it only execs or exits), so
        // inheriting it in a locked state across the fork is harmless.
        let _spawn_guard = SPAWN_CLOEXEC_LOCK.lock().unwrap_or_else(|err| err.into_inner());
        // SAFETY: `forkpty` creates a child attached to a new PTY; parent receives the owned master fd.
        let result = unsafe { forkpty(&winsize, None) }.map_err(|err| format!("forkpty failed: {err}"))?;
        match result {
            ForkptyResult::Parent { master, child } => {
                let pty = Self { master_fd: master, pid: child, ownership: ChildOwnership::Owned };
                // Mark the master close-on-exec: without this, every child forked
                // afterwards (other sessions' shells) inherits a copy of this
                // master, so closing ours on teardown is not the last close and
                // the PTY never hangs up (no SIGHUP reaches the session).
                fcntl(pty.master_fd.as_fd(), FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC))
                    .map_err(|err| format!("set FD_CLOEXEC on pty master: {err}"))?;
                Ok(pty)
            }
            ForkptyResult::Child => {
                exec_child_or_exit(&exec_spec);
            }
        }
    }

    /// Take over a live PTY and child transferred from another host. The child
    /// stays unarmed (never signalled on drop) until [`Self::arm`].
    pub fn adopt(master_fd: OwnedFd, pid: u32, observer: Option<crate::child_observation::ChildObserver>) -> Result<Self, String> {
        let pid = i32::try_from(pid).ok().filter(|pid| *pid > 0).ok_or_else(|| format!("invalid child pid {pid}"))?;
        Ok(Self { master_fd, pid: Pid::from_raw(pid), ownership: ChildOwnership::Adopted(AdoptedChild { observer, armed: false }) })
    }

    /// Commit an adoption: from here this host answers for the session.
    pub fn arm(&mut self) {
        if let ChildOwnership::Adopted(adopted) = &mut self.ownership {
            adopted.armed = true;
        }
    }

    /// Hand the child to another host. If this one forked it, a thread reaps it
    /// at its exit: only then can the new host read the status.
    pub fn release(&mut self) {
        if matches!(std::mem::replace(&mut self.ownership, ChildOwnership::Released), ChildOwnership::Owned) {
            reap_when_ended(self.pid);
        }
    }

    pub fn is_released(&self) -> bool {
        matches!(self.ownership, ChildOwnership::Released)
    }

    /// A duplicate of the PTY master for a transfer. The original stays open
    /// until the transfer commits.
    pub fn duplicate_master(&self) -> Result<OwnedFd, String> {
        self.master_fd.try_clone().map_err(|err| format!("duplicate pty master: {err}"))
    }

    /// The child's exit, if it has ended. Owned children are reaped here;
    /// adopted ones are observed.
    pub fn exit_state(&self) -> Result<Option<ChildExit>, String> {
        match &self.ownership {
            ChildOwnership::Owned => Ok(self.exited()?.as_ref().map(|status| ChildExit::Code(exit_code_from_wait_status(status)))),
            ChildOwnership::Released => Ok(None),
            ChildOwnership::Adopted(adopted) if !adopted.armed => Ok(None),
            ChildOwnership::Adopted(adopted) => adopted.exit_state(self.pid),
        }
    }

    /// Unix PTYs have no ConPTY.
    pub fn conpty(&self) -> Option<&cleat_protocol::protocol::ConptyInfo> {
        None
    }

    /// Unix PTYs send no host-directed startup queries.
    pub fn sends_startup_queries(&self) -> bool {
        false
    }

    pub fn master_fd(&self) -> RawFd {
        self.master_fd.as_raw_fd()
    }

    pub fn set_nonblocking(&self) -> Result<(), String> {
        set_nonblocking(self.master_fd.as_raw_fd())
    }

    pub fn read_output(&self, buf: &mut [u8]) -> Result<usize, io::Error> {
        read_fd(self.master_fd.as_raw_fd(), buf)
    }

    pub fn write_all(&self, bytes: &[u8]) -> Result<(), String> {
        write_fd_all(self.master_fd.as_raw_fd(), bytes)
    }

    pub fn resize(&self, cols: u16, rows: u16, width_px: u32, height_px: u32) -> Result<(), String> {
        resize_pty(self.master_fd.as_raw_fd(), cols, rows, width_px, height_px)
    }

    pub fn exited(&self) -> Result<Option<WaitStatus>, String> {
        child_exited(self.pid)
    }

    pub fn leader_pid(&self) -> u32 {
        self.pid.as_raw() as u32
    }

    /// The terminal's foreground group. Linux reports a terminal without one
    /// as group 0, which `killpg` would take to mean the caller's own group.
    fn foreground_group(&self) -> Result<Option<Pid>, Errno> {
        tcgetpgrp(self.master_fd.as_fd()).map(|pgid| Some(pgid).filter(|pgid| pgid.as_raw() > 0))
    }

    pub fn foreground_pgid(&self) -> Option<u32> {
        self.foreground_group().ok().flatten().map(|pgid| pgid.as_raw() as u32)
    }

    /// What the session's shell is doing. A shell that leaves line editing to
    /// the terminal, as dash does, can't be told from one running a built-in,
    /// so it reads as busy.
    pub(crate) fn shell_state(&self) -> ShellState {
        let leader = self.leader_pid();
        let edits_line = || tcgetattr(self.master_fd.as_fd()).is_ok_and(|attrs| !attrs.local_flags.contains(LocalFlags::ICANON));
        let foreground = self.foreground_pgid();
        let name = foreground.and_then(process_name);
        if foreground != Some(leader) || !edits_line() || !name.as_deref().is_some_and(is_shell) {
            return ShellState::Busy(name);
        }
        match first_child(leader) {
            Some(None) => ShellState::AtPrompt,
            Some(Some(child)) => ShellState::HasJobs(process_name(child)),
            None => ShellState::Busy(None),
        }
    }

    pub fn leader_cwd(&self) -> Option<PathBuf> {
        resolve_cwd(self.leader_pid())
    }

    pub fn foreground_cwd(&self) -> Option<PathBuf> {
        self.foreground_pgid().and_then(resolve_cwd)
    }

    /// Only the host that answers for the child may signal it: never after a
    /// release, and not before an adoption commits.
    fn ensure_may_signal(&self) -> Result<(), String> {
        match &self.ownership {
            ChildOwnership::Released => Err("session was transferred to another host".to_string()),
            ChildOwnership::Adopted(adopted) if !adopted.armed => Err("session transfer has not committed".to_string()),
            _ => Ok(()),
        }
    }

    pub fn dispatch_signal(&self, signal: i32, target: SignalTarget) -> Result<(), String> {
        self.ensure_may_signal()?;
        let signal = Signal::try_from(signal).map_err(|err| format!("invalid signal number: {err}"))?;

        match target {
            SignalTarget::Foreground => {
                let fg_pgid = self
                    .foreground_group()
                    .map_err(|err| format!("tcgetpgrp: {err}"))?
                    .ok_or("the session's terminal has no foreground process group")?;
                killpg(fg_pgid, signal).map_err(|err| format!("killpg: {err}"))
            }
            SignalTarget::Leader => nix::sys::signal::kill(self.pid, signal).map_err(|err| format!("kill: {err}")),
            SignalTarget::Tree => {
                let tree = self.process_tree();
                self.signal_tree(&tree, signal)?;
                Ok(())
            }
        }
    }

    pub(crate) fn process_tree(&self) -> crate::platform::signals::ProcessTree {
        crate::platform::signals::ProcessTree::capture(self.leader_pid(), self.foreground_pgid())
    }

    pub(crate) fn terminate_tree(&self) -> Result<crate::platform::signals::TreeTermination, String> {
        // An ownership refusal is not partial delivery: never retain escalation
        // authority for a child transferred to another host.
        self.ensure_may_signal()?;
        let tree = self.process_tree();
        let delivery = self.signal_tree(&tree, Signal::SIGTERM);
        Ok(crate::platform::signals::TreeTermination { tree, delivery })
    }

    pub(crate) fn signal_tree(&self, tree: &crate::platform::signals::ProcessTree, signal: Signal) -> Result<(), String> {
        self.ensure_may_signal()?;
        // Capture the foreground group before signaling anything: terminating
        // the leader may make tcgetpgrp fail as the controlling tty hangs up.
        let foreground = self.foreground_group().ok().flatten();
        let groups = [self.leader_pid(), foreground.map_or(self.leader_pid(), |pgid| pgid.as_raw() as u32)];
        let descendants = tree.signal_outside_groups(signal, &groups);
        let foreground = match foreground {
            Some(pgid) if pgid != self.pid => killpg_ignoring_dead(pgid, signal),
            _ => Ok(()),
        };
        let leader = killpg_ignoring_dead(self.pid, signal);
        descendants.and(foreground).and(leader)
    }
}

fn killpg_ignoring_dead(pgid: Pid, signal: Signal) -> Result<(), String> {
    match killpg(pgid, signal) {
        Ok(()) | Err(Errno::ESRCH) => Ok(()),
        Err(err) => Err(format!("killpg: {err}")),
    }
}

impl AdoptedChild {
    fn exit_state(&self, pid: Pid) -> Result<Option<ChildExit>, String> {
        let Some(observer) = &self.observer else {
            // A vanished pid is the only evidence, and says nothing of a status.
            return Ok(self.observed_exit(pid).then_some(ChildExit::Unknown));
        };
        match observer.wait(std::time::Duration::ZERO) {
            Ok(Some(status)) => Ok(Some(ChildExit::Code(exit_code_from_exit_status(status)))),
            Err(err) if err.kind() == io::ErrorKind::TimedOut => Ok(None),
            // Ended, but nothing here can say how: never a fabricated code.
            Ok(None) | Err(_) => Ok(Some(ChildExit::Unknown)),
        }
    }

    fn observed_exit(&self, pid: Pid) -> bool {
        match &self.observer {
            Some(observer) => match observer.wait(std::time::Duration::ZERO) {
                Ok(_) => true,
                Err(err) => err.kind() != io::ErrorKind::TimedOut,
            },
            // Without an observer, a vanished pid is the only evidence.
            None => matches!(nix::sys::signal::kill(pid, None), Err(Errno::ESRCH)),
        }
    }
}

fn exit_code_from_exit_status(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status.code().or_else(|| status.signal().map(|signal| 128 + signal)).unwrap_or(1)
}

impl Drop for PtyChild {
    fn drop(&mut self) {
        match &self.ownership {
            ChildOwnership::Owned => {}
            ChildOwnership::Released => return,
            ChildOwnership::Adopted(adopted) => {
                // Not ours to reap. A committed adoption still hangs up a live
                // child as an owned one would; an uncommitted one never
                // touches it (the source still answers for the session).
                if adopted.armed && !adopted.observed_exit(self.pid) {
                    let _ = nix::sys::signal::kill(self.pid, Signal::SIGHUP);
                }
                return;
            }
        }
        // The owned master fd closes automatically after this runs, hanging up
        // the PTY (which nudges a still-running child to exit via SIGHUP). The
        // daemon must never block on session teardown, so reap opportunistically
        // with WNOHANG; if the child has not exited yet, hand the blocking
        // `waitpid` to a detached reaper thread so the zombie is eventually
        // collected without stalling the caller.
        if matches!(waitpid(self.pid, Some(WaitPidFlag::WNOHANG)), Ok(WaitStatus::StillAlive)) {
            // Deliver the hangup ourselves instead of relying on the master
            // close: if the master closes before the child finishes acquiring
            // the controlling tty, the kernel never generates SIGHUP and the
            // child can wedge forever (observed on macOS, blocked in
            // open("/dev/tty")). Signaling the leader pid directly is safe even
            // if the child has not called setsid yet.
            let _ = nix::sys::signal::kill(self.pid, Signal::SIGHUP);
            reap_when_ended(self.pid);
        }
    }
}

/// Collect a child of ours on its own thread, so nothing waits for its exit.
fn reap_when_ended(pid: Pid) {
    let spawned =
        std::thread::Builder::new().name(format!("cleat-reap-{pid}")).spawn(move || while let Err(Errno::EINTR) = waitpid(pid, None) {});
    if let Err(err) = spawned {
        // The child stays a zombie until this process exits; plausible exactly
        // under resource pressure, so say so.
        eprintln!("cleat: failed to spawn reaper thread for pid {pid}: {err}");
    }
}

pub struct PollResult {
    pub listener_readable: bool,
    pub client_readable: bool,
    pub client_writable: bool,
    pub pty_readable: bool,
}

pub fn poll_session_ready(
    listener: &SessionListener,
    client: Option<&SessionStream>,
    client_needs_write: bool,
    pty_child: &PtyChild,
    timeout_ms: i32,
) -> Result<PollResult, String> {
    #[cfg(target_os = "macos")]
    {
        poll_session_ready_kqueue(listener, client, client_needs_write, pty_child, timeout_ms)
    }
    #[cfg(target_os = "linux")]
    {
        poll_session_ready_epoll(listener, client, client_needs_write, pty_child, timeout_ms)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        poll_session_ready_poll(listener, client, client_needs_write, pty_child, timeout_ms)
    }
}

#[cfg(target_os = "macos")]
fn poll_session_ready_kqueue(
    listener: &SessionListener,
    client: Option<&SessionStream>,
    client_needs_write: bool,
    pty_child: &PtyChild,
    timeout_ms: i32,
) -> Result<PollResult, String> {
    const TOKEN_LISTENER_READ: isize = 1;
    const TOKEN_PTY_READ: isize = 2;
    const TOKEN_CLIENT_READ: isize = 3;
    const TOKEN_CLIENT_WRITE: isize = 4;

    let kqueue = Kqueue::new().map_err(|err| format!("create daemon kqueue: {err}"))?;
    let mut changes = vec![read_kevent(listener.as_raw_fd(), TOKEN_LISTENER_READ), read_kevent(pty_child.master_fd(), TOKEN_PTY_READ)];
    if let Some(client) = client {
        changes.push(read_kevent(client.as_raw_fd(), TOKEN_CLIENT_READ));
        if client_needs_write {
            changes.push(write_kevent(client.as_raw_fd(), TOKEN_CLIENT_WRITE));
        }
    }

    let mut events = [KEvent::new(0, EventFilter::EVFILT_READ, EvFlags::empty(), FilterFlag::empty(), 0, 0); 4];
    let timeout = kqueue_timeout(timeout_ms);
    let event_count = loop {
        match kqueue.kevent(&changes, &mut events, timeout) {
            Ok(event_count) => break event_count,
            Err(Errno::EINTR) => continue,
            Err(err) => return Err(format!("kqueue daemon fds: {err}")),
        }
    };
    let mut result = PollResult { listener_readable: false, client_readable: false, client_writable: false, pty_readable: false };
    for event in events.iter().take(event_count) {
        if event.flags().contains(EvFlags::EV_ERROR) {
            if event.data() != 0 {
                return Err(format!("kqueue daemon fd registration: {}", Errno::from_raw(event.data() as i32)));
            }
            continue;
        }
        match event.udata() {
            TOKEN_LISTENER_READ => result.listener_readable = true,
            TOKEN_PTY_READ => result.pty_readable = true,
            TOKEN_CLIENT_READ => result.client_readable = true,
            TOKEN_CLIENT_WRITE => result.client_writable = true,
            _ => {}
        }
    }
    Ok(result)
}

#[cfg(target_os = "macos")]
fn read_kevent(fd: RawFd, token: isize) -> KEvent {
    KEvent::new(fd as _, EventFilter::EVFILT_READ, EvFlags::EV_ADD, FilterFlag::empty(), 0, token)
}

#[cfg(target_os = "macos")]
fn write_kevent(fd: RawFd, token: isize) -> KEvent {
    KEvent::new(fd as _, EventFilter::EVFILT_WRITE, EvFlags::EV_ADD, FilterFlag::empty(), 0, token)
}

#[cfg(target_os = "macos")]
fn kqueue_timeout(timeout_ms: i32) -> Option<libc::timespec> {
    if timeout_ms < 0 {
        None
    } else {
        Some(libc::timespec { tv_sec: (timeout_ms / 1000) as libc::time_t, tv_nsec: ((timeout_ms % 1000) * 1_000_000) as _ })
    }
}

#[cfg(target_os = "linux")]
fn poll_session_ready_epoll(
    listener: &SessionListener,
    client: Option<&SessionStream>,
    client_needs_write: bool,
    pty_child: &PtyChild,
    timeout_ms: i32,
) -> Result<PollResult, String> {
    const TOKEN_LISTENER: u64 = 1;
    const TOKEN_PTY: u64 = 2;
    const TOKEN_CLIENT: u64 = 3;

    let epoll = Epoll::new(EpollCreateFlags::EPOLL_CLOEXEC).map_err(|err| format!("create daemon epoll: {err}"))?;
    epoll
        .add(borrow_raw(listener.as_raw_fd()), EpollEvent::new(EpollFlags::EPOLLIN, TOKEN_LISTENER))
        .map_err(|err| format!("register listener with epoll: {err}"))?;
    epoll
        .add(borrow_raw(pty_child.master_fd()), EpollEvent::new(EpollFlags::EPOLLIN, TOKEN_PTY))
        .map_err(|err| format!("register pty with epoll: {err}"))?;
    if let Some(client) = client {
        let mut flags = EpollFlags::EPOLLIN;
        if client_needs_write {
            flags |= EpollFlags::EPOLLOUT;
        }
        epoll
            .add(borrow_raw(client.as_raw_fd()), EpollEvent::new(flags, TOKEN_CLIENT))
            .map_err(|err| format!("register client with epoll: {err}"))?;
    }

    let mut events = [EpollEvent::empty(); 3];
    let timeout = PollTimeout::try_from(timeout_ms).map_err(|err| format!("invalid epoll timeout: {err}"))?;
    let event_count = loop {
        match epoll.wait(&mut events, timeout) {
            Ok(event_count) => break event_count,
            Err(Errno::EINTR) => continue,
            Err(err) => return Err(format!("epoll daemon fds: {err}")),
        }
    };
    let mut result = PollResult { listener_readable: false, client_readable: false, client_writable: false, pty_readable: false };
    for event in events.iter().take(event_count) {
        let flags = event.events();
        match event.data() {
            TOKEN_LISTENER => result.listener_readable = flags.contains(EpollFlags::EPOLLIN),
            TOKEN_PTY => result.pty_readable = flags.contains(EpollFlags::EPOLLIN),
            TOKEN_CLIENT => {
                result.client_readable = flags.contains(EpollFlags::EPOLLIN);
                result.client_writable = client_needs_write && flags.contains(EpollFlags::EPOLLOUT);
            }
            _ => {}
        }
    }
    Ok(result)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn poll_session_ready_poll(
    listener: &SessionListener,
    client: Option<&SessionStream>,
    client_needs_write: bool,
    pty_child: &PtyChild,
    timeout_ms: i32,
) -> Result<PollResult, String> {
    let listener_fd = listener.as_raw_fd();
    let client_fd = client.map(AsRawFd::as_raw_fd);
    let pty_fd = pty_child.master_fd();
    let listener_borrowed = borrow_raw(listener_fd);
    let pty_borrowed = borrow_raw(pty_fd);
    let mut fds = vec![PollFd::new(listener_borrowed, PollFlags::POLLIN), PollFd::new(pty_borrowed, PollFlags::POLLIN)];
    let client_index = if let Some(fd) = client_fd {
        let client_borrowed = borrow_raw(fd);
        let mut flags = PollFlags::POLLIN;
        if client_needs_write {
            flags |= PollFlags::POLLOUT;
        }
        fds.push(PollFd::new(client_borrowed, flags));
        Some(fds.len() - 1)
    } else {
        None
    };

    poll(&mut fds, PollTimeout::try_from(timeout_ms).map_err(|err| format!("invalid poll timeout: {err}"))?)
        .map_err(|err| format!("poll daemon fds: {err}"))?;

    Ok(PollResult {
        listener_readable: has_pollin(&fds[0]),
        pty_readable: has_pollin(&fds[1]),
        client_readable: client_index.map(|index| has_pollin(&fds[index])).unwrap_or(false),
        client_writable: client_index.map(|index| has_pollout(&fds[index])).unwrap_or(false),
    })
}

pub fn exit_code_from_wait_status(status: &WaitStatus) -> i32 {
    match status {
        WaitStatus::Exited(_, code) => *code,
        WaitStatus::Signaled(_, sig, _) => 128 + *sig as i32,
        _ => 1,
    }
}

pub fn stream_fd(stream: &std::os::unix::net::UnixStream) -> RawFd {
    stream.as_raw_fd()
}

pub fn listener_fd(listener: &std::os::unix::net::UnixListener) -> RawFd {
    listener.as_raw_fd()
}

struct ChildExecSpec {
    program: CString,
    _argv: Vec<CString>,
    _envp: Vec<CString>,
    cwd: Option<CString>,
    argv_ptrs: Vec<*const libc::c_char>,
    envp_ptrs: Vec<*const libc::c_char>,
}

impl ChildExecSpec {
    fn new(session: &SessionMetadata, coordinates: Option<&AmbientSessionCoordinates>) -> Result<Self, String> {
        let inherited = session.environment_policy.base_environment();
        let envp = child_envp_from(inherited, session.vt_engine, &session.environment, coordinates, session.cwd.as_deref())?;
        let (program, argv) = match session.program() {
            SessionProgram::Argv(args) => {
                let argv = args
                    .iter()
                    .map(|arg| CString::new(arg.as_str()).map_err(|_| "argv contains interior nul".to_string()))
                    .collect::<Result<Vec<_>, _>>()?;
                let program = resolve_argv_program(OsStr::new(&args[0]), envp_path(&envp), session.cwd.as_deref())?;
                (cstring_from_os(program.as_os_str(), "program path contains interior nul")?, argv)
            }
            program => {
                let shell = env::var_os("SHELL").unwrap_or_else(|| OsString::from("/bin/sh"));
                let resolved = cstring_from_os(resolve_shell_program(&shell).as_os_str(), "shell path contains interior nul")?;
                let mut argv = vec![cstring_from_os(&shell, "shell contains interior nul")?];
                if let SessionProgram::ShellCommand(cmd) = program {
                    argv.push(CString::new("-lc").map_err(|_| "invalid -lc".to_string())?);
                    argv.push(CString::new(cmd).map_err(|_| "cmd contains interior nul".to_string())?);
                }
                (resolved, argv)
            }
        };
        let cwd = session.cwd.as_ref().map(|cwd| cstring_from_os(cwd.as_os_str(), "cwd contains interior nul")).transpose()?;
        let argv_ptrs = null_terminated_ptrs(&argv);
        let envp_ptrs = null_terminated_ptrs(&envp);
        Ok(Self { program, _argv: argv, _envp: envp, cwd, argv_ptrs, envp_ptrs })
    }
}

fn exec_child_or_exit(spec: &ChildExecSpec) -> ! {
    // The process may have been forked from a multithreaded parent. Keep this
    // path async-signal-safe: raw signal/chdir/execve/write/_exit only.
    unsafe {
        // The daemon, as any Rust program, ignores SIGPIPE, and exec keeps an
        // ignored signal ignored: the session's program gets the default.
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
        if let Some(cwd) = &spec.cwd {
            let _ = libc::chdir(cwd.as_ptr());
        }
        libc::execve(spec.program.as_ptr(), spec.argv_ptrs.as_ptr(), spec.envp_ptrs.as_ptr());
        static EXEC_FAILED: &[u8] = b"cleat: execve failed\n";
        let _ = libc::write(libc::STDERR_FILENO, EXEC_FAILED.as_ptr().cast(), EXEC_FAILED.len());
        libc::_exit(127);
    }
}

fn resolve_shell_program(shell: &OsStr) -> PathBuf {
    if shell.as_bytes().contains(&b'/') {
        return PathBuf::from(shell);
    }

    let path = env::var_os("PATH").unwrap_or_else(|| OsString::from("/bin:/usr/bin"));
    for mut dir in env::split_paths(&path) {
        dir.push(shell);
        if is_executable_file(&dir) {
            return dir;
        }
    }
    PathBuf::from(shell)
}

/// The child's own `PATH`, which an argv launch searches instead of the
/// daemon's. `child_envp_from` emits each name once (a declaration replaces
/// the inherited value); the first entry is what `getenv` would read.
fn envp_path(envp: &[CString]) -> Option<&OsStr> {
    envp.iter().find_map(|entry| entry.as_bytes().strip_prefix(b"PATH=")).map(OsStr::from_bytes)
}

/// Resolve an argv program as `execvp` would in the child: a name containing
/// `/` is used as given, anything else is searched on the child's `PATH`.
/// Relative `PATH` entries (an empty one means `.`) are taken from the
/// session's working directory, where the child starts. Without a session cwd
/// the child inherits the daemon's, so resolving against the daemon's cwd is
/// what `execvp` in the child would do.
fn resolve_argv_program(program: &OsStr, path: Option<&OsStr>, cwd: Option<&Path>) -> Result<PathBuf, String> {
    if program.as_bytes().contains(&b'/') {
        return Ok(PathBuf::from(program));
    }
    let path = path.unwrap_or_else(|| OsStr::new("/bin:/usr/bin"));
    for dir in env::split_paths(path) {
        let dir = if dir.as_os_str().is_empty() { PathBuf::from(".") } else { dir };
        let candidate = match cwd {
            Some(cwd) if dir.is_relative() => cwd.join(dir).join(program),
            _ => dir.join(program),
        };
        if is_executable_file(&candidate) {
            return Ok(candidate);
        }
    }
    Err(format!("{}: program not found on the session PATH", program.to_string_lossy()))
}

fn is_executable_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    let Ok(path_c) = cstring_from_os(path.as_os_str(), "path contains interior nul") else {
        return false;
    };
    // SAFETY: access reads a valid nul-terminated path prepared in this process.
    unsafe { libc::access(path_c.as_ptr(), libc::X_OK) == 0 }
}

#[cfg(test)]
fn filtered_envp_from(env: impl IntoIterator<Item = (OsString, OsString)>) -> Result<Vec<CString>, String> {
    child_envp_from(env, cleat_protocol::vt::VtEngineKind::Passthrough, &[], None, None)
}

fn child_envp_from(
    env: impl IntoIterator<Item = (OsString, OsString)>,
    vt_engine: cleat_protocol::vt::VtEngineKind,
    overrides: &[(String, String)],
    coordinates: Option<&AmbientSessionCoordinates>,
    cwd: Option<&std::path::Path>,
) -> Result<Vec<CString>, String> {
    let env: Vec<_> = env.into_iter().collect();
    let identity = crate::terminal_identity::defaults(vt_engine, &env, overrides, cwd);
    let mut envp = Vec::new();
    for (key, value) in env {
        if STRIP_ENV_VARS.iter().any(|strip| key == OsStr::new(strip))
            || crate::terminal_identity::is_identity(&key)
            || overrides.iter().any(|(name, _)| key == OsStr::new(name))
            || coordinates.is_some() && AMBIENT_COORDINATE_ENV_NAMES.iter().any(|ambient| key == OsStr::new(ambient))
        {
            continue;
        }
        let mut entry = Vec::with_capacity(key.as_bytes().len() + 1 + value.as_bytes().len());
        entry.extend_from_slice(key.as_bytes());
        entry.push(b'=');
        entry.extend_from_slice(value.as_bytes());
        envp.push(CString::new(entry).map_err(|_| "environment contains interior nul".to_string())?);
    }
    for (key, value) in identity {
        envp.push(
            CString::new(format!("{}={}", key.to_string_lossy(), value.to_string_lossy()))
                .map_err(|_| "terminal identity contains interior nul".to_string())?,
        );
    }
    for (index, (name, value)) in overrides.iter().enumerate() {
        if name.is_empty() || name.contains('=') {
            return Err("environment name must be non-empty and contain no '='".to_string());
        }
        if overrides[index + 1..].iter().any(|(later, _)| later == name) {
            continue;
        }
        envp.push(CString::new(format!("{name}={value}")).map_err(|_| "environment override contains interior nul".to_string())?);
    }
    if let Some(coordinates) = coordinates {
        for (key, value) in coordinates.child_environment() {
            let key = OsStr::new(key);
            let mut entry = Vec::with_capacity(key.as_bytes().len() + 1 + value.as_bytes().len());
            entry.extend_from_slice(key.as_bytes());
            entry.push(b'=');
            entry.extend_from_slice(value.as_bytes());
            envp.push(CString::new(entry).map_err(|_| "ambient session coordinates contain interior nul".to_string())?);
        }
    }
    Ok(envp)
}

fn cstring_from_os(value: &OsStr, error: &str) -> Result<CString, String> {
    CString::new(value.as_bytes()).map_err(|_| error.to_string())
}

fn null_terminated_ptrs(values: &[CString]) -> Vec<*const libc::c_char> {
    let mut ptrs = Vec::with_capacity(values.len() + 1);
    ptrs.extend(values.iter().map(|value| value.as_ptr()));
    ptrs.push(std::ptr::null());
    ptrs
}

fn borrow_raw<'fd>(fd: RawFd) -> BorrowedFd<'fd> {
    // SAFETY: callers only borrow fds owned by this process for the duration of immediate syscalls.
    unsafe { BorrowedFd::borrow_raw(fd) }
}

fn set_nonblocking(fd: RawFd) -> Result<(), String> {
    let flags = fcntl(borrow_raw(fd), FcntlArg::F_GETFL).map_err(|err| format!("fcntl F_GETFL failed: {err}"))?;
    let mut oflags = OFlag::from_bits_retain(flags);
    oflags.insert(OFlag::O_NONBLOCK);
    fcntl(borrow_raw(fd), FcntlArg::F_SETFL(oflags)).map_err(|err| format!("fcntl F_SETFL failed: {err}"))?;
    Ok(())
}

fn read_fd(fd: RawFd, buf: &mut [u8]) -> Result<usize, io::Error> {
    nix_read(borrow_raw(fd), buf).map_err(io::Error::from)
}

fn write_fd_all(fd: RawFd, mut bytes: &[u8]) -> Result<(), String> {
    while !bytes.is_empty() {
        match nix_write(borrow_raw(fd), bytes) {
            Ok(0) => return Err("write pty input: wrote zero bytes".to_string()),
            Ok(written) => bytes = &bytes[written..],
            Err(err) => {
                let err = io::Error::from(err);
                if err.kind() == io::ErrorKind::WouldBlock {
                    wait_for_writable(fd)?;
                    continue;
                }
                return Err(format!("write pty input: {err}"));
            }
        }
    }
    Ok(())
}

fn wait_for_writable(fd: RawFd) -> Result<(), String> {
    let mut fds = [PollFd::new(borrow_raw(fd), PollFlags::POLLOUT)];
    let timeout = PollTimeout::try_from(PTY_WRITE_READY_TIMEOUT_MS).map_err(|err| format!("invalid pty write timeout: {err}"))?;
    loop {
        match poll(&mut fds, timeout) {
            Ok(0) => return Err("timed out waiting for pty to become writable".to_string()),
            Ok(_) => return Ok(()),
            Err(Errno::EINTR) => continue,
            Err(err) => return Err(format!("poll writable pty fd: {err}")),
        }
    }
}

fn resize_pty(fd: RawFd, cols: u16, rows: u16, width_px: u32, height_px: u32) -> Result<(), String> {
    let winsize = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: width_px.min(u16::MAX as u32) as u16,
        ws_ypixel: height_px.min(u16::MAX as u32) as u16,
    };
    // SAFETY: ioctl updates the window size for a valid PTY master fd using a properly initialized winsize.
    let rc = unsafe { libc::ioctl(fd, libc::TIOCSWINSZ, &winsize) };
    if rc == 0 {
        Ok(())
    } else {
        Err(format!("resize pty: {}", io::Error::last_os_error()))
    }
}

fn child_exited(child_pid: Pid) -> Result<Option<WaitStatus>, String> {
    match waitpid(child_pid, Some(WaitPidFlag::WNOHANG)) {
        Ok(WaitStatus::StillAlive) => Ok(None),
        Ok(status) => Ok(Some(status)),
        Err(Errno::ECHILD) => Ok(None),
        Err(err) => Err(format!("waitpid failed: {err}")),
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn has_pollin(fd: &PollFd<'_>) -> bool {
    fd.revents().map(|flags| flags.contains(PollFlags::POLLIN)).unwrap_or(false)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn has_pollout(fd: &PollFd<'_>) -> bool {
    fd.revents().map(|flags| flags.contains(PollFlags::POLLOUT)).unwrap_or(false)
}

/// By the name its process goes by, which a login shell prefixes with `-`.
fn is_shell(name: &str) -> bool {
    const SHELLS: &[&str] = &["bash", "csh", "dash", "elvish", "fish", "ksh", "ksh93", "mksh", "nu", "pwsh", "sh", "tcsh", "xonsh", "zsh"];
    SHELLS.contains(&name.trim_start_matches('-'))
}

#[cfg(target_os = "linux")]
fn process_name(pid: u32) -> Option<String> {
    Some(std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?.trim_end().to_owned())
}

#[cfg(target_os = "macos")]
fn process_name(pid: u32) -> Option<String> {
    let mut name = [0u8; 64];
    // SAFETY: the buffer is writable for the length given.
    let len = unsafe { libc::proc_name(pid as libc::c_int, name.as_mut_ptr().cast(), name.len() as u32) };
    let len = usize::try_from(len).ok().filter(|len| *len > 0)?;
    Some(String::from_utf8_lossy(name.get(..len)?).into_owned())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn process_name(_pid: u32) -> Option<String> {
    None
}

/// A child of the process, if it has one; none where the system doesn't say.
#[cfg(target_os = "linux")]
fn first_child(pid: u32) -> Option<Option<u32>> {
    // Each thread lists those it started.
    for task in std::fs::read_dir(format!("/proc/{pid}/task")).ok()? {
        let children = std::fs::read_to_string(task.ok()?.path().join("children")).ok()?;
        if let Some(child) = children.split_whitespace().next() {
            return child.parse().ok().map(Some);
        }
    }
    Some(None)
}

#[cfg(target_os = "macos")]
fn first_child(pid: u32) -> Option<Option<u32>> {
    let mut children = [0 as libc::pid_t; 16];
    // SAFETY: the buffer is writable for the length given.
    let count = unsafe {
        libc::proc_listchildpids(pid as libc::pid_t, children.as_mut_ptr().cast(), std::mem::size_of_val(&children) as libc::c_int)
    };
    match count {
        ..0 => None,
        0 => Some(None),
        1.. => Some(u32::try_from(children[0]).ok()),
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn first_child(_pid: u32) -> Option<Option<u32>> {
    None
}

#[cfg(target_os = "linux")]
fn resolve_cwd(pid: u32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
}

#[cfg(target_os = "macos")]
fn resolve_cwd(pid: u32) -> Option<PathBuf> {
    use std::mem;

    // SAFETY: proc_pidinfo is called with a valid output buffer and documented arguments.
    unsafe {
        let mut vnode_info: libc::proc_vnodepathinfo = mem::zeroed();
        let size = mem::size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
        let ret =
            libc::proc_pidinfo(pid as libc::c_int, libc::PROC_PIDVNODEPATHINFO, 0, &mut vnode_info as *mut _ as *mut libc::c_void, size);
        if ret <= 0 {
            return None;
        }
        let cstr = std::ffi::CStr::from_ptr(vnode_info.pvi_cdir.vip_path.as_ptr() as *const libc::c_char);
        let path = PathBuf::from(cstr.to_string_lossy().into_owned());
        if path.as_os_str().is_empty() {
            None
        } else {
            Some(path)
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn resolve_cwd(_pid: u32) -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use std::{
        ffi::OsString,
        time::{Duration, Instant},
    };

    use cleat_protocol::vt::{TerminalColors, VtEngineKind};
    use nix::{sys::wait::WaitStatus, unistd::Pid};

    use crate::runtime::{SessionMetadata, TerminalSize};

    #[test]
    fn exit_code_from_normal_exit() {
        let status = WaitStatus::Exited(Pid::from_raw(1), 42);
        assert_eq!(super::exit_code_from_wait_status(&status), 42);
    }

    #[test]
    fn exit_code_from_zero_exit() {
        let status = WaitStatus::Exited(Pid::from_raw(1), 0);
        assert_eq!(super::exit_code_from_wait_status(&status), 0);
    }

    #[test]
    fn exit_code_from_signal_is_128_plus_signal() {
        let status = WaitStatus::Signaled(Pid::from_raw(1), nix::sys::signal::Signal::SIGTERM, false);
        assert_eq!(super::exit_code_from_wait_status(&status), 128 + libc::SIGTERM);
    }

    #[test]
    fn child_exec_env_filters_ssh_connection_variables_before_fork() {
        let envp = super::filtered_envp_from([
            (OsString::from("PATH"), OsString::from("/bin")),
            (OsString::from("SSH_TTY"), OsString::from("/dev/ttys001")),
            (OsString::from("SSH_CONNECTION"), OsString::from("client server")),
            (OsString::from("SSH_CLIENT"), OsString::from("client")),
            (OsString::from("CLEAT_KEEP"), OsString::from("1")),
            (OsString::from("TERM"), OsString::from("vt100")),
        ])
        .expect("filtered envp");
        let entries: Vec<_> = envp.iter().map(|entry| entry.to_str().expect("utf8 env")).collect();

        assert!(entries.contains(&"PATH=/bin"));
        assert!(entries.contains(&"CLEAT_KEEP=1"));
        assert!(entries.contains(&"TERM=dumb"));
        assert!(!entries.contains(&"TERM=vt100"));
        assert!(!entries.iter().any(|entry| entry.starts_with("SSH_TTY=")));
        assert!(!entries.iter().any(|entry| entry.starts_with("SSH_CONNECTION=")));
        assert!(!entries.iter().any(|entry| entry.starts_with("SSH_CLIENT=")));
    }

    #[test]
    fn ghostty_child_environment_replaces_outer_identity_and_honors_individual_overrides() {
        let envp = super::child_envp_from(
            [
                (OsString::from("TERM"), OsString::from("xterm-kitty")),
                (OsString::from("TERM_PROGRAM"), OsString::from("kitty")),
                (OsString::from("TERM_PROGRAM_VERSION"), OsString::from("outer-version")),
                (OsString::from("COLORTERM"), OsString::from("outer-color")),
            ],
            VtEngineKind::Ghostty,
            &[("TERM".into(), "screen-256color".into())],
            None,
            None,
        )
        .unwrap();
        let entries: Vec<_> = envp.iter().map(|e| e.to_str().unwrap()).collect();
        assert!(entries.contains(&"TERM=screen-256color"));
        assert!(entries.contains(&"TERM_PROGRAM=ghostty"));
        assert!(entries.contains(&"COLORTERM=truecolor"));
        assert_eq!(entries.len(), 3, "do not retain the outer program version");
    }

    #[test]
    fn child_exec_env_uses_explicit_term_override() {
        let envp = super::child_envp_from(
            [(OsString::from("TERM"), OsString::from("vt100"))],
            VtEngineKind::Passthrough,
            &[("TERM".to_string(), "screen-256color".to_string())],
            None,
            None,
        )
        .expect("child environment");
        let entries: Vec<_> = envp.iter().map(|entry| entry.to_str().expect("utf8 env")).collect();

        assert_eq!(entries, vec!["TERM=screen-256color"]);
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn session_readiness_reports_pty_output() {
        let temp = tempfile::tempdir().expect("tempdir");
        let listener = super::SessionListener::bind(temp.path().join("socket")).expect("bind listener");
        let session = SessionMetadata {
            id: "pty-ready".to_string(),
            vt_engine: VtEngineKind::Passthrough,
            cwd: None,
            cmd: Some("sleep 0.2; printf READY; sleep 0.2".to_string()),
            argv: None,
            tags: Vec::new(),
            environment_policy: crate::runtime::ChildEnvironmentPolicy::Inherit,
            environment: Vec::new(),
            record: false,
            initial_size: TerminalSize::default(),
            colors: TerminalColors::default(),
        };
        let pty_child = super::PtyChild::spawn_with_ambient(&session, None).expect("spawn pty child");
        pty_child.set_nonblocking().expect("set pty nonblocking");
        let deadline = Instant::now() + Duration::from_secs(5);

        loop {
            let result = super::poll_session_ready(&listener, None, false, &pty_child, 100).expect("poll session ready");
            if result.pty_readable {
                // A Mac's child does not finish exiting while its output is unread.
                let mut output = [0; 16];
                let read = pty_child.read_output(&mut output).expect("read pty output");
                assert_eq!(&output[..read], b"READY");
                reap_pty_child(&pty_child, deadline);
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for PTY readiness");
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn drop_closes_master_fd_and_reaps_live_child() {
        const ISOLATED: &str = "CLEAT_TEST_ISOLATED_PTY_DROP";
        if std::env::var_os(ISOLATED).is_none() {
            // A closed fd number can immediately be reused by another test.
            // Run alone in a subprocess so F_GETFD below observes this PTY's
            // closure, not an unrelated descriptor opened by a parallel test.
            let output = std::process::Command::new(std::env::current_exe().expect("current test executable"))
                .args(["--exact", "platform::unix::tests::drop_closes_master_fd_and_reaps_live_child", "--nocapture"])
                .env(ISOLATED, "1")
                .output()
                .expect("run isolated PTY drop test");
            assert!(
                output.status.success(),
                "isolated PTY drop test failed: {}\nstdout: {}\nstderr: {}",
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr),
            );
            return;
        }

        let session = SessionMetadata {
            id: "pty-drop".to_string(),
            vt_engine: VtEngineKind::Passthrough,
            cwd: None,
            cmd: Some("sleep 5".to_string()),
            argv: None,
            tags: Vec::new(),
            environment_policy: crate::runtime::ChildEnvironmentPolicy::Inherit,
            environment: Vec::new(),
            record: false,
            initial_size: TerminalSize::default(),
            colors: TerminalColors::default(),
        };
        let pty_child = super::PtyChild::spawn_with_ambient(&session, None).expect("spawn pty child");
        let master_fd = pty_child.master_fd();
        let pid = pty_child.leader_pid() as libc::pid_t;

        // Dropping while the child is still running must close the master fd and
        // hand the reap off to the detached reaper thread.
        drop(pty_child);

        // SAFETY: fcntl with F_GETFD only queries flags for the given fd number.
        let rc = unsafe { libc::fcntl(master_fd, libc::F_GETFD) };
        let errno = std::io::Error::last_os_error().raw_os_error();
        assert_eq!(rc, -1, "master fd should be closed after drop");
        assert_eq!(errno, Some(libc::EBADF), "closed master fd should report EBADF");

        // A zombie still answers kill(pid, 0), so ESRCH proves the child was
        // actually reaped (the PTY hangup terminates it well before the sleep
        // deadline; the 10s bound also covers the sleep expiring on its own).
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            // SAFETY: kill with signal 0 only performs an existence check.
            let rc = unsafe { libc::kill(pid, 0) };
            if rc == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
                return;
            }
            assert!(Instant::now() < deadline, "dropped PtyChild left an unreaped child (pid {pid})");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    // Signalling a session whose terminal has no foreground process group
    // reaches the session's own processes and never the caller's group (#5199).
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn a_terminal_without_a_foreground_group_never_signals_the_caller() {
        use std::os::unix::process::{CommandExt, ExitStatusExt};
        const ISOLATED: &str = "CLEAT_TEST_ISOLATED_NO_FOREGROUND";
        if std::env::var_os(ISOLATED).is_none() {
            // The caller leads a group of its own, so a stray signal ends it and not the test run.
            let status = std::process::Command::new(std::env::current_exe().expect("current test executable"))
                .args(["--exact", "platform::unix::tests::a_terminal_without_a_foreground_group_never_signals_the_caller", "--nocapture"])
                .env(ISOLATED, "1")
                .process_group(0)
                .status()
                .expect("run isolated foreground test");
            assert!(status.success(), "the isolated caller ended with {status}");
            return;
        }

        // A new terminal, which no session has taken as its controlling one.
        let pty = nix::pty::openpty(None, None).expect("open pty");
        let mut leader = std::process::Command::new("sleep").arg("60").process_group(0).spawn().expect("spawn leader");
        let mut child = super::PtyChild::adopt(pty.master, leader.id(), None).expect("adopt leader");
        child.arm();
        assert_eq!(child.foreground_pgid(), None);
        assert!(child.dispatch_signal(libc::SIGTERM, crate::protocol::SignalTarget::Foreground).is_err());
        child.terminate_tree().expect("terminate tree").delivery.expect("deliver to the leader");
        assert_eq!(leader.wait().expect("wait for leader").signal(), Some(libc::SIGTERM));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn reap_pty_child(pty_child: &super::PtyChild, deadline: Instant) {
        loop {
            if pty_child.exited().expect("check child exit").is_some() {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for PTY child exit");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
