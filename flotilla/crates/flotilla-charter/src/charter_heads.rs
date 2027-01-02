//! The provider edge of charter reconciliation: the heads of the sources this host's charters and
//! manifests are read from, and an in-memory event each time one moves. Reconciliation reads its
//! sources only when woken. A local path is watched, so its file system tells of a change; a
//! branch is fetched, since its remote tells nothing, and this is the one place it is polled.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, MutexGuard, PoisonError,
    },
    time::Duration,
};

use flotilla_resources::{CharterSource, LOCAL_RETRY_BACKOFF};
use flotilla_vcs::vcs::Vcs;
use rigging_watch::{Told, Watcher};
use tokio::sync::{broadcast, Notify};

use crate::charter_store::{GitRevisionedTree, RevisionedTree, SOURCE_LIMITS};

/// What a source's revision is resolved from: a repository's branch, whatever path of it is read,
/// or a local path, a directory with everything below it or a file.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Head {
    Branch { repo: String, branch: String },
    Local(PathBuf),
}

impl Head {
    pub fn of(source: &CharterSource) -> Self {
        match source {
            CharterSource::Repository { repo, branch, .. } => Head::Branch { repo: repo.to_string(), branch: branch.to_string() },
            CharterSource::LocalDirectory { directory } => Head::Local(directory.as_str().into()),
        }
    }
}

impl std::fmt::Display for Head {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Head::Branch { repo, branch } => write!(f, "{repo}@{branch}"),
            Head::Local(path) => write!(f, "{}", path.display()),
        }
    }
}

/// Which of this host's reconciliations reads a head.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reader {
    /// The charters bound to projects, and their image layers.
    Projects,
    /// The host's manifest root, and the charters its documents register.
    Manifests,
}

/// How long the changes of one burst (an editor's save, a checkout) are gathered for before the
/// pass they call for.
const GATHERED_FOR: Duration = Duration::from_secs(1);

/// Moves not yet taken by a receiver; one that falls further behind is told it lagged.
const MOVED_CAPACITY: usize = 64;

/// The heads one reader reads.
#[derive(Default)]
struct Reading {
    /// Those its last whole pass read.
    kept: BTreeSet<Head>,
    /// Those read since.
    read: BTreeSet<Head>,
}

#[derive(Default)]
struct HeadState {
    /// A branch's revision as last observed; none until it has been, or after it failed.
    revision: Option<String>,
    watch: Option<PathWatch>,
}

/// A local path being watched, until dropped.
struct PathWatch {
    /// Something happened that the watch may not see past: the path or a directory above or below
    /// it came, went or was replaced.
    outdated: Arc<AtomicBool>,
    _watcher: Watcher,
}

#[derive(Default)]
struct Followed {
    heads: BTreeMap<Head, HeadState>,
    readers: BTreeMap<Reader, Reading>,
}

impl Followed {
    fn reads(&self, reader: Reader, head: &Head) -> bool {
        self.readers.get(&reader).is_some_and(|reading| reading.kept.contains(head) || reading.read.contains(head))
    }
}

/// The heads of the sources this host's reconciliation reads.
pub struct CharterHeads {
    followed: Mutex<Followed>,
    moved: broadcast::Sender<Head>,
    /// A local head is to be watched, or watched anew.
    unwatched: Arc<Notify>,
}

impl Default for CharterHeads {
    fn default() -> Self {
        Self { followed: Mutex::default(), moved: broadcast::channel(MOVED_CAPACITY).0, unwatched: Arc::default() }
    }
}

impl CharterHeads {
    fn followed(&self) -> MutexGuard<'_, Followed> {
        self.followed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `reader` reads `head`: it is followed.
    pub fn read(&self, reader: Reader, head: Head) {
        let mut followed = self.followed();
        followed.readers.entry(reader).or_default().read.insert(head.clone());
        if let std::collections::btree_map::Entry::Vacant(new) = followed.heads.entry(head) {
            let local = matches!(new.key(), Head::Local(_));
            new.insert(HeadState::default());
            if local {
                self.unwatched.notify_one();
            }
        }
    }

    /// A pass of `reader` read everything it reads: a head it did not read is no longer followed
    /// for it.
    pub fn settle(&self, reader: Reader) {
        let mut followed = self.followed();
        let reading = followed.readers.entry(reader).or_default();
        reading.kept = std::mem::take(&mut reading.read);
        let Followed { heads, readers } = &mut *followed;
        heads.retain(|head, _| readers.values().any(|reading| reading.kept.contains(head) || reading.read.contains(head)));
    }

