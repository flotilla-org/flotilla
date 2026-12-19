//! `/init` of the initramfs every Hyper-V VM boots from (see
//! `drydock_init::builder`). It mounts `/dev`, `/proc` and `/sys`, takes the
//! console as its output, and waits for its drives, each found by its LUN.
//! Booting a guest, it mounts the base read-only, links the drives where the
//! init looks for them, moves `/dev` onto the base, frees the initramfs,
//! makes the base the root and executes the init. Booting the builder, it
//! runs mke2fs on the first drive, filling it from the second when the job
//! names a tar, syncs, says how it went, and resets the VM, which the compute
//! system's `StopOnReset` turns into its end.
#[cfg(target_os = "linux")]
mod linux {
    use drydock_init::{
        HYPERV_DATA_LUN, HYPERV_ROOT_LUN, HYPERV_UPPER_LUN, INIT_PATH,
        builder::{Job, MADE, MKE2FS, STARTED, Step, TAR_LUN, TARGET_LUN, failed, mke2fs_arguments},
        lun_link, scsi,
    };
    use rustix::{
        fs::inotify,
        mount::{MountFlags, UnmountFlags, mount, mount_move, unmount},
        system::{RebootCommand, reboot},
    };
    use std::{
        fs,
        io::{self, Write},
        os::{fd::AsRawFd, unix::process::CommandExt},
        path::Path,
        process::{Command, Stdio},
    };

    /// Where the guest's base is mounted before it becomes the root.
    const ROOT: &str = "/root";

    fn say(line: &str) {
        let mut out = io::stdout();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }

    pub fn main() -> ! {
        if std::process::id() != 1 {
            eprintln!("drydock-builder runs only as PID 1 of a Hyper-V VM's initramfs");
            std::process::exit(2);
        }
        match start() {
            Ok(Some(job)) => {
                say(STARTED);
                match drives(&if job.inodes.is_some() { vec![TARGET_LUN, TAR_LUN] } else { vec![TARGET_LUN] }) {
                    Ok(drives) => match make(job, &drives) {
                        Ok(()) => say(MADE),
                        Err(error) => say(&failed(Step::Mke2fs, &error.to_string())),
                    },
                    Err(error) => say(&failed(Step::Boot, &error.to_string())),
                }
            }
            Ok(None) => {
                let Err(error) = boot();
                say(&format!("drydock-builder: cannot boot the guest: {error}"));
            }
            Err(error) => say(&failed(Step::Boot, &error.to_string())),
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

    /// The mounts, the console, and the job: none when booting a guest.
    fn start() -> io::Result<Option<Job>> {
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
        let quiet = quiet | MountFlags::NODEV;
        context("mount /proc", mount("proc", "/proc", "proc", quiet, None))?;
        context("mount /sys", mount("sysfs", "/sys", "sysfs", quiet, None))?;
        let command_line = context("read /proc/cmdline", fs::read_to_string("/proc/cmdline"))?;
        Job::decode(&command_line).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))
    }

    /// mke2fs on the target, from the tar when the job names one.
    fn make(job: Job, drives: &[String]) -> io::Result<()> {
        let mut command = Command::new(MKE2FS);
        command.args(mke2fs_arguments(&drives[0], job.inodes.map(|inodes| ("-", inodes))));
        // mke2fs reads a tar only from a regular file or standard input,
        // never from a block device named as its source.
        command.stdin(match job.inodes {
            Some(_) => Stdio::from(context("open the tar drive", fs::File::open(&drives[1]))?),
            None => Stdio::null(),
        });
        let status = context("run mke2fs", command.status())?;
        if !status.success() {
            return Err(io::Error::other(format!("mke2fs exited with {status}")));
        }
        Ok(())
    }

