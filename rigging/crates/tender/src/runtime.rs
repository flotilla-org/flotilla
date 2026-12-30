//! Hosting clock and Tender-owned policy storage, independent of application types.
use std::{io, path::PathBuf, sync::Mutex, time::Instant};

use tokio::sync::watch;

/// Milliseconds within an opaque monotonic epoch. A reload may reuse deadlines
/// only in the same epoch and at a tick no earlier than the saved high-water mark.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct ClockReading {
    pub epoch: String,
    pub tick: u64,
}
impl ClockReading {
    /// Whether `later` is of the same epoch and no earlier.
    pub(crate) fn reaches(&self, later: &Self) -> bool {
        self.epoch == later.epoch && self.tick <= later.tick
    }
}

pub trait Clock: Send + Sync {
    /// Failure refuses new work; hosts must reopen after restoring the clock.
    fn read(&self) -> io::Result<ClockReading>;
}

/// Process-monotonic clock. Restart changes epoch, conservatively expiring old
/// grants. Inject a boot-scoped clock to preserve unexpired grants across process
/// restarts; changing its epoch on reboot is mandatory.
pub struct ProcessClock {
    start: Instant,
    epoch: String,
}
impl Default for ProcessClock {
    fn default() -> Self {
        use rand_core::{OsRng, RngCore};
        Self {
            start: Instant::now(),
            epoch: format!("process-{:032x}", (u128::from(OsRng.next_u64()) << 64) | u128::from(OsRng.next_u64())),
        }
    }
}
impl Clock for ProcessClock {
    fn read(&self) -> io::Result<ClockReading> {
        Ok(ClockReading { epoch: self.epoch.clone(), tick: self.start.elapsed().as_millis().try_into().unwrap_or(u64::MAX) })
    }
}

/// Single-host store: callers must give one hosting authority exclusive ownership.
/// A successful save means the entire replacement is durable. No routes, streams,
/// or application-domain records are stored here.
pub trait Store: Send + Sync {
    fn load(&self) -> io::Result<Option<Vec<u8>>>;
    fn save(&self, bytes: &[u8]) -> io::Result<()>;
    /// Keeps `clock` as the latest tick sampled, beside what was saved. The authority marks
    /// every tick it samples, so this must be cheap: a mark outlives the process, but may be
    /// lost with the host, whose restart changes the clock's epoch and expires every grant.
    fn mark(&self, clock: &ClockReading) -> io::Result<()>;
    /// The last [`Self::mark`], of whichever epoch; `None` when none is held. An error, as for
    /// one that does not read, expires what was granted.
    fn marked(&self) -> io::Result<Option<ClockReading>>;
}
#[derive(Default)]
pub struct MemoryStore {
    saved: Mutex<Option<Vec<u8>>>,
    marked: Mutex<Option<ClockReading>>,
}
impl Store for MemoryStore {
    fn load(&self) -> io::Result<Option<Vec<u8>>> {
        Ok(self.saved.lock().expect("store lock").clone())
    }
    fn save(&self, bytes: &[u8]) -> io::Result<()> {
        *self.saved.lock().expect("store lock") = Some(bytes.to_vec());
        Ok(())
    }
    fn mark(&self, clock: &ClockReading) -> io::Result<()> {
        *self.marked.lock().expect("store lock") = Some(clock.clone());
        Ok(())
    }
    fn marked(&self) -> io::Result<Option<ClockReading>> {
        Ok(self.marked.lock().expect("store lock").clone())
    }
}

