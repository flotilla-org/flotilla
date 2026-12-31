//! A helper's process on Unix: it leads a process group, which takes in what it starts.
//!
//! Its guardian, a `/bin/sh` outside that group, holds the read end of a lifeline: a pipe whose
//! write end only the owner has. When the lifeline closes, the guardian ends the group: SIGTERM,
//! then SIGKILL to what is left after [`GRACE`]. The owner closes it to stop the helper, and the system closes it
//! when the owner is gone, so a stop, a drop and an owner killed outright are one path.
//!
//! The guardian is started first, and the helper itself tells it the group, before it becomes the
//! program: an owner killed at any point between leaves nothing. Only a guardian killed before its
//! owner leaves the group; [`end_left`] ends that.

use std::{
    io::{Error, PipeWriter, Result, pipe},
    os::fd::{AsRawFd, RawFd},
    process::{ExitStatus, Stdio},
    time::Duration,
};

use tokio::{
    process::{Child, ChildStderr, ChildStdin, ChildStdout, Command},
    select,
    time::{Instant, sleep},
};

use super::{GRACE, Spec, output::Reading};

/// Reads the group from the lifeline, then waits there for its end. `$1` is the grace in tenths of a
/// second, the longest it stays once the group has ended.
const GUARDIAN: &str = r#"trap '' HUP INT QUIT TERM
read -r group || exit 0
read -r _
kill -s TERM -- "-$group" 2>/dev/null || exit 0
while [ "$1" -gt 0 ]; do
    # A sleep of whole seconds alone waits out the grace at once.
    sleep 0.1 2>/dev/null || { sleep "$(($1 / 10))"; set -- 1; }
    kill -s 0 -- "-$group" 2>/dev/null || exit 0
    set -- "$(($1 - 1))"
done
kill -s KILL -- "-$group" 2>/dev/null
"#;

/// How often [`end_left`] looks whether the group has ended.
const LOOK: Duration = Duration::from_millis(20);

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
            .args(["-c", GUARDIAN, "helper-guardian", &(GRACE.as_millis() / 100).to_string()])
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
                // The group is empty or it has killed it, or it was itself killed.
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

/// See [`super::end_left`].
pub(super) async fn end_left(pid: libc::pid_t) -> Result<()> {
    // SAFETY: these take only integers.
    let (group, own) = unsafe { (libc::getpgid(pid), libc::getpgrp()) };
    if group < 0 {
        return ended(Error::last_os_error());
    }
    if group <= 1 || group == own {
        return Err(Error::other(format!("process {pid} is in process group {group}, which is no helper's")));
    }
    for signal in [libc::SIGTERM, libc::SIGKILL] {
        // SAFETY: killpg takes only integers.
        if unsafe { libc::killpg(group, signal) } != 0 {
            return ended(Error::last_os_error());
        }
        // They are no children of this process, so no event says that they have ended.
        let asked = Instant::now();
        while asked.elapsed() < GRACE {
            // SAFETY: as above; signal 0 only asks.
            if unsafe { libc::killpg(group, 0) } != 0 {
                return Ok(());
            }
            sleep(LOOK).await;
        }
    }
    // Killed: what the group still has is dead, and waits for its parent to read its exit.
    Ok(())
}

/// A process that is not there has ended.
fn ended(error: Error) -> Result<()> {
    if error.raw_os_error() == Some(libc::ESRCH) { Ok(()) } else { Err(error) }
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
