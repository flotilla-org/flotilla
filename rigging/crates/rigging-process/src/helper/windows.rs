//! A helper's process on Windows: it runs in a job, which takes in what it starts.
//!
//! The job ends everything in it when its last handle closes, and only the owner has one: a stop
//! terminates the job, and the system closes the handle when the owner is gone. The helper is
//! started suspended and joins the job before it runs, so it starts nothing outside it.
//!
//! Windows has no SIGTERM. A helper whose stdin the owner holds is asked by the owner closing
//! that, and has [`GRACE`] to exit; any other is ended at once.

use std::{
    io::{Error, Result},
    mem::{size_of, zeroed},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    process::ExitStatus,
    ptr::null,
};

use tokio::{
    process::{Child, ChildStderr, ChildStdin, ChildStdout},
    time::timeout,
};
use windows_sys::Win32::{
    Foundation::INVALID_HANDLE_VALUE,
    System::{
        Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next},
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
        },
        Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED, OpenThread, ResumeThread, THREAD_SUSPEND_RESUME},
    },
};

use super::{GRACE, Spec, output::Reading};

pub(super) struct Pipes {
    pub stdin: Option<ChildStdin>,
    pub stdout: Option<ChildStdout>,
    pub stderr: Option<ChildStderr>,
}

pub(super) struct Process {
    child: Child,
    exited: bool,
    job: OwnedHandle,
    /// Its stdin is the owner's, so closing that asks it to end.
    asked_by_stdin: bool,
}

impl Process {
    pub fn start(spec: &Spec) -> Result<(Self, Pipes)> {
        let job = job()?;
        // Until it is in the job, dropping it ends it.
        let mut child = spec.command().creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED).kill_on_drop(true).spawn()?;
        let process = child.raw_handle().ok_or_else(|| Error::other("it ended as it started"))?;
        // SAFETY: both handles are live; the job keeps no reference to the process's.
        check(unsafe { AssignProcessToJobObject(job.as_raw_handle(), process) })?;
        resume(child.id().ok_or_else(|| Error::other("it ended as it started"))?)?;
        let pipes = Pipes { stdin: child.stdin.take(), stdout: child.stdout.take(), stderr: child.stderr.take() };
        Ok((Self { child, exited: false, job, asked_by_stdin: spec.stdin }, pipes))
    }

    pub async fn exited(&mut self) -> Result<ExitStatus> {
        let status = self.child.wait().await;
        self.exited = true;
        status
    }

    /// Ends whatever is left in the job.
    pub async fn end(&mut self, _: &mut Reading<'_>) {
        if self.asked_by_stdin && !self.exited {
            let _ = timeout(GRACE, self.child.wait()).await;
        }
        // SAFETY: the job's handle is live. This fails only where nothing is left to end.
        unsafe { TerminateJobObject(self.job.as_raw_handle(), 1) };
        let _ = self.child.wait().await;
    }
}

fn check(result: i32) -> Result<()> {
    if result == 0 { Err(Error::last_os_error()) } else { Ok(()) }
}

/// A job that ends what is in it when its last handle closes.
fn job() -> Result<OwnedHandle> {
    // SAFETY: an unnamed job with default security, whose handle no child inherits.
    let job = unsafe { CreateJobObjectW(null(), null()) };
    if job.is_null() {
        return Err(Error::last_os_error());
    }
    // SAFETY: the handle was just made, and nothing else owns it.
    let job = unsafe { OwnedHandle::from_raw_handle(job) };
    // SAFETY: a zeroed limit structure is valid; only the flag is set.
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let size = size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
    // SAFETY: `limits` is the structure this information class names, of its own size.
    check(unsafe { SetInformationJobObject(job.as_raw_handle(), JobObjectExtendedLimitInformation, (&raw const limits).cast(), size) })?;
    Ok(job)
}

/// Lets a process started suspended run. Its one thread is found by the process's ID, as the
/// standard library keeps no handle to it.
fn resume(process: u32) -> Result<()> {
    // SAFETY: a snapshot of every thread takes no process.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(Error::last_os_error());
    }
    // SAFETY: the handle was just made, and nothing else owns it.
    let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
    let mut entry = THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..Default::default() };
    // SAFETY: the snapshot is live, and `entry` is of the size it says.
    let mut found = unsafe { Thread32First(snapshot.as_raw_handle(), &mut entry) };
    while found != 0 {
        if entry.th32OwnerProcessID == process {
            // SAFETY: the thread is the suspended process's, so its ID still names it.
            let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
            if thread.is_null() {
                return Err(Error::last_os_error());
            }
            // SAFETY: the handle was just made, and nothing else owns it.
            let thread = unsafe { OwnedHandle::from_raw_handle(thread) };
            // SAFETY: the thread's handle is live, and may resume it.
            return if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX { Err(Error::last_os_error()) } else { Ok(()) };
        }
        // SAFETY: as above.
        found = unsafe { Thread32Next(snapshot.as_raw_handle(), &mut entry) };
    }
    Err(Error::other("its first thread was not found"))
}