    /// Tells `reader` of the moves of the heads it reads, from now on.
    pub fn moves(self: &Arc<Self>, reader: Reader) -> Moves {
        Moves { moved: self.moved.subscribe(), heads: Arc::clone(self), reader }
    }

    fn tell(&self, head: Head) {
        // No receiver is no one to wake.
        drop(self.moved.send(head));
    }

    /// Fetches each followed branch once, telling each one whose revision is not the one last
    /// observed: a branch observed for the first time, or again after a failure, is told too,
    /// since it may have moved after it was read. The branches that could not be observed, and why.
    pub async fn observe(&self, cache: &Path, vcs: &dyn Vcs) -> Vec<(Head, String)> {
        let heads = self.followed().heads.keys().cloned().collect::<Vec<_>>();
        let mut failed = Vec::new();
        for head in heads {
            let Head::Branch { repo, branch } = &head else { continue };
            let observed = match (GitRevisionedTree { vcs, cache, repo, limits: SOURCE_LIMITS }).resolve(branch).await {
                Ok(revision) => Some(revision),
                Err(error) => {
                    failed.push((head.clone(), error));
                    None
                }
            };
            let moved = match self.followed().heads.get_mut(&head) {
                Some(state) if state.revision != observed => {
                    state.revision = observed;
                    state.revision.is_some()
                }
                _ => false,
            };
            if moved {
                self.tell(head);
            }
        }
        failed
    }

    /// Watches each followed local path for as long as it is followed, telling of each change. One
    /// is told also as its watch begins, since it may have changed after it was read; one that
    /// cannot be watched is tried again, `failed` hearing why the first time.
    pub async fn watch_local(&self, failed: impl Fn(&Head, &str)) {
        let mut unwatchable = BTreeSet::new();
        let mut attempts = 0;
        loop {
            let due = self
                .followed()
                .heads
                .iter()
                .filter(|(_, state)| state.watch.as_ref().is_none_or(|watch| watch.outdated.load(Ordering::SeqCst)))
                .filter_map(|(head, _)| if let Head::Local(path) = head { Some(path.clone()) } else { None })
                .collect::<Vec<_>>();
            let mut still = BTreeSet::new();
            for path in due {
                let head = Head::Local(path.clone());
                let (moved, unwatched) = (self.moved.clone(), Arc::clone(&self.unwatched));
                let watched = flotilla_provider_runtime::probe::blocking(
                    "charter watch",
                    flotilla_provider_runtime::probe::PROBE_TIMEOUT,
                    move || PathWatch::of(path, moved, unwatched),
                )
                .await;
                match watched {
                    Ok(watch) => {
                        // Dropped where the head is no longer followed.
                        if let Some(state) = self.followed().heads.get_mut(&head) {
                            state.watch = Some(watch);
                        }
                        self.tell(head);
                    }
                    Err(error) => {
                        if !unwatchable.contains(&head) {
                            failed(&head, &error);
                        }
                        still.insert(head);
                    }
                }
            }
            attempts = if still.is_empty() { 0 } else { attempts + 1 };
            unwatchable = still;
            tokio::select! {
                () = self.unwatched.notified() => {}
                () = tokio::time::sleep(LOCAL_RETRY_BACKOFF.delay(attempts)), if attempts > 0 => {}
            }
        }
    }
}

/// The moves of the heads one reader reads.
pub struct Moves {
    moved: broadcast::Receiver<Head>,
    heads: Arc<CharterHeads>,
    reader: Reader,
}

impl Moves {
    /// Waits for the next move, or for having missed some.
    pub async fn next(&mut self) {
        loop {
            match self.moved.recv().await {
                Ok(head) if !self.heads.followed().reads(self.reader, &head) => {}
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => return,
                // `heads` holds the sender.
                Err(broadcast::error::RecvError::Closed) => std::future::pending().await,
            }
        }
    }

    /// Waits a burst of changes out, taking the moves it told of.
    pub async fn gathered(&mut self) {
        tokio::time::sleep(GATHERED_FOR).await;
        self.moved = self.moved.resubscribe();
    }
}