/// Atomic, synced replacement in a private directory. Malformed or unreadable
/// existing state is an error, never an invitation to mint a new authority.
/// The clock mark is a line of its own in a file beside it, written in place
/// and never synced.
pub struct FileStore {
    path: PathBuf,
    lock: std::fs::File,
    clock: Mutex<std::fs::File>,
    /// Closed once the lock is released.
    held: watch::Sender<()>,
}
impl Drop for FileStore {
    fn drop(&mut self) {
        // Closing the file would not release it while a child being spawned
        // still shares it.
        let _ = self.lock.unlock();
    }
}
impl FileStore {
    pub fn new(path: PathBuf) -> io::Result<Self> {
        let parent = path.parent().ok_or_else(|| io::Error::other("store needs parent directory"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if std::fs::metadata(parent)?.permissions().mode() & 0o077 != 0 {
                return Err(io::Error::other("Tender store directory must be user-only"));
            }
        }
        #[cfg(not(unix))]
        let _ = parent;
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
            #[cfg(target_os = "linux")]
            options.custom_flags(libc::O_NOFOLLOW);
        }
        let lock = options.open(path.with_extension("lock"))?;
        lock.try_lock().map_err(io::Error::other)?;
        let clock = Mutex::new(options.open(path.with_extension("clock"))?);
        Ok(Self { path, lock, clock, held: watch::channel(()).0 })
    }
    /// Closes once this store is dropped and its lock released, so that
    /// another may open it.
    pub fn held(&self) -> watch::Receiver<()> {
        self.held.subscribe()
    }
}
impl Store for FileStore {
    fn load(&self) -> io::Result<Option<Vec<u8>>> {
        match std::fs::symlink_metadata(&self.path) {
            Ok(metadata) => {
                if !metadata.is_file() {
                    return Err(io::Error::other("Tender store must be a regular file"));
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if metadata.permissions().mode() & 0o077 != 0 {
                        return Err(io::Error::other("Tender store must be user-only"));
                    }
                }
                std::fs::read(&self.path).map(Some)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
    fn save(&self, bytes: &[u8]) -> io::Result<()> {
        use std::io::Write;
        let parent = self.path.parent().expect("validated store parent");
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        temporary.write_all(bytes)?;
        temporary.as_file().sync_all()?;
        temporary.persist(&self.path).map_err(|error| error.error)?;
        // Rename is already visible here. If directory sync fails, durability is
        // uncertain even though the new record may survive; the authority treats
        // that uncertainty as a failed save and conservatively refuses work.
        // Windows cannot open a directory to sync it.
        #[cfg(unix)]
        std::fs::File::open(parent)?.sync_all()?;
        Ok(())
    }
    fn mark(&self, clock: &ClockReading) -> io::Result<()> {
        use std::io::{Seek, SeekFrom, Write};
        // The tick at a fixed width, so a mark of the same epoch replaces the whole line.
        let line = format!("{:020} {}\n", clock.tick, clock.epoch);
        let mut file = self.clock.lock().expect("clock file lock");
        file.seek(SeekFrom::Start(0))?;
        file.write_all(line.as_bytes())
    }
    fn marked(&self) -> io::Result<Option<ClockReading>> {
        use std::io::{Read, Seek, SeekFrom};
        let mut file = self.clock.lock().expect("clock file lock");
        file.seek(SeekFrom::Start(0))?;
        let mut held = Vec::new();
        file.read_to_end(&mut held)?;
        if held.is_empty() {
            return Ok(None);
        }
        // What follows the first line is left of a longer one.
        let line = held.split_inclusive(|byte| *byte == b'\n').next().and_then(|line| line.strip_suffix(b"\n"));
        let mark = line.and_then(|line| std::str::from_utf8(line).ok()).and_then(|line| line.split_once(' '));
        let mark = mark.and_then(|(tick, epoch)| Some(ClockReading { epoch: epoch.to_owned(), tick: tick.parse().ok()? }));
        mark.map(Some).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Tender's clock mark is malformed"))
    }
}

/// Linux boot-scoped milliseconds, including suspend time. Both epoch and ticks
/// survive a host-process restart; reboot changes the epoch and expires grants.
#[cfg(target_os = "linux")]
pub struct BootClock {
    epoch: String,
}
#[cfg(target_os = "linux")]
impl BootClock {
    pub fn new() -> io::Result<Self> {
        Ok(Self { epoch: std::fs::read_to_string("/proc/sys/kernel/random/boot_id")?.trim().to_owned() })
    }
}
#[cfg(target_os = "linux")]
impl Clock for BootClock {
    fn read(&self) -> io::Result<ClockReading> {
        let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: time is a valid writable timespec; CLOCK_BOOTTIME is supported
        // by Linux. A clock failure must never extend a grant's lifetime.
        let result = unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut time) };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        let seconds = u64::try_from(time.tv_sec).map_err(|_| io::Error::other("negative hosting clock"))?;
        let nanos = u64::try_from(time.tv_nsec).map_err(|_| io::Error::other("negative hosting clock nanoseconds"))?;
        if nanos >= 1_000_000_000 {
            return Err(io::Error::other("invalid hosting clock nanoseconds"));
        }
        let tick = seconds
            .checked_mul(1000)
            .and_then(|millis| millis.checked_add(nanos / 1_000_000))
            .ok_or_else(|| io::Error::other("hosting clock overflow"))?;
        Ok(ClockReading { epoch: self.epoch.clone(), tick })
    }
}
