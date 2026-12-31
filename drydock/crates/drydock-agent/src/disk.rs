//! The room on the vessel's filesystems: read with statvfs(2) every few
//! seconds and kept in memory, read with `GET /disk`. A filesystem becoming low
//! on space, or no longer being so, is an event. [`reserve`] finds the small
//! filesystem for the system's own writes.
use crate::events::{Event, Events};
use drydock_protocol::{DiskReport, DiskWatch, Filesystem, Holding, ReservedSpace};
use std::{
    collections::BTreeMap,
    io,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock, Weak, mpsc},
    time::{Duration, Instant},
};

/// How often the agent reads its filesystems, unless
/// [`crate::Agent::with_disk_period`] says otherwise.
pub const DISK_PERIOD: Duration = Duration::from_secs(5);

/// One reading of the filesystem at a path.
#[derive(Clone, Copy)]
struct Space {
    /// The same for two paths on one filesystem.
    device: u64,
    size: u64,
    used: u64,
    free: u64,
}
/// The filesystem holding `path`, or where `path` would be made.
fn space(path: &Path) -> io::Result<Space> {
    if let Some(disk) = StandInDisk::holding(path) {
        return disk.space();
    }
    let path = existing(path)?;
    let stat = rustix::fs::statvfs(path)?;
    if stat.f_blocks == 0 {
        // A filesystem that keeps no count, as some network ones do.
        return Err(io::Error::new(io::ErrorKind::Unsupported, "the filesystem states no size"));
    }
    let bytes = |blocks: u64| blocks.saturating_mul(stat.f_frsize);
    Ok(Space {
        device: std::fs::metadata(path)?.dev(),
        size: bytes(stat.f_blocks),
        used: bytes(stat.f_blocks.saturating_sub(stat.f_bfree)),
        free: bytes(stat.f_bavail),
    })
}
fn existing(path: &Path) -> io::Result<&Path> {
    for path in path.ancestors() {
        match std::fs::metadata(path) {
            Ok(_) => return Ok(path),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::ErrorKind::NotFound.into())
}
/// How long a reading waits for a filesystem. One whose server is away can
/// take for ever, and must not keep the others from being read.
const ANSWER: Duration = Duration::from_secs(1);

/// Readings that have not answered, by path, each on a thread of its own.
type Waiting = BTreeMap<PathBuf, mpsc::Receiver<io::Result<Space>>>;

/// [`space`] of each path, no two the same; one that does not answer in time is an error, and
/// is asked again only once it has answered.
fn spaces(paths: &[&Path], waiting: &mut Waiting) -> Vec<io::Result<Space>> {
    waiting.retain(|path, _| paths.contains(&path.as_path()));
    for path in paths {
        waiting.entry(path.to_path_buf()).or_insert_with(|| {
            let (answer, answered) = mpsc::channel();
            let path = path.to_path_buf();
            std::thread::spawn(move || answer.send(space(&path)));
            answered
        });
    }
    let deadline = Instant::now() + ANSWER;
    let mut read = |path: &&Path| match waiting[*path].recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Err(mpsc::RecvTimeoutError::Timeout) => Err(io::Error::new(io::ErrorKind::TimedOut, "the filesystem does not answer")),
        answered => {
            waiting.remove(*path);
            answered.unwrap_or_else(|gone| Err(io::Error::other(gone)))
        }
    };
    paths.iter().map(&mut read).collect()
}
/// Bytes available to an unprivileged writer on the filesystem holding `path`.
pub(crate) fn free_space(path: &Path) -> Option<u64> {
    space(path).ok().map(|space| space.free)
}

