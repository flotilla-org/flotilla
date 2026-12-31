//! Waiting for a followed file to change, told by the kernel.
use std::{io, path::Path};

#[cfg(target_os = "linux")]
pub(crate) struct Watch(tokio::io::unix::AsyncFd<std::os::fd::OwnedFd>);

#[cfg(target_os = "linux")]
impl Watch {
    /// Watches the file at `path` for its bytes changing, and its directory, and
    /// those above it, for `path` naming another. Refused where the kernel
    /// allows no more watches, and on a filesystem others write to past it.
    pub(crate) fn of(path: &Path) -> io::Result<Self> {
        use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
        if written_elsewhere(path)? {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let told = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)?;
        // ATTRIB tells of the file's name taken from it, by a removal or another
        // renamed over it.
        let file = WatchFlags::MODIFY | WatchFlags::ATTRIB | WatchFlags::MOVE_SELF | WatchFlags::DELETE_SELF;
        inotify::add_watch(&told, path, file)?;
        let mut names = WatchFlags::CREATE | WatchFlags::MOVED_TO | WatchFlags::MOVED_FROM | WatchFlags::DELETE | WatchFlags::MOVE_SELF;
        for above in path.ancestors().skip(1).filter(|above| !above.as_os_str().is_empty()) {
            inotify::add_watch(&told, above, names)?;
            names = WatchFlags::MOVE_SELF;
        }
        // As in process.rs: the AsyncFd owns the descriptor.
        #[allow(deprecated)]
        Ok(Self(tokio::io::unix::AsyncFd::with_interest(told, tokio::io::Interest::READABLE)?))
    }

    /// Waits until something changed since this was made, or since it last said so.
    pub(crate) async fn changed(&self) -> io::Result<()> {
        // The events are not read for what they say: any is a reason to look.
        let mut events = [0u8; 4096];
        loop {
            let mut ready = self.0.readable().await?;
            match ready.try_io(|told| Ok(rustix::io::read(told, &mut events)?)) {
                Ok(read) => return read.map(drop),
                Err(_would_block) => {}
            }
        }
    }
}

/// Whether the file at `path` is on a filesystem another machine, or another
/// side of a share, may write to without this kernel seeing it.
#[cfg(target_os = "linux")]
fn written_elsewhere(path: &Path) -> io::Result<bool> {
    const NFS: u32 = 0x6969;
    const NINE_P: u32 = 0x0102_1997;
    // virtiofs as well.
    const FUSE: u32 = 0x6573_5546;
    const CIFS: u32 = 0xff53_4d42;
    const SMB2: u32 = 0xfe53_4d42;
    const CEPH: u32 = 0x00c3_6400;
    Ok([NFS, NINE_P, FUSE, CIFS, SMB2, CEPH].contains(&(rustix::fs::statfs(path)?.f_type as u32)))
}

/// No kernel but Linux's is asked.
#[cfg(not(target_os = "linux"))]
pub(crate) enum Watch {}

#[cfg(not(target_os = "linux"))]
impl Watch {
    pub(crate) fn of(_path: &Path) -> io::Result<Self> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub(crate) async fn changed(&self) -> io::Result<()> {
        match *self {}
    }
}
