//! The terminal viewer's child: a client process that holds this terminal while it runs, ended when
//! what it views ends, or when this process is told to end. However it ends, the terminal is left as
//! it was found.

use std::process::Stdio;

/// A running viewer client. Dropping it ends it, puts the terminal back, and then, if a signal told
/// this process to end meanwhile, ends this process by that signal.
pub struct ChildSeat {
    child: tokio::process::Child,
    program: String,
    #[cfg(unix)]
    found: Option<unix_terminal::Found>,
    // Dropped last of these: it may end the process.
    #[cfg(unix)]
    signals: told::Signals,
    #[cfg(windows)]
    _console: windows_console::Raw,
}

impl ChildSeat {
    /// Starts `program` with `args`, the terminal its.
    pub fn spawn(program: &str, args: &[String]) -> Result<Self, String> {
        #[cfg(windows)]
        let console = windows_console::Raw::enter()?;
        // Held before the spawn, so that no signal ends this process and leaves the child.
        #[cfg(unix)]
        let signals = told::Signals::hold().map_err(|error| format!("could not watch for signals: {error}"))?;
        #[cfg(unix)]
        let found = Some(unix_terminal::Found::now());
        let child = tokio::process::Command::new(program)
            .args(args)
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| format!("could not start {program}: {error}"))?;
        Ok(Self {
            child,
            program: program.to_owned(),
            #[cfg(unix)]
            found,
            #[cfg(unix)]
            signals,
            #[cfg(windows)]
            _console: console,
        })
    }

    /// Its exit status once it ends; none when a signal ended it, or told this process to end.
    pub async fn wait(&mut self) -> Result<Option<i32>, String> {
        #[cfg(unix)]
        let told = self.signals.told();
        #[cfg(not(unix))]
        let told = std::future::pending::<()>();
        tokio::select! {
            status = self.child.wait() => match status {
                Ok(status) => Ok(status.code()),
                Err(error) => Err(format!("could not wait for {}: {error}", self.program)),
            },
            () = told => Ok(None),
        }
    }

    /// Kills it, waits for it to go, and puts the terminal back, as it cannot.
    pub async fn stop(&mut self) {
        #[cfg(unix)]
        let killed = self.runs();
        let _ = self.child.kill().await;
        #[cfg(unix)]
        self.put_back(killed);
    }

    #[cfg(unix)]
    fn runs(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    #[cfg(unix)]
    fn put_back(&mut self, killed: bool) {
        if let Some(found) = self.found.take() {
            found.put_back(killed);
        }
    }
}

// Windows kills it as `child` is dropped.
#[cfg(unix)]
impl Drop for ChildSeat {
    fn drop(&mut self) {
        let killed = self.runs();
        if let Some(pid) = self.child.id().filter(|_| killed) {
            let _ = self.child.start_kill();
            // SAFETY: the pid is our child's, not yet waited for, and is left so for `child` to reap.
            unsafe {
                let mut gone = std::mem::zeroed();
                while libc::waitid(libc::P_PID, pid as libc::id_t, &mut gone, libc::WEXITED | libc::WNOWAIT) != 0
                    && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
                {}
            }
            let _ = self.child.try_wait();
        }
        self.put_back(killed);
    }
}

// Windows ENABLE_PROCESSED_INPUT, ENABLE_LINE_INPUT and ENABLE_ECHO_INPUT
// occupy bits 0..2. Preserve window/VT input and every other console flag.
#[cfg(any(windows, test))]
fn raw_input_mode(mode: u32) -> u32 {
    #[cfg(windows)]
    let cooked_input = windows_console::COOKED_INPUT;
    // Portable tests exercise the documented Windows flag layout without
    // linking console APIs on Unix.
    #[cfg(all(test, not(windows)))]
    let cooked_input = 0x0007;
    mode & !cooked_input
}

#[cfg(windows)]
mod windows_console {
    use windows_sys::Win32::{
        Foundation::{HANDLE, INVALID_HANDLE_VALUE},
        System::Console::{
            GetConsoleMode, GetStdHandle, SetConsoleMode, ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, ENABLE_PROCESSED_INPUT, STD_INPUT_HANDLE,
            STD_OUTPUT_HANDLE,
        },
    };