pub(crate) struct Monitor {
    events: Arc<Events>,
    /// The agent's own state: its executable's directory.
    state: PathBuf,
    /// Readings do not overlap, so crossings are told in order.
    reading: Mutex<Waiting>,
    known: Mutex<Known>,
}
struct Known {
    watch: DiskWatch,
    /// `watch` has changed since the last reading.
    rewatched: bool,
    reserved: Result<PathBuf, String>,
    report: DiskReport,
    /// Whether each filesystem was low when last read, by path.
    low: BTreeMap<String, bool>,
    /// The filesystem each path was on when last read.
    devices: BTreeMap<PathBuf, u64>,
}
impl Monitor {
    pub(crate) fn new(events: Arc<Events>, state: PathBuf) -> Self {
        let reserved = Err("none was set up when the agent started".to_owned());
        let known = Known {
            watch: DiskWatch::default(),
            rewatched: false,
            reserved,
            report: DiskReport::default(),
            low: BTreeMap::new(),
            devices: BTreeMap::new(),
        };
        Self { events, state, reading: Mutex::default(), known: Mutex::new(known) }
    }
    fn known(&self) -> std::sync::MutexGuard<'_, Known> {
        self.known.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    pub(crate) fn set_reserved(&self, reserved: Result<PathBuf, String>) {
        self.known().reserved = reserved;
    }
    pub(crate) fn watch(&self, watch: DiskWatch) {
        let mut known = self.known();
        known.rewatched |= known.watch != watch;
        known.watch = watch;
    }
    pub(crate) fn report(&self) -> DiskReport {
        self.known().report.clone()
    }
    /// Read every filesystem now. This blocks, for at most about [`ANSWER`].
    pub(crate) fn read(&self) -> DiskReport {
        let mut waiting = self.reading.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (watch, rewatched, reserved, mut devices) = {
            let mut known = self.known();
            (known.watch.clone(), std::mem::take(&mut known.rewatched), known.reserved.clone(), known.devices.clone())
        };
        let workspace = PathBuf::from(watch.workspace.as_deref().unwrap_or(DiskWatch::WORKSPACE));
        let mut held: Vec<(PathBuf, Vec<Holding>)> = Vec::new();
        for (holding, path) in
            [(Holding::Root, PathBuf::from("/")), (Holding::Workspace, workspace), (Holding::AgentState, self.state.clone())]
        {
            match held.iter_mut().find(|(other, _)| *other == path) {
                Some((_, holds)) => holds.push(holding),
                None => held.push((path, vec![holding])),
            }
        }
        let mut filesystems: Vec<(Option<u64>, Filesystem)> = Vec::new();
        let read = spaces(&held.iter().map(|(path, _)| path.as_path()).collect::<Vec<_>>(), &mut waiting);
        for ((path, holds), read) in held.into_iter().zip(read) {
            // One that does not answer is still the filesystem it was, so that
            // another path on it is not taken for one not seen before.
            let device = match &read {
                Ok(space) => Some(space.device),
                Err(error) if error.kind() == io::ErrorKind::TimedOut => devices.get(&path).copied(),
                Err(_) => None,
            };
            let at = filesystems.iter().position(|(other, _)| device.is_some() && *other == device).unwrap_or_else(|| {
                filesystems.push((device, Filesystem { path: path.to_string_lossy().into_owned(), ..Filesystem::default() }));
                filesystems.len() - 1
            });
            let row = &mut filesystems[at].1;
            row.holds.extend(holds);
            match read {
                Ok(space) => {
                    devices.insert(path, space.device);
                    (row.size_bytes, row.used_bytes, row.free_bytes) = (Some(space.size), Some(space.used), Some(space.free));
                    (row.low_below_bytes, row.error) = (Some(watch.low_below(space.size)), None);
                }
                Err(error) if row.size_bytes.is_none() => row.error = Some(error.to_string()),
                Err(_) => {}
            }
        }
        let reserved = reserved_space(reserved, &filesystems);
        let mut known = self.known();
        let mut low = BTreeMap::new();
        for (_, filesystem) in &mut filesystems {
            let was = known.low.get(&filesystem.path).copied();
            if let (Some(free), Some(below)) = (filesystem.free_bytes, filesystem.low_below_bytes) {
                // Once low, it stays so until a tenth more than the threshold
                // is free: a build at the threshold is one crossing, not many.
                // Not so for a threshold just changed, which says it anew.
                let size = filesystem.size_bytes.unwrap_or(u64::MAX);
                let below = if was == Some(true) && !rewatched { below.saturating_add(below / 10).min(size) } else { below };
                filesystem.low = Some(free < below);
            }
            // One that can't be read now is as it was, for the next crossing.
            if let Some(now) = filesystem.low.or(was) {
                low.insert(filesystem.path.clone(), now);
            }
            if filesystem.low.is_some_and(|now| now != was.unwrap_or(false)) {
                self.events.push(Event::DiskSpace { filesystem: filesystem.clone() });
            }
        }
        known.low = low;
        known.devices = devices;
        known.report =
            DiskReport { filesystems: filesystems.into_iter().map(|(_, filesystem)| filesystem).collect(), reserved: Some(reserved) };
        known.report.clone()
    }
}
fn reserved_space(reserved: Result<PathBuf, String>, filesystems: &[(Option<u64>, Filesystem)]) -> ReservedSpace {
    let read = reserved.and_then(|path| {
        let space = space(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        match filesystems.iter().find(|(device, _)| *device == Some(space.device)) {
            Some((_, shared)) => Err(format!("{} is on the filesystem of {}, which builds fill", path.display(), shared.path)),
            None => Ok(path),
        }
    });
    match read {
        Ok(path) => ReservedSpace { path: Some(path.to_string_lossy().into_owned()), reason: None },
        Err(reason) => ReservedSpace { path: None, reason: Some(reason) },
    }
}

/// The socket of an agent that has its vessel to itself, so may mount there.
#[cfg(target_os = "linux")]
const VESSEL_SOCKET: &str = "/run/drydock/agent.sock";

/// The directory for the system's own writes, on a tmpfs apart from the
/// vessel's disks, or why this vessel has none. It is `given`, if the provider
/// gave one; else, in a vessel the agent has to itself, [`ReservedSpace::PATH`]: a
/// tmpfs mounted there, by the provider or now, or a directory on `/run` if
/// that is one; else beside the agent's socket, if that is on a tmpfs.
pub fn reserve(given: Option<&Path>, socket: &Path) -> Result<PathBuf, String> {
    if !cfg!(target_os = "linux") {
        return Err("reserved space is built for Linux only".into());
    }
    if let Some(given) = given {
        return directory_on_tmpfs(given);
    }
    let mut reasons = Vec::new();
    #[cfg(target_os = "linux")]
    if socket == Path::new(VESSEL_SOCKET) {
        let path = Path::new(ReservedSpace::PATH);
        // One of its own is as small as it should be; `/run` is shared.
        let made =
            if is_mount(path) { directory_on_tmpfs(path) } else { mount(path).or_else(|why| directory_on_tmpfs(path).map_err(|_| why)) };
        match made {
            Ok(path) => return Ok(path),
            Err(reason) => reasons.push(reason),
        }
    }
    match directory_on_tmpfs(&socket.with_file_name("reserved")) {
        Ok(path) => return Ok(path),
        Err(reason) => reasons.push(reason),
    }
    Err(reasons.join("; "))
}
#[cfg(target_os = "linux")]
fn is_mount(path: &Path) -> bool {
    let device = |path: &Path| std::fs::symlink_metadata(path).map(|metadata| metadata.dev()).ok();
    device(path).is_some_and(|own| path.parent().and_then(device) != Some(own))
}
#[cfg(target_os = "linux")]
fn mount(path: &Path) -> Result<PathBuf, String> {
    use rustix::mount::MountFlags;
    let failed = |error: io::Error| format!("no tmpfs could be mounted at {}: {error}", path.display());
    make_directory(path).map_err(failed)?;
    let flags = MountFlags::NOSUID | MountFlags::NODEV | MountFlags::NOEXEC;
    if let Err(error) = rustix::mount::mount("tmpfs", path, "tmpfs", flags, Some(c"size=8m,mode=0755")) {
        // Only an empty directory goes.
        let _ = std::fs::remove_dir(path);
        return Err(failed(error.into()));
    }
    directory_on_tmpfs(path)
}
/// `path`, made if it is absent, if it is on a tmpfs that other users can't
/// fill through a directory above it.
fn directory_on_tmpfs(path: &Path) -> Result<PathBuf, String> {
    private_directory_on(path, on_tmpfs)
}
fn private_directory_on(path: &Path, on_tmpfs: impl Fn(&Path) -> io::Result<bool>) -> Result<PathBuf, String> {
    let refused = |reason: String| Err(format!("{}: {reason}", path.display()));
    let checked = || -> io::Result<Result<(), String>> {
        // Asked of the parent first, so nothing is made on a disk.
        let on = existing(path)?;
        if !on_tmpfs(on)? {
            return Ok(Err("not on a tmpfs".into()));
        }
        let device = std::fs::metadata(on)?.dev();
        for above in on.ancestors() {
            let metadata = std::fs::metadata(above)?;
            if metadata.dev() != device {
                break;
            }
            if metadata.mode() & 0o002 != 0 {
                return Ok(Err(format!("on a tmpfs any user can fill at {}", above.display())));
            }
        }
        make_directory(path).map(Ok)
    };
    match checked() {
        Ok(Ok(())) => Ok(path.to_owned()),
        Ok(Err(reason)) => refused(reason),
        Err(error) => refused(error.to_string()),
    }
}
#[cfg(target_os = "linux")]
fn on_tmpfs(path: &Path) -> io::Result<bool> {
    const TMPFS_MAGIC: i64 = 0x0102_1994;
    Ok(rustix::fs::statfs(path)?.f_type as i64 == TMPFS_MAGIC)
}
#[cfg(not(target_os = "linux"))]
fn on_tmpfs(_: &Path) -> io::Result<bool> {
    Ok(false)
}
/// A directory of the agent's own that every user can enter, since what is in
/// it may be for another.
fn make_directory(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    match std::fs::DirBuilder::new().mode(0o755).create(path) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.is_dir() || metadata.uid() != rustix::process::geteuid().as_raw() {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "not a directory of the agent's user"));
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
}

