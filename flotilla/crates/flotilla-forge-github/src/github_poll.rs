//! Poll state for the GitHub pull request poll: loaded once, held, and written only when it
//! changed. [`Collection::forget_unasked`] drops what nothing follows any more.
use std::{
    collections::{BTreeMap, HashMap},
    ops::{Deref, DerefMut},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};

use rigging_alloc::held::{contents, nodes, Claim, Figure, HeapBytes};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use tokio::{sync::OwnedMutexGuard, time::Instant};

use crate::{cache_directory::CacheDirectory, pull_revision::hashed};

/// Observers that alternate between subjects each still follow them; an hour outlasts every
/// observer's cadence. A subject followed again after it costs one fetch.
const FORGOTTEN_AFTER: Duration = Duration::from_secs(60 * 60);

/// The followed pull requests, by number. Every write goes through a method that notes whether it
/// changed anything.
#[derive(Clone, Default, Serialize, Deserialize, HeapBytes)]
pub struct Collection {
    revisions: BTreeMap<String, String>,
    details: BTreeMap<String, Value>,
    #[serde(skip)]
    #[heap(with = asked_bytes)]
    asked_for: BTreeMap<String, Instant>,
    #[serde(skip)]
    changed: bool,
}

fn asked_bytes(asked: &BTreeMap<String, Instant>) -> usize {
    nodes::<String, Instant>(asked.len()) + contents(asked.keys())
}

fn put<T: PartialEq>(map: &mut BTreeMap<String, T>, id: &str, value: T) -> bool {
    if map.get(id) == Some(&value) {
        return false;
    }
    map.insert(id.to_owned(), value);
    true
}

impl Collection {
    pub fn revision(&self, id: &str) -> Option<&str> {
        self.revisions.get(id).map(String::as_str)
    }
    pub fn detail(&self, id: &str) -> Option<&Value> {
        self.details.get(id)
    }
    /// A detail as the type it was recorded from.
    pub fn decode_detail<T: DeserializeOwned>(&self, id: &str) -> Option<Result<T, String>> {
        self.details.get(id).map(|detail| T::deserialize(detail).map_err(|error| error.to_string()))
    }

    /// Keep `detail`, read at `revision`.
    pub fn record(&mut self, id: &str, revision: String, detail: Value) {
        self.changed |= put(&mut self.revisions, id, revision);
        self.changed |= put(&mut self.details, id, detail);
    }

    /// Drop what is kept of `id`: the next poll reads it whole.
    pub fn forget(&mut self, id: &str) {
        self.asked_for.remove(id);
        self.changed |= self.revisions.remove(id).is_some();
        self.changed |= self.details.remove(id).is_some();
    }

    /// Drop what nothing has asked for in an hour. What a file held counts as asked for when it
    /// is loaded.
    pub fn forget_unasked(&mut self, asked: impl IntoIterator<Item = String>) {
        let now = Instant::now();
        self.asked_for.extend(asked.into_iter().map(|id| (id, now)));
        for id in self.details.keys() {
            if !self.asked_for.contains_key(id) {
                self.asked_for.insert(id.clone(), now);
            }
        }
        let unasked = self.asked_for.iter().filter(|(_, at)| now.duration_since(**at) >= FORGOTTEN_AFTER);
        for id in unasked.map(|(id, _)| id.clone()).collect::<Vec<_>>() {
            self.forget(&id);
        }
    }

    /// Bring the revisions an older build stored to the form this one compares.
    pub fn upgrade(&mut self, revision: impl Fn(&str) -> String) {
        for stored in self.revisions.values_mut() {
            let upgraded = revision(stored);
            if upgraded != *stored {
                *stored = upgraded;
                self.changed = true;
            }
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize, HeapBytes)]
pub struct PollState {
    /// Shim `poll-file-issues`: always empty. An older build refuses a file without it, and would
    /// observe no pull request after a rollback.
    issues: Collection,
    pub pulls: Collection,
}

impl PollState {
    fn changed(&self) -> bool {
        self.pulls.changed
    }

