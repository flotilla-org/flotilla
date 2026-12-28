//! Best-effort exit observation. Register before the source releases its child.
//! These blocking helpers belong on workers. Observation never reaps a child.
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::{io, os::unix::process::ExitStatusExt, process::ExitStatus, time::Duration};

#[cfg(target_os = "linux")]
pub fn pidfd_open(pid: u32) -> io::Result<OwnedFd> {
    if pid == 0 || pid > i32::MAX as u32 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid child pid"));
    }
    // SAFETY: pidfd_open takes scalar arguments and returns a new owned fd.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(fd as i32) })
}

/// How long an ended program may stay unreaped before its status is unknown.
#[cfg(target_os = "linux")]
const UNREAPED_GRACE: Duration = Duration::from_secs(1);

/// `struct pidfd_info` as first published; the kernel fills what fits.
#[cfg(target_os = "linux")]
#[repr(C)]
#[derive(Default)]
struct PidfdInfo {
    mask: u64,
    cgroup_id: u64,
    pid: u32,
    tgid: u32,
    ppid: u32,
    ids: [u32; 8],
    exit_code: i32,
}

/// The wait status of a reaped program, from a kernel that keeps it.
#[cfg(target_os = "linux")]
fn exit_status(pidfd: &OwnedFd) -> Option<ExitStatus> {
    const PIDFD_INFO_EXIT: u64 = 1 << 3;
    // _IOWR(0xff, 11, struct pidfd_info), which libc does not define.
    const PIDFD_GET_INFO: libc::Ioctl = ((3 << 30) | ((std::mem::size_of::<PidfdInfo>() as u32) << 16) | (0xff << 8) | 11) as libc::Ioctl;
    let mut info = PidfdInfo { mask: PIDFD_INFO_EXIT, ..Default::default() };
    // SAFETY: the request carries the size of the live structure it writes to.
    let result = unsafe { libc::ioctl(pidfd.as_raw_fd(), PIDFD_GET_INFO, &mut info) };
    (result == 0 && info.mask & PIDFD_INFO_EXIT != 0).then(|| ExitStatus::from_raw(info.exit_code))
}