impl PathWatch {
    /// Watches everything below `path`, and the directories above it for `path` coming, going or
    /// being replaced, whether or not it is there now. Blocking.
    fn of(path: PathBuf, moved: broadcast::Sender<Head>, unwatched: Arc<Notify>) -> Result<Self, String> {
        let outdated = Arc::new(AtomicBool::new(false));
        let watcher = Watcher::new({
            let (path, outdated) = (path.clone(), Arc::clone(&outdated));
            move |told| {
                if !touches(&path, &told) {
                    return;
                }
                if outdates(&path, &told) {
                    outdated.store(true, Ordering::SeqCst);
                    unwatched.notify_one();
                }
                drop(moved.send(Head::Local(path.clone())));
            }
        });
        let watched = watcher.and_then(|mut watcher| {
            let mut nearest = true;
            for above in above(&path, std::env::home_dir().as_deref()) {
                let above = watcher.watch(above);
                // The nearest tells of the path itself; one further up may be closed to this user.
                if std::mem::take(&mut nearest) {
                    above?;
                }
            }
            if path.exists() {
                watcher.watch_below(&path)?;
            }
            Ok(watcher)
        });
        let watcher = watched.map_err(|error| format!("watch {}: {error}", path.display()))?;
        Ok(Self { outdated, _watcher: watcher })
    }
}

/// The directories above `path` to watch for it coming, going or being replaced, nearest first.
///
/// The nearest there is tells of the next name on the way. One that holds a link on the way tells of
/// the link pointed elsewhere. Any other is watched only for being renamed or removed itself, which
/// `home` and the directories above it are not while this runs: the home directory is the busiest.
fn above<'a>(path: &'a Path, home: Option<&Path>) -> Vec<&'a Path> {
    let mut watched = Vec::new();
    let mut below = path;
    for directory in path.ancestors().skip(1) {
        let holds_link = below.is_symlink();
        below = directory;
        if directory.is_dir() && (watched.is_empty() || holds_link || !home.is_some_and(|home| home.starts_with(directory))) {
            watched.push(directory);
        }
    }
    watched
}

/// Whether `told` may change what is read at `path`. Git's own record of a checkout below it does not.
fn touches(path: &Path, told: &Told) -> bool {
    let below = |changed: &Path| changed.strip_prefix(path).is_ok_and(|below| below.components().all(|part| part.as_os_str() != ".git"));
    match told {
        Told::Name(changed) => below(changed) || path.starts_with(changed),
        Told::Content(changed) => below(changed),
        Told::Missed => true,
    }
}

/// Whether a watch of `path` may not see past `told`: a directory made, removed or renamed, or what
/// was missed.
fn outdates(path: &Path, told: &Told) -> bool {
    match told {
        Told::Name(changed) => path.starts_with(changed) || changed.is_dir(),
        Told::Content(_) => false,
        Told::Missed => true,
    }
}

#[cfg(test)]
mod tests {
    use flotilla_discovery_testkit::DiscoveryMockRunner;
    use flotilla_vcs::vcs::FlotillaVcs;

    use super::*;

    const READER: Reader = Reader::Projects;

    async fn told(moves: &mut Moves) {
        tokio::time::timeout(Duration::from_secs(10), moves.next()).await.expect("told");
    }

    async fn untold(moves: &mut Moves) {
        // Real time, since the file system tells on a thread of its own.
        assert!(tokio::time::timeout(Duration::from_millis(300), moves.next()).await.is_err(), "nothing moved");
    }

    /// Takes the moves told so far, once no more come.
    async fn quiet(moves: &mut Moves) {
        while tokio::time::timeout(Duration::from_millis(300), moves.next()).await.is_ok() {}
    }

    // A followed directory is told as each change of what is below it is made, a directory made
    // since included, and not for reads, Git's record or a neighbour; one no reader reads any more
    // is not watched.
    #[tokio::test]
    async fn a_followed_directory_is_told_as_it_changes() {
        let parent = tempfile::tempdir().unwrap();
        let charter = parent.path().join("charter");
        std::fs::create_dir_all(charter.join(".git")).unwrap();
        let project = charter.join("project.yaml");
        std::fs::write(&project, "name: a\n").unwrap();
        let heads = Arc::new(CharterHeads::default());
        let (mut moves, mut others) = (heads.moves(READER), heads.moves(Reader::Manifests));
        let head = Head::Local(charter.clone());
        heads.read(READER, head.clone());
        heads.settle(READER);
        let watching = Arc::clone(&heads);
        let watching = tokio::spawn(async move { watching.watch_local(|_, error| panic!("{error}")).await });

        quiet(&mut moves).await;
        std::fs::read(&project).unwrap();
        std::fs::write(charter.join(".git/index"), "").unwrap();
        std::fs::write(parent.path().join("other"), "").unwrap();
        untold(&mut moves).await;

        std::fs::write(&project, "name: b\n").unwrap();
        told(&mut moves).await;
        quiet(&mut moves).await;
        std::fs::create_dir(charter.join("image")).unwrap();
        told(&mut moves).await;
        quiet(&mut moves).await;
        std::fs::write(charter.join("image/base"), "").unwrap();
        told(&mut moves).await;
        quiet(&mut moves).await;
        untold(&mut others).await;

        heads.settle(READER);
        std::fs::write(&project, "name: c\n").unwrap();
        untold(&mut moves).await;
        watching.abort();
    }