    pub(super) const COOKED_INPUT: u32 = ENABLE_PROCESSED_INPUT | ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT;
    const _: () = assert!(COOKED_INPUT == 0x0007);

    pub(super) struct Modes {
        input: HANDLE,
        output: HANDLE,
        input_mode: u32,
        // Native SSH inherits this handle and may change its console mode;
        // restore the captured output state even though we only alter input.
        output_mode: u32,
    }

    pub(super) fn enter() -> Result<Modes, String> {
        // The foreground CLI has not entered dashboard mouse/raw modes.
        // Capture its console state before handing the terminal to the child.
        // SAFETY: standard handles are borrowed for the child lifetime; mode
        // pointers refer to live u32s. No handle is closed by this module.
        unsafe {
            let input = GetStdHandle(STD_INPUT_HANDLE);
            let output = GetStdHandle(STD_OUTPUT_HANDLE);
            if input.is_null() || output.is_null() || input == INVALID_HANDLE_VALUE || output == INVALID_HANDLE_VALUE {
                return Err("attach requires Windows console input and output; missing or invalid standard handle".into());
            }
            let mut input_mode = 0;
            let mut output_mode = 0;
            if GetConsoleMode(input, &mut input_mode) == 0 || GetConsoleMode(output, &mut output_mode) == 0 {
                return Err(format!(
                    "attach requires Windows console input and output (redirected handles are unsupported): {}",
                    std::io::Error::last_os_error()
                ));
            }
            let modes = Modes { input, output, input_mode, output_mode };
            let raw = super::raw_input_mode(input_mode);
            if SetConsoleMode(input, raw) == 0 {
                let error = std::io::Error::last_os_error();
                restore(modes);
                return Err(format!("could not enter raw terminal mode: {error}"));
            }
            Ok(modes)
        }
    }

    /// Raw console input for as long as it is held.
    pub(super) struct Raw(Option<Modes>);

    impl Raw {
        pub(super) fn enter() -> Result<Self, String> {
            enter().map(|modes| Self(Some(modes)))
        }
    }

    impl Drop for Raw {
        fn drop(&mut self) {
            if let Some(modes) = self.0.take() {
                restore(modes);
            }
        }
    }

    pub(super) fn restore(modes: Modes) {
        // SAFETY: these are the borrowed standard handles captured by enter.
        unsafe {
            if SetConsoleMode(modes.input, modes.input_mode) == 0 {
                tracing::warn!(error = %std::io::Error::last_os_error(), "failed to restore console input mode");
            }
            if SetConsoleMode(modes.output, modes.output_mode) == 0 {
                tracing::warn!(error = %std::io::Error::last_os_error(), "failed to restore console output mode");
            }
        }
    }
}

#[cfg(unix)]
mod unix_terminal {
    use std::os::fd::RawFd;

    /// What a client killed as it drew leaves on: images, synchronised output, mouse, paste and focus
    /// reports, the keyboard protocol, a scroll region, colours, a hidden cursor, the other screen.
    const RESET: &[u8] = b"\x1b_Ga=d,d=A,q=2;\x1b\\\x1b[?2026l\x1b[?1l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?1016l\x1b[?2004l\x1b[?1004l\x1b[<u\x1b[r\x1b[0m\x1b[?25h\x1b[?1049l";

    /// This process's terminal, as it was found.
    pub struct Found(Option<libc::termios>);

    impl Found {
        /// Its modes now; none when the input is no terminal, though the output may be one.
        pub fn now() -> Self {
            // SAFETY: termios is plain data the call fills.
            unsafe {
                let mut modes = std::mem::zeroed();
                Self((libc::tcgetattr(libc::STDIN_FILENO, &mut modes) == 0).then_some(modes))
            }
        }

