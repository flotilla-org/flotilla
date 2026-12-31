//! A helper's process on Unix: it leads a process group, which takes in what it starts.
//!
//! Its guardian, a `/bin/sh` outside that group, holds the read end of a lifeline: a pipe whose
//! write end only the owner has. When the lifeline closes, the guardian ends the group: SIGTERM,
//! then SIGKILL after [`GRACE`]. The owner closes it to stop the helper, and the system closes it
//! when the owner is gone, so a stop, a drop and an owner killed outright are one path.
//!
//! The guardian is started first, and the helper itself tells it the group, before it becomes the
//! program: an owner killed at any point between leaves nothing.

use std::{
    io::{Error, PipeWriter, Result, pipe},
    os::fd::{AsRawFd, RawFd},
    process::{ExitStatus, Stdio},
};

use tokio::{
    process::{Child, ChildStderr, ChildStdin, ChildStdout, Command},
    select,
};

use super::{GRACE, Spec, output::Reading};

/// Reads the group from the lifeline, then waits there for its end. `$1` is the grace in seconds.
const GUARDIAN: &str = r#"trap '' HUP INT QUIT TERM
read -r group || exit 0
read -r _
kill -s TERM -- "-$group" 2>/dev/null || exit 0
sleep "$1"
kill -s KILL -- "-$group" 2>/dev/null
"#;

pub(super) struct Pipes {
    pub stdin: Option<ChildStdin>,
    pub stdout: Option<ChildStdout>,
    pub stderr: Option<ChildStderr>,
}

pub(super) struct Process {
    child: Child,
    /// The child has exited and been waited for.
    exited: bool,
    group: libc::pid_t,
    guardian: Child,
    /// Dropped to end the group.
    lifeline: Option<PipeWriter>,
}

impl Process {
    pub fn start(spec: &Spec) -> Result<(Self, Pipes)> {
        // Both ends close on exec: only this process holds the write end.
        let (held, lifeline) = pipe()?;
        let guardian = Command::new("/bin/sh")
            .args(["-c", GUARDIAN, "helper-guardian", &GRACE.as_secs().to_string()])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .current_dir("/")
            .stdin(held)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .map_err(|error| Error::new(error.kind(), format!("/bin/sh, which ends it with its owner: {error}")))?;
        let mut command = spec.command();
        command.process_group(0);
        let to = lifeline.as_raw_fd();
        // SAFETY: tell_group makes only async-signal-safe calls, on a descriptor open until exec.
        unsafe { command.pre_exec(move || tell_group(to)) };
        // Where this fails, the lifeline closes and the guardian goes.
        let mut child = command.spawn()?;
        let group = child.id().and_then(|pid| libc::pid_t::try_from(pid).ok()).expect("a child just started has a pid");
        let pipes = Pipes { stdin: child.stdin.take(), stdout: child.stdout.take(), stderr: child.stderr.take() };
        Ok((Self { child, exited: false, group, guardian, lifeline: Some(lifeline) }, pipes))
    }

    pub async fn exited(&mut self) -> Result<ExitStatus> {
        let status = self.child.wait().await;
        self.exited = true;
        status
    }

    /// Ends whatever is left of the group, and returns once that has ended. No event says a group
    /// is empty, so it is looked at as the helper exits and as `reading` ends, which is when
    /// nothing holds its output; a process that holds none of it is given the whole grace.
    pub async fn end(&mut self, reading: &mut Reading<'_>) {
        while !self.gone() {
            self.lifeline = None;
            let unread = !reading.done;
            select! {
                _ = self.child.wait(), if !self.exited => self.exited = true,
                () = reading.finish(), if unread => {}
                // It has killed the group, or was itself killed.
                _ = self.guardian.wait() => {
                    // SAFETY: killpg takes only integers.
                    unsafe { libc::killpg(self.group, libc::SIGKILL) };
                    break;
                }
            }
        }
        let _ = self.guardian.kill().await;
        let _ = self.child.wait().await;
    }

    /// Whether the group is empty. While it has members its ID can name no other.
    fn gone(&self) -> bool {
        // SAFETY: killpg takes only integers; signal 0 only asks.
        self.exited && unsafe { libc::killpg(self.group, 0) } != 0
    }
}

/// Writes this process's ID, which is its group's, to the guardian. It runs between fork and
/// exec, so it neither allocates nor locks.
fn tell_group(to: RawFd) -> Result<()> {
    let mut line = [b'\n'; 12];
    let mut from = line.len() - 1;
    // SAFETY: getpid has no preconditions.
    let mut pid = unsafe { libc::getpid() };
    while pid > 0 {
        from -= 1;
        line[from] = b'0' + (pid % 10) as u8;
        pid /= 10;
    }
    let line = &line[from..];
    // SAFETY: the buffer is valid for its length. A line this short is written whole.
    if unsafe { libc::write(to, line.as_ptr().cast(), line.len()) } == line.len() as isize { Ok(()) } else { Err(Error::last_os_error()) }
}
