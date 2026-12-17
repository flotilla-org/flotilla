//! PID 1 of the Hyper-V module's builder VM (see `drydock_init::builder`).
//! It mounts `/dev` and `/proc`, takes the console as its output, waits for
//! its drives to appear, runs mke2fs on the first, filling it from the
//! second when the job names a tar, syncs, says how it went, and resets the
//! VM, which the compute system's `StopOnReset` turns into its end.
#[cfg(target_os = "linux")]
mod linux {
    use drydock_init::builder::{Job, MADE, MKE2FS, STARTED, Step, TAR, TARGET, failed, mke2fs_arguments};
    use rustix::{
        fs::inotify,
        mount::{MountFlags, mount},
        system::{RebootCommand, reboot},
    };
    use std::{
        fs,
        io::{self, Write},
        os::fd::AsRawFd,
        path::Path,
        process::{Command, Stdio},
    };

    fn say(line: &str) {
        let mut out = io::stdout();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }

    pub fn main() -> ! {
        if std::process::id() != 1 {
            eprintln!("drydock-builder runs only as PID 1 of the builder VM");
            std::process::exit(2);
        }
        match run() {
            Ok(()) => say(MADE),
            Err((stage, error)) => say(&failed(stage, &error.to_string())),
        }
        rustix::fs::sync();
        if let Err(error) = reboot(RebootCommand::Restart) {
            say(&format!("drydock-builder: reboot failed: {error}"));
        }
        // PID 1 must never exit: the kernel would panic.
        loop {
            std::thread::park();
        }
    }

    fn context<T>(what: &str, result: Result<T, impl Into<io::Error>>) -> io::Result<T> {
        result.map_err(|e| {
            let e: io::Error = e.into();
            io::Error::new(e.kind(), format!("{what}: {e}"))
        })
    }

    fn run() -> Result<(), (Step, io::Error)> {
        start().map_err(|e| (Step::Boot, e)).and_then(|job| make(job).map_err(|e| (Step::Mke2fs, e)))
    }

    /// The mounts, the console, the job and its drives.
    fn start() -> io::Result<Job> {
        let quiet = MountFlags::NOSUID | MountFlags::NOEXEC;
        context("mount /dev", mount("devtmpfs", "/dev", "devtmpfs", quiet, None))?;
        // The initramfs has no /dev/console of its own, so the kernel gave
        // this process no standard streams: the console becomes all three.
        let console = context("open /dev/console", fs::OpenOptions::new().read(true).write(true).open("/dev/console"))?;
        for stream in 0..3 {
            // SAFETY: dup2 onto the standard descriptors of this process.
            if unsafe { libc::dup2(console.as_raw_fd(), stream) } < 0 {
                let error = io::Error::last_os_error();
                return Err(io::Error::new(error.kind(), format!("dup2 the console: {error}")));
            }
        }
        say(STARTED);
        context("mount /proc", mount("proc", "/proc", "proc", quiet | MountFlags::NODEV, None))?;
        let command_line = context("read /proc/cmdline", fs::read_to_string("/proc/cmdline"))?;
        let job = Job::decode(&command_line).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
        let drives: &[&str] = if job.inodes.is_some() { &[TARGET, TAR] } else { &[TARGET] };
        appear(drives)?;
        Ok(job)
    }

    /// mke2fs on the target, from the tar when the job names one.
    fn make(job: Job) -> io::Result<()> {
        let mut command = Command::new(MKE2FS);
        command.args(mke2fs_arguments(TARGET, job.inodes.map(|inodes| ("-", inodes))));
        // mke2fs reads a tar only from a regular file or standard input,
        // never from a block device named as its source.
        command.stdin(match job.inodes {
            Some(_) => Stdio::from(context("open the tar drive", fs::File::open(TAR))?),
            None => Stdio::null(),
        });
        let status = context("run mke2fs", command.status())?;
        if !status.success() {
            return Err(io::Error::other(format!("mke2fs exited with {status}")));
        }
        Ok(())
    }

    /// Waits until every one of `drives` is in `/dev`: VMBus offers the
    /// disks after the kernel has started this process, and devtmpfs makes
    /// each node as its disk is found. Woken by each node made, not by a clock.
    fn appear(drives: &[&str]) -> io::Result<()> {
        let watch = context("inotify", inotify::init(inotify::CreateFlags::CLOEXEC))?;
        context("watch /dev", inotify::add_watch(&watch, "/dev", inotify::WatchFlags::CREATE))?;
        let mut buffer = [0u8; 4096];
        while !drives.iter().all(|d| Path::new(d).exists()) {
            context("wait for the drives", rustix::io::read(&watch, &mut buffer))?;
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
fn main() {
    linux::main()
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("drydock-builder is the PID 1 of the Hyper-V module's Linux builder VM");
    std::process::exit(2);
}