        /// Puts it back, if a client left it changed: one changes its modes before it draws. Without
        /// modes to go by, one `killed` is taken to have drawn. It waits for nothing, as nobody may be
        /// reading the terminal.
        pub fn put_back(self, killed: bool) {
            let changed = match (&self.0, Self::now().0) {
                (Some(found), Some(now)) => *found != now,
                (Some(_), None) => false,
                (None, _) => killed,
            };
            if !changed {
                return;
            }
            // SAFETY: plain calls on our standard descriptors, over live data. Changing a terminal
            // from its background would stop this process, unless it ignores the signal.
            unsafe {
                let background = libc::signal(libc::SIGTTOU, libc::SIG_IGN);
                if libc::isatty(libc::STDOUT_FILENO) == 1 && writable(libc::STDOUT_FILENO) {
                    libc::write(libc::STDOUT_FILENO, RESET.as_ptr().cast(), RESET.len());
                }
                if let Some(found) = &self.0 {
                    // The terminal's answers to the client are nobody's input.
                    libc::tcflush(libc::STDIN_FILENO, libc::TCIFLUSH);
                    libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, found);
                }
                libc::signal(libc::SIGTTOU, background);
            }
        }
    }

    fn writable(fd: RawFd) -> bool {
        let mut polled = libc::pollfd { fd, events: libc::POLLOUT, revents: 0 };
        // SAFETY: one live pollfd, and no wait.
        unsafe { libc::poll(&mut polled, 1, 0) == 1 && polled.revents & libc::POLLOUT != 0 }
    }
}

/// How this process is told to end while it views a terminal.
#[cfg(unix)]
pub mod told {
    use std::{
        io,
        os::fd::{IntoRawFd, RawFd},
        sync::{
            atomic::{AtomicI32, Ordering},
            Mutex, MutexGuard, PoisonError,
        },
        time::{Duration, Instant},
    };

    use tokio::{io::AsyncReadExt, net::UnixStream};

    const SIGNALS: [libc::c_int; 4] = [libc::SIGTERM, libc::SIGHUP, libc::SIGINT, libc::SIGQUIT];

    /// The signal received while they are held, and where to say so.
    static RECEIVED: AtomicI32 = AtomicI32::new(0);
    static WAKE: AtomicI32 = AtomicI32::new(-1);
    /// The handlers are the process's, so signals are held once at a time.
    static HELD: Mutex<()> = Mutex::new(());

    extern "C" fn receive(signal: libc::c_int) {
        RECEIVED.store(signal, Ordering::SeqCst);
        // SAFETY: write is async-signal-safe, and the descriptor is open while the handler is set.
        unsafe { libc::write(WAKE.load(Ordering::SeqCst), [0u8].as_ptr().cast(), 1) };
    }

    /// The signals that tell this process to end, held back while it has a client to end first. Once
    /// they are let go, one received meanwhile has its own effect.
    pub(super) struct Signals {
        previous: [libc::sighandler_t; SIGNALS.len()],
        received: UnixStream,
        _held: MutexGuard<'static, ()>,
    }

    impl Signals {
        pub fn hold() -> io::Result<Self> {
            let held = HELD.lock().unwrap_or_else(PoisonError::into_inner);
            let (received, wake) = std::os::unix::net::UnixStream::pair()?;
            received.set_nonblocking(true)?;
            wake.set_nonblocking(true)?;
            let received = UnixStream::from_std(received)?;
            RECEIVED.store(0, Ordering::SeqCst);
            WAKE.store(wake.into_raw_fd(), Ordering::SeqCst);
            // SAFETY: the handler only calls what a handler may.
            let previous = SIGNALS.map(|signal| unsafe {
                let previous = libc::signal(signal, receive as extern "C" fn(libc::c_int) as libc::sighandler_t);
                // One this process was started to ignore, as under `nohup`, stays ignored.
                if previous == libc::SIG_IGN {
                    libc::signal(signal, libc::SIG_IGN);
                }
                previous
            });
            Ok(Self { previous, received, _held: held })
        }

        /// Resolves once one is received.
        pub async fn told(&mut self) {
            let _ = self.received.read(&mut [0]).await;
        }
    }

    impl Drop for Signals {
        fn drop(&mut self) {
            for (previous, signal) in self.previous.iter().zip(SIGNALS) {
                // SAFETY: restoring the handlers found.
                unsafe { libc::signal(signal, *previous) };
            }
            // SAFETY: the descriptor is ours, and no handler uses it any more.
            unsafe { libc::close(WAKE.swap(-1, Ordering::SeqCst)) };
            let received = RECEIVED.load(Ordering::SeqCst);
            if received != 0 {
                // SAFETY: a signal to this process.
                unsafe { libc::raise(received) };
            }
        }
    }