    fn saved(&mut self) {
        self.pulls.changed = false;
    }
}

/// A state held, and a claim on what it holds.
struct Loaded {
    state: PollState,
    claim: Claim,
}

struct Slot {
    /// None until its first poll has loaded it.
    state: Arc<tokio::sync::Mutex<Option<Loaded>>>,
    opened: Instant,
}

/// The poll states of one host, each loaded once and held. Clones share them: a provider is
/// rebuilt for each observation, so its factory holds this for the daemon's life.
#[derive(Clone, Default)]
pub struct PollCache {
    directory: Option<CacheDirectory>,
    held: Arc<Mutex<BTreeMap<String, Slot>>>,
}

impl From<PathBuf> for PollCache {
    fn from(directory: PathBuf) -> Self {
        Self { directory: Some(directory.into()), held: Arc::default() }
    }
}

impl PollCache {
    /// `key`'s state, for one poll at a time. The first poll loads it and passes it through
    /// `upgrade`. A key nothing opened in an hour is let go; its file stays for the sweep.
    pub async fn open(&self, key: &str, upgrade: impl FnOnce(&mut PollState)) -> Result<OpenPoll, String> {
        let state = {
            let mut held = self.held.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let now = Instant::now();
            held.retain(|_, slot| Arc::strong_count(&slot.state) > 1 || now.duration_since(slot.opened) < FORGOTTEN_AFTER);
            let slot = held.entry(key.to_owned()).or_insert_with(|| Slot { state: Arc::default(), opened: now });
            slot.opened = now;
            Arc::clone(&slot.state)
        };
        let mut state = state.lock_owned().await;
        if state.is_none() {
            let mut loaded = match &self.directory {
                Some(directory) => {
                    directory.read::<PollState>(key).map_err(|error| format!("read durable poll cursor: {error}"))?.unwrap_or_default()
                }
                None => PollState::default(),
            };
            upgrade(&mut loaded);
            static FIGURE: LazyLock<Arc<Figure>> = LazyLock::new(|| Figure::new("GitHub poll states"));
            *state = Some(Loaded { state: loaded, claim: FIGURE.claim(0, 1) });
        }
        Ok(OpenPoll { directory: self.directory.clone(), key: key.to_owned(), state })
    }
}

/// One key's state while its poll runs.
pub struct OpenPoll {
    directory: Option<CacheDirectory>,
    key: String,
    state: OwnedMutexGuard<Option<Loaded>>,
}

impl Drop for OpenPoll {
    fn drop(&mut self) {
        if let Some(Loaded { state, claim }) = &mut *self.state {
            claim.set(self.key.heap_bytes() + state.heap_bytes());
        }
    }
}

impl OpenPoll {
    /// Write what changed since the last write that succeeded; nothing where nothing did.
    pub fn save(&mut self) -> Result<(), String> {
        if let Some(directory) = &self.directory {
            if self.changed() {
                directory.write(&self.key, &**self)?;
            } else {
                directory.used(&self.key);
            }
        }
        self.saved();
        Ok(())
    }
}

impl Deref for OpenPoll {
    type Target = PollState;
    fn deref(&self) -> &PollState {
        &self.state.as_ref().expect("an open poll is loaded").state
    }
}

impl DerefMut for OpenPoll {
    fn deref_mut(&mut self) -> &mut PollState {
        &mut self.state.as_mut().expect("an open poll is loaded").state
    }
}

/// What a provider factory holds for the daemon's life: the REST replies every GitHub provider
/// shares on disk, and its own poll states.
#[derive(Clone)]
pub struct ForgeCache {
    pub rest: CacheDirectory,
    pub polls: PollCache,
}

impl ForgeCache {
    /// The host login's cache.
    pub fn under(state_dir: &Path) -> Self {
        Self::within(state_dir.join("forge-cache/github"))
    }

    /// `credential`'s cache: what one credential read is never served to another.
    pub fn of_credential(state_dir: &Path, credential: &str) -> Self {
        Self::within(state_dir.join("forge-cache/github/credentials").join(hashed(credential).replace(':', "-")))
    }

    fn within(github: PathBuf) -> Self {
        Self { rest: github.join("rest").into(), polls: github.join("observations").into() }
    }
}

/// One [`ForgeCache`] for each identity GitHub is read as, shared by every provider built for it.
#[derive(Default)]
pub struct ForgeCaches(Mutex<HashMap<Option<String>, ForgeCache>>);

impl ForgeCaches {
    /// The cache of `credential`, or of the host login.
    pub fn of(&self, credential: Option<&str>, state_dir: &Path) -> ForgeCache {
        let mut caches = self.0.lock().expect("forge caches lock");
        caches
            .entry(credential.map(str::to_owned))
            .or_insert_with(|| match credential {
                Some(credential) => ForgeCache::of_credential(state_dir, credential),
                None => ForgeCache::under(state_dir),
            })
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // #5149: a change whose write failed is written by the next save, without another change; and
    // one key's poll does not wait for another's.
    #[tokio::test]
    async fn a_write_that_failed_is_made_by_the_next_save() {
        let root = tempfile::tempdir().expect("directory");
        let directory = root.path().join("polls");
        let cache = PollCache::from(directory.clone());
        let mut poll = cache.open("first", |_| ()).await.expect("nothing stored yet");
        std::fs::write(&directory, "in the way").expect("a file where the directory goes");
        poll.pulls.record("1", "2026-12-20T00:00:00Z".into(), Value::Null);
        poll.save().expect_err("nowhere to write");
        std::fs::remove_file(&directory).expect("cleared");
        cache.open("second", |_| ()).await.expect("served while the first is polled");
        poll.save().expect("written");
        let stored = PollCache::from(directory).open("first", |_| ()).await.expect("stored");
        assert_eq!(stored.pulls.revision("1"), Some("2026-12-20T00:00:00Z"));
    }

    // Behaviour: what a poll's state says it holds is what letting it go frees, as it was left by
    // its last poll.
    #[tokio::test]
    async fn a_state_claims_what_dropping_it_frees() {
        let live = || rigging_alloc::thread().expect("counters").sum().live_bytes();
        let cache = PollCache::default();
        for round in 0..3 {
            let mut open = cache.open("polled", |_| ()).await.expect("open");
            for n in 0..200 {
                let detail = serde_json::json!({"title": format!("Change {n} of round {round}"), "labels": ["bug", "daemon"], "body": "said ".repeat(80)});
                open.pulls.record(&n.to_string(), format!("revision-{round}-{n:032x}"), detail);
            }
        }
        let slot = cache.held.lock().expect("held").remove("polled").expect("the slot");
        let claimed = slot.state.lock().await.as_ref().expect("loaded").claim.bytes();
        let before = live();
        drop(slot);
        let freed = before - live();
        assert!((claimed - freed).abs() * 10 <= freed, "claimed {claimed}, freed {freed}");
    }
}