    /// The device node of the disk at each of `luns`, once every one is in
    /// `/dev`: VMBus offers the disks after the kernel has started this
    /// process, sysfs lists each disk under its LUN once probed, and
    /// devtmpfs makes its node after that. Woken by each node made, not by a
    /// clock.
    fn drives(luns: &[u32]) -> io::Result<Vec<String>> {
        let watch = context("inotify", inotify::init(inotify::CreateFlags::CLOEXEC))?;
        context("watch /dev", inotify::add_watch(&watch, "/dev", inotify::WatchFlags::CREATE))?;
        let mut buffer = [0u8; 4096];
        loop {
            let mut found = Vec::new();
            for lun in luns {
                match context(&format!("find LUN {lun}"), scsi::disk_at(Path::new(scsi::DEVICES), *lun))? {
                    Some(disk) if Path::new("/dev").join(&disk).exists() => found.push(format!("/dev/{disk}")),
                    _ => break,
                }
            }
            if found.len() == luns.len() {
                return Ok(found);
            }
            context("wait for the drives", rustix::io::read(&watch, &mut buffer))?;
        }
    }

    /// The guest's drives found and linked, its base mounted and made the
    /// root, and the init executed in this process; what failed, if not.
    fn boot() -> io::Result<std::convert::Infallible> {
        let luns = [HYPERV_ROOT_LUN, HYPERV_UPPER_LUN, HYPERV_DATA_LUN];
        let drives = drives(&luns)?;
        for (lun, drive) in luns.iter().zip(&drives) {
            let link = lun_link(*lun);
            let parent = Path::new(&link).parent().expect("a link in a directory");
            context(&format!("mkdir {}", parent.display()), fs::create_dir_all(parent))?;
            context(&format!("link {link}"), std::os::unix::fs::symlink(drive, &link))?;
        }
        context(
            &format!("mount the base {}", drives[0]),
            mount(drives[0].as_str(), ROOT, "ext4", MountFlags::RDONLY | MountFlags::NOATIME, None),
        )?;
        context("move /dev", mount_move("/dev", format!("{ROOT}/dev")))?;
        for done in ["/proc", "/sys"] {
            context(&format!("unmount {done}"), unmount(done, UnmountFlags::empty()))?;
        }
        free_initramfs()?;
        // The kernel's own switch from an initramfs: pivot_root cannot move
        // it, so the base is moved over it and made this process's root.
        context(&format!("chdir {ROOT}"), std::env::set_current_dir(ROOT))?;
        context("move the base to /", mount_move(".", "/"))?;
        context("chroot", rustix::process::chroot("."))?;
        context("chdir /", std::env::set_current_dir("/"))?;
        let error = Command::new(INIT_PATH).exec();
        Err(io::Error::new(error.kind(), format!("exec {INIT_PATH}: {error}")))
    }

    /// Removes everything the initramfs holds but the base's mount point:
    /// its memory is not given back otherwise once the base is the root.
    fn free_initramfs() -> io::Result<()> {
        let root = context("statfs /", rustix::fs::statfs("/"))?;
        // The initramfs is a ramfs or a tmpfs; anything else is not ours to empty.
        const RAMFS_MAGIC: i64 = 0x8584_58f6;
        const TMPFS_MAGIC: i64 = 0x0102_1994;
        if ![RAMFS_MAGIC, TMPFS_MAGIC].contains(&(root.f_type as i64)) {
            return Err(io::Error::other(format!("/ is not the initramfs (filesystem {:#x})", root.f_type)));
        }
        for entry in context("read /", fs::read_dir("/"))? {
            let entry = context("read /", entry)?;
            let path = entry.path();
            if path == Path::new(ROOT) {
                continue;
            }
            let removed = match entry.file_type() {
                Ok(kind) if kind.is_dir() => fs::remove_dir_all(&path),
                _ => fs::remove_file(&path),
            };
            context(&format!("remove {}", path.display()), removed)?;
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
    eprintln!("drydock-builder is the PID 1 of the Hyper-V module's Linux initramfs");
    std::process::exit(2);
}