/// A stand-in for the filesystem at a directory, for tests: it has a size of
/// its own, and once full the agent's writes below it are refused as a full
/// disk refuses them. Like a filesystem it is there for the whole process,
/// until dropped, and every [`crate::Agent`] in it reads it. It counts what the
/// agent writes and what [`fill`](Self::fill) takes; it does not see what other
/// programs write, nor what removing or replacing a file frees.
pub struct StandInDisk {
    root: PathBuf,
    size: u64,
    /// Bytes used; none while the disk can't be read.
    state: Mutex<(u64, bool)>,
}
static STAND_INS: RwLock<Vec<Weak<StandInDisk>>> = RwLock::new(Vec::new());
impl StandInDisk {
    pub fn new(root: impl Into<PathBuf>, size: u64) -> Arc<Self> {
        let disk = Arc::new(Self { root: root.into(), size, state: Mutex::new((0, true)) });
        let mut disks = STAND_INS.write().unwrap();
        disks.retain(|disk| disk.strong_count() > 0);
        disks.push(Arc::downgrade(&disk));
        disk
    }
    /// The innermost stand-in that `path` is on.
    fn holding(path: &Path) -> Option<Arc<Self>> {
        let disks = STAND_INS.read().unwrap();
        disks.iter().filter_map(Weak::upgrade).filter(|disk| path.starts_with(&disk.root)).max_by_key(|disk| disk.root.components().count())
    }
    /// Use `bytes` more, as a build does, or refuse as a full disk.
    pub fn fill(&self, bytes: u64) -> io::Result<()> {
        let mut state = self.state.lock().unwrap();
        if bytes > self.size - state.0 {
            return Err(io::ErrorKind::StorageFull.into());
        }
        state.0 += bytes;
        Ok(())
    }
    /// Give `bytes` back.
    pub fn empty(&self, bytes: u64) {
        let mut state = self.state.lock().unwrap();
        state.0 = state.0.saturating_sub(bytes);
    }
    pub fn free(&self) -> u64 {
        self.size - self.state.lock().unwrap().0
    }
    /// Whether its sizes can be read.
    pub fn set_readable(&self, readable: bool) {
        self.state.lock().unwrap().1 = readable;
    }
    fn space(self: &Arc<Self>) -> io::Result<Space> {
        let (used, readable) = *self.state.lock().unwrap();
        if !readable {
            return Err(io::Error::from_raw_os_error(libc::EIO));
        }
        Ok(Space { device: Arc::as_ptr(self) as u64, size: self.size, used, free: self.size - used })
    }
}
/// What one write takes of a [`StandInDisk`], given back unless it is kept.
/// On a real filesystem, which refuses a write itself, it is nothing.
pub(crate) struct Room {
    disk: Option<Arc<StandInDisk>>,
    taken: std::sync::atomic::AtomicU64,
}
impl Room {
    pub(crate) fn at(path: &Path) -> Self {
        Self { disk: StandInDisk::holding(path), taken: 0.into() }
    }
    pub(crate) fn take(&self, bytes: usize) -> io::Result<()> {
        let Some(disk) = &self.disk else { return Ok(()) };
        disk.fill(bytes as u64)?;
        self.taken.fetch_add(bytes as u64, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }
    pub(crate) fn keep(mut self) {
        self.disk = None;
    }
    /// `reader`, whose bytes are being written here.
    pub(crate) fn metered<'a, R: io::Read>(&'a self, reader: R) -> impl io::Read + use<'a, R> {
        Metered { reader, room: self }
    }
}
impl Drop for Room {
    fn drop(&mut self) {
        if let Some(disk) = &self.disk {
            disk.empty(*self.taken.get_mut());
        }
    }
}
struct Metered<'a, R> {
    reader: R,
    room: &'a Room,
}
impl<R: io::Read> io::Read for Metered<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.reader.read(buffer)?;
        self.room.take(read)?;
        Ok(read)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::generators as gs;

    // However a filesystem fills and empties: its sizes are those of the disk
    // or absent, an event is told exactly when it becomes low or stops being
    // so, and never twice the same way in a row. A reading that fails is
    // unknown, not zero, and tells nothing.
    #[hegel::test]
    fn each_crossing_is_told_once(tc: hegel::TestCase) {
        const SIZE: u64 = 1000;
        let dir = tempfile::tempdir().unwrap();
        let disk = StandInDisk::new(dir.path(), SIZE);
        let events = Arc::new(Events::new("test".into()));
        let monitor = Monitor::new(events.clone(), dir.path().join("agent"));
        monitor.watch(DiskWatch {
            workspace: Some(dir.path().join("work/deep").to_string_lossy().into()),
            low_percent: Some(10),
            low_bytes: Some(200),
        });
        let mut low = false;
        let mut told = 0;
        for _ in 0..30 {
            let used = tc.draw(gs::integers::<u64>().min_value(0).max_value(SIZE));
            let readable = tc.draw(gs::booleans());
            disk.empty(SIZE);
            disk.fill(used).unwrap();
            disk.set_readable(readable);
            let report = monitor.read();
            let rows: Vec<_> = report.filesystems.iter().filter(|f| f.holds.contains(&Holding::Workspace)).collect();
            let [row] = rows[..] else { panic!("{report:?}") };
            if readable {
                assert_eq!(row.holds, [Holding::Workspace, Holding::AgentState], "one filesystem is reported once");
                assert_eq!((row.size_bytes, row.used_bytes, row.free_bytes), (Some(SIZE), Some(used), Some(SIZE - used)));
                assert_eq!(row.low_below_bytes, Some(200), "the floor is more than a tenth");
                let free = SIZE - used;
                let now = free < if low { 220 } else { 200 };
                assert_eq!(row.low, Some(now));
                told += usize::from(now != low);
                low = now;
            } else {
                assert_eq!((row.size_bytes, row.used_bytes, row.free_bytes, row.low), (None, None, None, None));
                assert!(row.error.is_some());
            }
            let records: Vec<_> = events
                .after(None)
                .0
                .into_iter()
                .filter_map(|record| match record.event {
                    Event::DiskSpace { filesystem } if filesystem.holds.contains(&Holding::Workspace) => filesystem.low,
                    _ => None,
                })
                .collect();
            assert_eq!(records.len(), told);
            assert!(records.iter().enumerate().all(|(n, told)| *told == (n % 2 == 0)), "{records:?}");
        }
    }
    // A new threshold is taken at its word, with no margin from the old one,
    // and one of the whole disk is passed again once the disk is empty.
    #[test]
    fn a_changed_threshold_says_anew_what_is_low() {
        let dir = tempfile::tempdir().unwrap();
        let disk = StandInDisk::new(dir.path(), 1000);
        let monitor = Monitor::new(Arc::new(Events::new("test".into())), dir.path().join("agent"));
        let low = |percent| {
            monitor.watch(DiskWatch { low_percent: Some(percent), low_bytes: Some(0), workspace: Some("/".into()) });
            let report = monitor.read();
            report.filesystems.iter().find(|f| f.holds.contains(&Holding::AgentState)).unwrap().low
        };
        disk.fill(895).unwrap();
        assert_eq!(low(11), Some(true));
        assert_eq!(low(10), Some(false), "105 free are not below 100");
        assert_eq!(low(100), Some(true));
        disk.empty(895);
        assert_eq!(low(100), Some(false));
    }
    // A filesystem that never answers is unknown, and the others are read.
    #[test]
    fn a_hung_filesystem_does_not_hide_the_others() {
        let mut waiting = Waiting::new();
        let hung = Path::new("/hung");
        let (_answer, never) = mpsc::channel();
        waiting.insert(hung.into(), never);
        let read = spaces(&[hung, Path::new("/")], &mut waiting);
        assert_eq!(read[0].as_ref().err().unwrap().kind(), io::ErrorKind::TimedOut);
        assert!(read[1].as_ref().is_ok_and(|space| space.size > 0));
        assert_eq!(waiting.len(), 1, "it is not asked again while it hangs");
    }
    // One path of a low filesystem that does not answer is no other
    // filesystem: what another path on it answers tells no crossing again.
    #[test]
    fn a_path_that_hangs_keeps_its_filesystem() {
        let dir = tempfile::tempdir().unwrap();
        let disk = StandInDisk::new(dir.path(), 1000);
        let events = Arc::new(Events::new("test".into()));
        let monitor = Monitor::new(events.clone(), dir.path().join("agent"));
        let workspace = dir.path().join("work");
        monitor.watch(DiskWatch { low_percent: Some(10), low_bytes: Some(0), workspace: Some(workspace.to_string_lossy().into()) });
        disk.fill(950).unwrap();
        let first = monitor.read();
        let row = |report: &DiskReport| report.filesystems.iter().find(|f| f.holds.contains(&Holding::AgentState)).unwrap().clone();
        assert_eq!((row(&first).path, row(&first).low), (workspace.to_string_lossy().into_owned(), Some(true)));
        let (_answer, never) = mpsc::channel();
        monitor.reading.lock().unwrap().insert(workspace, never);
        assert_eq!(row(&monitor.read()), row(&first));
        assert_eq!(monitor.known().low.len(), first.filesystems.len(), "no filesystem was added");
    }
    // A directory of the agent's own is made and can be entered by all; a
    // symlink in its place is not followed, and one others can fill is refused.
    #[test]
    fn a_directory_on_a_private_tmpfs_is_reserved_space() {
        use std::os::unix::fs::PermissionsExt;
        let above = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).or_else(|_| tempfile::tempdir_in(".")).unwrap();
        let on = |path: &Path| private_directory_on(path, |_| Ok(true));
        let path = above.path().join("reserved");
        for _ in 0..2 {
            assert_eq!(on(&path), Ok(path.clone()), "it is found again");
        }
        assert_eq!(std::fs::metadata(&path).unwrap().mode() & 0o7777, 0o755);
        let link = above.path().join("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(on(&link).unwrap_err().contains("not a directory of the agent's user"));
        std::fs::set_permissions(above.path(), std::fs::Permissions::from_mode(0o1777)).unwrap();
        assert!(on(&path).unwrap_err().contains("any user can fill"));
    }
    // The share counts on a large disk and the floor on a small one, of which
    // it takes at most half; both zero turn the warning off.
    #[test]
    fn the_threshold_is_the_larger_of_share_and_floor() {
        const GIB: u64 = 1 << 30;
        let default = DiskWatch::default();
        assert_eq!(default.low_below(100 * GIB), 10 * GIB);
        assert_eq!(default.low_below(2 * GIB), GIB / 2);
        assert_eq!(default.low_below(64 << 20), 32 << 20);
        assert_eq!(DiskWatch { low_percent: Some(0), low_bytes: Some(0), workspace: None }.low_below(GIB), 0);
        assert_eq!(DiskWatch { low_percent: Some(100), ..default }.low_below(u64::MAX), u64::MAX);
    }
    // A directory on a disk, and one on a tmpfs any user can fill, are no
    // reserved space, and nothing is left behind by asking.
    #[cfg(target_os = "linux")]
    #[test]
    fn only_a_private_tmpfs_is_reserved_space() {
        let disk = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).or_else(|_| tempfile::tempdir()).unwrap();
        if !on_tmpfs(disk.path()).unwrap() {
            let refused = reserve(None, &disk.path().join("agent.sock")).unwrap_err();
            assert!(refused.contains("not on a tmpfs"), "{refused}");
            assert!(!disk.path().join("reserved").exists());
        }
        if on_tmpfs(Path::new("/dev/shm")).unwrap_or(false) {
            let shared = tempfile::tempdir_in("/dev/shm").unwrap();
            let refused = reserve(Some(&shared.path().join("reserved")), Path::new("/x/agent.sock")).unwrap_err();
            assert!(refused.contains("any user can fill at /dev/shm"), "{refused}");
        }
    }
}