pub struct ChildObserver {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fd: OwnedFd,
    /// When the exit was first seen.
    #[cfg(target_os = "linux")]
    ended: std::sync::OnceLock<std::time::Instant>,
}
impl ChildObserver {
    pub fn new(pid: u32) -> io::Result<Self> {
        if pid == 0 || pid > i32::MAX as u32 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid child pid"));
        }
        #[cfg(target_os = "linux")]
        {
            Ok(Self::from_pidfd(pidfd_open(pid)?))
        }
        #[cfg(target_os = "macos")]
        {
            // SAFETY: kqueue has no arguments and returns a new owned fd.
            let raw = unsafe { libc::kqueue() };
            if raw < 0 {
                return Err(io::Error::last_os_error());
            }
            let fd = unsafe { OwnedFd::from_raw_fd(raw) };
            // SAFETY: fcntl sets a descriptor-local flag on our owned fd.
            if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
                return Err(io::Error::last_os_error());
            }
            let mut event = libc::kevent {
                ident: pid as _,
                filter: libc::EVFILT_PROC,
                flags: libc::EV_ADD | libc::EV_ONESHOT,
                fflags: libc::NOTE_EXIT | libc::NOTE_EXITSTATUS,
                data: 0,
                udata: std::ptr::null_mut(),
            };
            // SAFETY: event is a live kevent and no output array is requested.
            let register =
                |event: &libc::kevent| unsafe { libc::kevent(fd.as_raw_fd(), event, 1, std::ptr::null_mut(), 0, std::ptr::null()) };
            if register(&event) < 0 {
                let err = io::Error::last_os_error();
                if !matches!(err.raw_os_error(), Some(libc::EACCES | libc::EPERM)) {
                    return Err(err);
                }
                // Non-children may permit exit notification but deny status.
                event.fflags = libc::NOTE_EXIT;
                if register(&event) < 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(Self { fd })
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            Err(io::Error::new(io::ErrorKind::Unsupported, "child observation unavailable"))
        }
    }

    /// Adopt a transferred pidfd, preserving process identity across PID reuse.
    #[cfg(target_os = "linux")]
    pub fn from_pidfd(fd: OwnedFd) -> Self {
        Self { fd, ended: Default::default() }
    }

    /// Whether the pidfd reports `event` within `timeout`.
    #[cfg(target_os = "linux")]
    fn poll(&self, event: libc::c_short, timeout: Duration) -> io::Result<bool> {
        // A hang-up is reported whatever is asked for.
        let events = if event == libc::POLLHUP { 0 } else { event };
        let mut poll = libc::pollfd { fd: self.fd.as_raw_fd(), events, revents: 0 };
        // SAFETY: poll points to one initialized pollfd.
        if unsafe { libc::poll(&mut poll, 1, timeout.as_millis().min(i32::MAX as u128) as i32) } < 0 {
            return Err(io::Error::last_os_error());
        }
        if poll.revents & libc::POLLNVAL != 0 {
            return Err(io::Error::from_raw_os_error(libc::EBADF));
        }
        Ok(poll.revents & (event | libc::POLLHUP) != 0)
    }

    /// Whether the process ends within `timeout`, reaped or not.
    pub(crate) fn exits_within(&self, timeout: Duration) -> bool {
        #[cfg(target_os = "linux")]
        return loop {
            match self.poll(libc::POLLIN, timeout) {
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                ended => break ended.unwrap_or(false),
            }
        };
        #[cfg(not(target_os = "linux"))]
        self.wait(timeout.min(Duration::from_secs(u32::MAX.into()))).is_ok()
    }

    /// Wait for the exit. `None` means the program ended but its status cannot
    /// be read; a timeout is a distinct error.
    ///
    /// On Linux any holder of a pidfd can read the status, parent or not, once
    /// the parent (or init) has reaped the program (6.15 and later). Reaping is
    /// signalled as a hang-up, so between the exit and the reaping this reports
    /// a timeout, until [`UNREAPED_GRACE`] has passed.
    pub fn wait(&self, timeout: Duration) -> io::Result<Option<ExitStatus>> {
        #[cfg(target_os = "linux")]
        {
            let deadline = std::time::Instant::now() + timeout;
            let pending = || io::Error::new(io::ErrorKind::TimedOut, "child still running");
            if !self.poll(libc::POLLIN, timeout)? {
                return Err(pending());
            }
            let ended = *self.ended.get_or_init(std::time::Instant::now);
            if !self.poll(libc::POLLHUP, deadline.saturating_duration_since(std::time::Instant::now()))? {
                // An older kernel never reports the hang-up, and an init that
                // does not reap never causes one.
                return if ended.elapsed() < UNREAPED_GRACE { Err(pending()) } else { Ok(None) };
            }
            Ok(exit_status(&self.fd))
        }
        #[cfg(target_os = "macos")]
        {
            let duration = libc::timespec { tv_sec: timeout.as_secs().min(i64::MAX as u64) as _, tv_nsec: timeout.subsec_nanos() as _ };
            // SAFETY: kevent initializes the single output event.
            let mut event: libc::kevent = unsafe { std::mem::zeroed() };
            let result = unsafe { libc::kevent(self.fd.as_raw_fd(), std::ptr::null(), 0, &mut event, 1, &duration) };
            if result < 0 {
                return Err(io::Error::last_os_error());
            }
            if result == 0 {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "child still running"));
            }
            if event.flags & libc::EV_ERROR != 0 {
                return Err(io::Error::from_raw_os_error(event.data as i32));
            }
            Ok((event.fflags & libc::NOTE_EXITSTATUS != 0).then(|| ExitStatus::from_raw(event.data as i32)))
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = timeout;
            Ok(None)
        }
    }
}
