//! macOS: kqueue for one file or the names in one directory, FSEvents for everything below one.
//!
//! kqueue tells of each write as it is made and of a socket being bound, for one open file each, and
//! of a directory says only that its names changed: which ones is found by comparing them with those
//! it had. FSEvents follows a whole tree for no open file, but tells of a write only once its writer
//! closes the file, and of a socket being bound not at all.

use std::{
    collections::{BTreeMap, HashMap},
    ffi::OsString,
    fs::{File, OpenOptions, read_dir},
    io,
    os::{
        fd::{AsRawFd, OwnedFd, RawFd},
        unix::fs::{DirEntryExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    ptr::null_mut,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
};

use notify::{FsEventWatcher, RecursiveMode, Watcher as _};
use rustix::{
    buffer::spare_capacity,
    event::kqueue::{Event, EventFilter, EventFlags, UserDefinedFlags, UserFlags, VnodeEvents, kevent, kqueue},
    io::Errno,
};

use crate::{Told, told};

/// `O_EVTONLY`: open to be told of events alone, which does not keep a volume from being ejected.
const EVENTS_ONLY: i32 = 0x8000;

/// What ends a watch: what it was on is no longer what its path names.
const GONE: VnodeEvents = VnodeEvents::DELETE.union(VnodeEvents::RENAME).union(VnodeEvents::REVOKE);

type Tell = Arc<dyn Fn(Told) + Send + Sync>;

pub(crate) struct Watcher {
    tell: Tell,
    entries: Arc<Entries>,
    /// One stream for each directory followed with everything below it.
    trees: HashMap<PathBuf, FsEventWatcher>,
}

impl Watcher {
    pub(crate) fn new(tell: impl Fn(Told) + Send + Sync + 'static) -> io::Result<Self> {
        let tell: Tell = Arc::new(tell);
        let entries = Arc::new(Entries { queue: kqueue()?, watched: Mutex::default() });
        entries.change(&Event::new(stop(UserFlags::empty()), EventFlags::ADD | EventFlags::CLEAR, null_mut()))?;
        let (following, telling) = (Arc::clone(&entries), Arc::clone(&tell));
        thread::Builder::new().name("rigging-watch".into()).spawn(move || following.follow(&*telling))?;
        Ok(Self { tell, entries, trees: HashMap::new() })
    }

    pub(crate) fn watch(&mut self, path: &Path) -> io::Result<()> {
        self.unwatch(path);
        self.entries.watch(path)
    }

    pub(crate) fn watch_below(&mut self, path: &Path) -> io::Result<()> {
        if !path.is_dir() {
            return self.watch(path);
        }
        self.unwatch(path);
        // FSEvents names everything by its path without links.
        let (given, real, tell) = (path.to_owned(), path.canonicalize()?, Arc::clone(&self.tell));
        let mut stream = notify::recommended_watcher(move |event| {
            told(event, &|told| {
                let as_given = |path: PathBuf| match path.strip_prefix(&real) {
                    Ok(below) if below.as_os_str().is_empty() => given.clone(),
                    Ok(below) => given.join(below),
                    Err(_) => path,
                };
                tell(match told {
                    Told::Name(path) => Told::Name(as_given(path)),
                    Told::Content(path) => Told::Content(as_given(path)),
                    Told::Missed => Told::Missed,
                });
            });
        })
        .map_err(io::Error::other)?;
        stream.watch(path, RecursiveMode::Recursive).map_err(io::Error::other)?;
        self.trees.insert(path.to_owned(), stream);
        Ok(())
    }

    pub(crate) fn unwatch(&mut self, path: &Path) {
        self.trees.remove(path);
        self.entries.watched().retain(|_, watched| watched.path != path);
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        // The thread then ends, and closes what is left. Triggering an event that is there cannot fail.
        drop(self.entries.change(&Event::new(stop(UserFlags::TRIGGER), EventFlags::empty(), null_mut())));
    }
}

/// The event that ends a watcher's thread.
fn stop(flags: UserFlags) -> EventFilter {
    EventFilter::User { ident: 0, flags, user_flags: UserDefinedFlags::new(0) }
}

/// The files and directories watched themselves, each held open.
struct Entries {
    queue: OwnedFd,
    watched: Mutex<HashMap<RawFd, Watched>>,
}

struct Watched {
    path: PathBuf,
    /// The names in it, if it is a directory.
    names: Option<Names>,
    /// Closing it ends its events.
    _open: File,
}

/// The entries of a directory, by name, with the inode of each.
type Names = BTreeMap<OsString, u64>;

fn names(directory: &Path) -> io::Result<Names> {
    read_dir(directory)?.map(|entry| entry.map(|entry| (entry.file_name(), entry.ino()))).collect()
}

/// The names that came, went or are another file's now.
fn changed(before: &Names, now: &Names) -> Vec<OsString> {
    let went = before.keys().filter(|name| !now.contains_key(*name));
    let came = now.iter().filter(|(name, inode)| before.get(*name) != Some(*inode)).map(|(name, _)| name);
    went.chain(came).cloned().collect()
}

impl Entries {
    fn watched(&self) -> MutexGuard<'_, HashMap<RawFd, Watched>> {
        self.watched.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, event: &Event) -> io::Result<()> {
        // SAFETY: a file named in `event` is open now, and closing it takes it from the queue.
        unsafe { kevent(&self.queue, std::slice::from_ref(event), &mut [] as &mut [Event], None) }?;
        Ok(())
    }

    fn watch(&self, path: &Path) -> io::Result<()> {
        let open = OpenOptions::new().read(true).custom_flags(EVENTS_ONLY).open(path)?;
        let descriptor = open.as_raw_fd();
        // Held until it is listed, so an event of it waits for the names it is compared with.
        let mut watched = self.watched();
        let filter = EventFilter::Vnode {
            vnode: descriptor,
            flags: GONE | VnodeEvents::WRITE | VnodeEvents::EXTEND | VnodeEvents::ATTRIBUTES | VnodeEvents::LINK,
        };
        self.change(&Event::new(filter, EventFlags::ADD | EventFlags::CLEAR, null_mut()))?;
        let names = if open.metadata()?.is_dir() { Some(names(path)?) } else { None };
        watched.insert(descriptor, Watched { path: path.to_owned(), names, _open: open });
        Ok(())
    }

    /// Tells of each event until told to stop.
    fn follow(&self, tell: &(dyn Fn(Told) + Send + Sync)) {
        let mut events = Vec::with_capacity(16);
        loop {
            events.clear();
            // SAFETY: nothing is added to the queue here.
            match unsafe { kevent(&self.queue, &[], spare_capacity(&mut events), None) } {
                Ok(_) | Err(Errno::INTR) => {}
                // None that waiting on a queue held open gives: the watch is over.
                Err(_) => return tell(Told::Missed),
            }
            for event in &events {
                match event.filter() {
                    EventFilter::Vnode { vnode, flags } => self.changes(vnode, flags).into_iter().for_each(tell),
                    _ => return,
                }
            }
        }
    }

    /// What `events` of the file open as `descriptor` say has changed.
    fn changes(&self, descriptor: RawFd, events: VnodeEvents) -> Vec<Told> {
        let mut all = self.watched();
        // No longer watched since.
        let Some(watched) = all.get_mut(&descriptor) else { return Vec::new() };
        if events.intersects(GONE) {
            let gone = Told::Name(watched.path.clone());
            all.remove(&descriptor);
            return vec![gone];
        }
        let Some(before) = &mut watched.names else { return vec![Told::Content(watched.path.clone())] };
        if events == VnodeEvents::ATTRIBUTES {
            return vec![Told::Content(watched.path.clone())];
        }
        match names(&watched.path) {
            Ok(now) => {
                let changed = changed(before, &now);
                *before = now;
                changed.into_iter().map(|name| Told::Name(watched.path.join(name))).collect()
            }
            // Gone, which an event of its own tells of, or not to be read now.
            Err(_) => vec![Told::Missed],
        }
    }
}
