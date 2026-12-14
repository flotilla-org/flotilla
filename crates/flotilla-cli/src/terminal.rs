//! The terminal viewer's child: a client process that holds this terminal while it runs, killed
//! when what it views ends. Termination requests sent to this process alone reach it.

use std::process::Stdio;

/// A running viewer client.
pub struct ChildSeat {
    child: tokio::process::Child,
    program: String,
    #[cfg(unix)]
    forward: signal_forward::Guard,
    #[cfg(windows)]
    _console: windows_console::Raw,
}

impl ChildSeat {
    /// Starts `program` with `args`, the terminal its.
    pub fn spawn(program: &str, args: &[String]) -> Result<Self, String> {
        #[cfg(windows)]
        let console = windows_console::Raw::enter()?;
        // Installed before the spawn so no signal can take the default action in between; until
        // the child exists the handler only records them, and they are honoured once it does.
        #[cfg(unix)]
        let forward = signal_forward::install();
        let child = tokio::process::Command::new(program)
            .args(args)
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| format!("could not start {program}: {error}"))?;
        #[cfg(unix)]
        if let Some(pid) = child.id() {
            forward.child(pid);
        }
        Ok(Self {
            child,
            program: program.to_owned(),
            #[cfg(unix)]
            forward,
            #[cfg(windows)]
            _console: console,
        })
    }

    /// Its exit status once it ends; none when a termination request ended it, whatever status
    /// it then chose.
    pub async fn wait(&mut self) -> Result<Option<i32>, String> {
        let status = self.child.wait().await.map_err(|error| format!("could not wait for {}: {error}", self.program))?;
        #[cfg(unix)]
        if self.forward.terminated() {
            return Ok(None);
        }
        Ok(status.code())
    }

    /// Ends it and waits for it to go.
    pub async fn kill(&mut self) {
        let _ = self.child.kill().await;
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
mod signal_forward {
    use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

    static CHILD: AtomicI32 = AtomicI32::new(0);
    const SIGNALS: [libc::c_int; 2] = [libc::SIGTERM, libc::SIGHUP];

    static TERMINATED: AtomicBool = AtomicBool::new(false);

    extern "C" fn forward(signal: libc::c_int) {
        TERMINATED.store(true, Ordering::SeqCst);
        let pid = CHILD.load(Ordering::SeqCst);
        if pid > 0 {
            // SAFETY: kill is async-signal-safe; the pid is our live child's.
            unsafe { libc::kill(pid, signal) };
        }
    }

    /// The handler state is process-global, so only one attach child may be
    /// supervised at a time: a guard holds `SUPERVISING` until it is dropped.
    pub struct Guard([libc::sighandler_t; 2], #[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

    static SUPERVISING: std::sync::Mutex<()> = std::sync::Mutex::new(());

    impl Guard {
        pub fn terminated(&self) -> bool {
            TERMINATED.load(Ordering::SeqCst)
        }

        pub fn child(&self, pid: u32) {
            CHILD.store(pid as i32, Ordering::SeqCst);
            // A request that arrived before the child existed is honoured now.
            if TERMINATED.load(Ordering::SeqCst) {
                // SAFETY: the pid is our live child's.
                unsafe { libc::kill(pid as i32, libc::SIGTERM) };
            }
        }
    }

    pub fn install() -> Guard {
        let supervising = SUPERVISING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        CHILD.store(0, Ordering::SeqCst);
        TERMINATED.store(false, Ordering::SeqCst);
        let mut previous = [libc::SIG_DFL; 2];
        for (slot, signal) in previous.iter_mut().zip(SIGNALS) {
            // SAFETY: installing a handler that only calls async-signal-safe kill.
            *slot = unsafe { libc::signal(signal, forward as extern "C" fn(libc::c_int) as libc::sighandler_t) };
        }
        Guard(previous, supervising)
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            CHILD.store(0, Ordering::SeqCst);
            for (previous, signal) in self.0.iter().zip(SIGNALS) {
                // SAFETY: restoring the handlers saved in `self.0`.
                unsafe { libc::signal(signal, *previous) };
            }
        }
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

    #[cfg(unix)]
    #[tokio::test]
    async fn termination_sent_to_the_parent_reaches_the_attach_child() {
        let dir = tempfile::tempdir().expect("tempdir");
        let marker = dir.path().join("terminated");
        let ready = dir.path().join("ready");
        let args: Vec<String> = [
            "-c",
            "trap 'touch \"$1\"; exit 7' TERM; touch \"$2\"; while :; do sleep 0.05; done",
            "sh",
            marker.to_str().expect("marker path"),
            ready.to_str().expect("ready path"),
        ]
        .map(String::from)
        .into();
        let waiting_for = ready.clone();
        // The child is a real subprocess; poll its marker file on a real thread.
        std::thread::spawn(move || {
            // Signal only once the child has its trap in place.
            while !waiting_for.exists() {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            // SAFETY: signalling our own process; the forwarding handler is installed.
            unsafe { libc::kill(libc::getpid(), libc::SIGTERM) };
        });
        // A termination request ends the attach even though the child chose a status.
        let mut seat = super::ChildSeat::spawn("sh", &args).expect("the child starts");
        assert_eq!(seat.wait().await.expect("the child is waited for"), None);
        assert!(marker.exists(), "the child received the forwarded SIGTERM");
    }
}