    // A directory is told as it appears, however much of its path was missing, and as another
    // takes its place.
    #[tokio::test]
    async fn a_directory_is_followed_through_its_absence() {
        let parent = tempfile::tempdir().unwrap();
        let charter = parent.path().join("later/charter");
        let heads = Arc::new(CharterHeads::default());
        let mut moves = heads.moves(READER);
        heads.read(READER, Head::Local(charter.clone()));
        let watching = Arc::clone(&heads);
        let watching = tokio::spawn(async move { watching.watch_local(|_, error| panic!("{error}")).await });

        for _ in 0..2 {
            quiet(&mut moves).await;
            std::fs::create_dir_all(&charter).unwrap();
            told(&mut moves).await;
            quiet(&mut moves).await;
            std::fs::write(charter.join("project.yaml"), "name: a\n").unwrap();
            told(&mut moves).await;
            quiet(&mut moves).await;
            std::fs::rename(parent.path().join("later"), parent.path().join("aside")).unwrap();
            told(&mut moves).await;
            std::fs::remove_dir_all(parent.path().join("aside")).unwrap();
        }
        watching.abort();
    }

    // The home directory is watched only where it is the nearest to the charter or holds a link to it.
    #[cfg(unix)]
    #[test]
    fn a_home_directory_is_watched_only_where_it_tells_of_the_charter() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let home = root.join("home");
        let fleet = home.join("work/fleet");
        std::fs::create_dir_all(&fleet).unwrap();
        std::os::unix::fs::symlink(home.join("work"), home.join("linked")).unwrap();
        let above = |path: PathBuf| above(&path, Some(&home)).into_iter().map(Path::to_owned).collect::<Vec<_>>();

        assert_eq!(above(fleet.join("charter")), [fleet.clone(), home.join("work")]);
        assert_eq!(above(home.join("charter")), std::slice::from_ref(&home));
        assert_eq!(above(home.join("later/on/charter")), std::slice::from_ref(&home));
        assert_eq!(above(home.join("linked/fleet")), [home.join("linked"), home.clone()]);
        assert_eq!(above(root.join("other/charter"))[0], root);
    }

    // A directory above the charter's own is told of as it is renamed, and as a link to it is pointed elsewhere.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_charter_is_followed_through_a_directory_further_above_it() {
        let root = tempfile::tempdir().unwrap();
        for release in ["one", "two"] {
            std::fs::create_dir_all(root.path().join(release).join("fleet/charter")).unwrap();
        }
        let current = root.path().join("current");
        std::os::unix::fs::symlink(root.path().join("one"), &current).unwrap();
        let heads = Arc::new(CharterHeads::default());
        let mut moves = heads.moves(READER);
        heads.read(READER, Head::Local(current.join("fleet/charter")));
        let watching = Arc::clone(&heads);
        let watching = tokio::spawn(async move { watching.watch_local(|_, error| panic!("{error}")).await });

        quiet(&mut moves).await;
        std::os::unix::fs::symlink(root.path().join("two"), root.path().join("next")).unwrap();
        std::fs::rename(root.path().join("next"), &current).unwrap();
        told(&mut moves).await;
        quiet(&mut moves).await;
        std::fs::write(current.join("fleet/charter/project.yaml"), "name: a\n").unwrap();
        told(&mut moves).await;
        quiet(&mut moves).await;
        std::fs::rename(root.path().join("two"), root.path().join("aside")).unwrap();
        told(&mut moves).await;
        watching.abort();
    }

    // A branch that cannot be fetched says so; a local path is not fetched.
    #[tokio::test]
    async fn only_a_branch_is_fetched() {
        let cache = tempfile::tempdir().unwrap();
        let vcs = FlotillaVcs::object_cache(Arc::new(DiscoveryMockRunner::builder().build()));
        let heads = CharterHeads::default();
        heads.read(READER, Head::Local(cache.path().join("absent")));
        assert_eq!(heads.observe(cache.path(), &vcs).await, []);
        let branch = Head::Branch { repo: "https://forge.example/fleet".into(), branch: "main".into() };
        heads.read(READER, branch.clone());
        let failed = heads.observe(cache.path(), &vcs).await;
        assert_eq!(failed.into_iter().map(|(head, _)| head).collect::<Vec<_>>(), [branch]);
    }
}