    /// How long a client that has read a closed input to its end has to deal with it and end by itself.
    const READ_OUT: Duration = Duration::from_millis(500);

    /// Resolves once this process's input closes: its terminal went away, or the last writer of its
    /// pipe or socket did, and what they wrote was read or has waited `unread_kept`. An input with
    /// no other end, as a file, does not close.
    pub async fn input_closed(unread_kept: Duration) {
        let (closed, told) = tokio::sync::oneshot::channel();
        // A thread, since reading the input is the client's alone, and the runtime's own watch
        // refuses some inputs. It goes with the process.
        std::thread::spawn(move || {
            if hung_up(libc::STDIN_FILENO, unread_kept) {
                let _ = closed.send(());
            }
        });
        if told.await.is_err() {
            std::future::pending::<()>().await;
        }
    }

    /// Waits until `input`'s other end closes; false when that cannot be told of it.
    fn hung_up(input: RawFd, unread_kept: Duration) -> bool {
        if !other_end_closed(input) {
            return false;
        }
        // SAFETY: a plain question of a descriptor.
        if unsafe { libc::isatty(input) } == 0 {
            let closed = Instant::now();
            while unread(input) && closed.elapsed() < unread_kept {
                std::thread::sleep(Duration::from_millis(50));
            }
            std::thread::sleep(READ_OUT);
        }
        true
    }

    #[cfg(not(target_vendor = "apple"))]
    fn other_end_closed(input: RawFd) -> bool {
        #[cfg(target_os = "linux")]
        let events = libc::POLLRDHUP;
        #[cfg(not(target_os = "linux"))]
        let events = 0;
        let mut polled = libc::pollfd { fd: input, events, revents: 0 };
        // SAFETY: one live pollfd.
        while unsafe { libc::poll(&mut polled, 1, -1) } < 0 {
            if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                return false;
            }
        }
        polled.revents & libc::POLLNVAL == 0
    }

    /// Apple's poll says nothing of a hang-up it was not asked for, and asked, wakes for input too.
    #[cfg(target_vendor = "apple")]
    fn other_end_closed(input: RawFd) -> bool {
        // SAFETY: kevent is plain data; the queue is ours, and each pointer is to one live event.
        unsafe {
            let queue = libc::kqueue();
            let mut event: libc::kevent = std::mem::zeroed();
            event.ident = input as libc::uintptr_t;
            event.filter = libc::EVFILT_READ;
            // Each arrival of input wakes it once, read or not.
            event.flags = libc::EV_ADD | libc::EV_CLEAR;
            let mut watched = libc::kevent(queue, &event, 1, std::ptr::null_mut(), 0, std::ptr::null()) == 0;
            while watched {
                let woken = libc::kevent(queue, std::ptr::null(), 0, &mut event, 1, std::ptr::null());
                if woken == 1 && event.flags & libc::EV_EOF != 0 {
                    break;
                }
                watched = woken >= 0 || io::Error::last_os_error().kind() == io::ErrorKind::Interrupted;
            }
            libc::close(queue);
            watched
        }
    }

    fn unread(input: RawFd) -> bool {
        let mut bytes: libc::c_int = 0;
        // SAFETY: the call fills one int.
        unsafe { libc::ioctl(input, libc::FIONREAD, &mut bytes) == 0 && bytes > 0 }
    }
}

/// Windows ends a console's processes with it.
#[cfg(not(unix))]
pub mod told {
    pub async fn input_closed(_unread_kept: std::time::Duration) {
        std::future::pending().await
    }
}

#[cfg(test)]
mod tests {
    // Raw input disables processing, line buffering and echo, while preserving
    // every unrelated flag (including window and VT input for native SSH).
    // Exhaust all ten documented input-mode bits and the u32 maximum boundary.
    #[test]
    fn raw_input_preserves_unrelated_console_flags() {
        for mode in (0..=0x03ff).chain([u32::MAX]) {
            let raw = super::raw_input_mode(mode);
            assert_eq!(raw & 0x0007, 0);
            assert_eq!(raw & !0x0007, mode & !0x0007);
        }
    }
}
