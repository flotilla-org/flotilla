//! Content-addressed blob storage. Fleet stores are caches of the durable local
//! write path; no caller needs fleet credentials or network availability.

mod fleet;
#[cfg(test)]
pub(crate) mod s3_stand_in;

pub use fleet::{FleetStore, S3Credentials};

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use flotilla_protocol::BlobSyncStatus;
use flotilla_resources::artifact::{blob_digest_of, is_blob_digest, BLOB_DIGEST_RULE};
use rigging_alloc::held::{self, Claim, Figure, HeapBytes, Table};
use rigging_process::atomic_write::{write_atomic_async, Durability};
use sha2::{Digest, Sha256};
use tokio::sync::{broadcast, Mutex, Notify};

/// Failed fleet sync passes retried on a backoff before only a queued blob retries.
#[derive(Debug, Clone, PartialEq, Eq, Hash, HeapBytes)]
pub struct BlobDigest(String);

impl BlobDigest {
    pub fn of(bytes: &[u8]) -> Self {
        Self(blob_digest_of(bytes))
    }
    pub fn parse(value: &str) -> Result<Self, String> {
        if !is_blob_digest(value) {
            return Err(format!("blob digest must be {BLOB_DIGEST_RULE}"));
        }
        Ok(Self(value.to_string()))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    fn verify(&self, bytes: &[u8]) -> Result<(), String> {
        if Self::of(bytes) == *self {
            Ok(())
        } else {
            Err(format!("blob digest mismatch for {}", self.0))
        }
    }
}

/// Other hosts, read for a blob through their front doors.
#[async_trait]
pub trait BlobPeers: Send + Sync {
    /// `digest`'s bytes from the first host that holds them; none when no host reached does.
    async fn read(&self, digest: &BlobDigest) -> Result<Option<Vec<u8>>, String>;
}

#[async_trait]
pub trait BlobStore: Send + Sync {
    async fn put(&self, bytes: &[u8]) -> Result<BlobDigest, String>;
    /// Stores without HTTP metadata (local and in-memory stores) may use the
    /// default. Fleet stores that serve blobs must override it.
    async fn put_with_media_type(&self, bytes: &[u8], _media_type: &str) -> Result<BlobDigest, String> {
        self.put(bytes).await
    }
    async fn get(&self, digest: &BlobDigest) -> Result<Option<Vec<u8>>, String>;
    async fn has(&self, digest: &BlobDigest) -> Result<bool, String>;
    async fn delete(&self, digest: &BlobDigest) -> Result<(), String>;

    async fn put_file(&self, path: &Path) -> Result<(BlobDigest, u64), String> {
        let bytes = tokio::fs::read(path).await.map_err(|error| error.to_string())?;
        let digest = self.put(&bytes).await?;
        Ok((digest, bytes.len() as u64))
    }
    async fn put_file_with_media_type(&self, path: &Path, media_type: &str) -> Result<(BlobDigest, u64), String> {
        let bytes = tokio::fs::read(path).await.map_err(|error| error.to_string())?;
        let digest = self.put_with_media_type(&bytes, media_type).await?;
        Ok((digest, bytes.len() as u64))
    }

    async fn get_file(&self, digest: &BlobDigest, path: &Path) -> Result<Option<u64>, String> {
        let Some(bytes) = self.get(digest).await? else { return Ok(None) };
        tokio::fs::write(path, &bytes).await.map_err(|error| error.to_string())?;
        Ok(Some(bytes.len() as u64))
    }

    /// `digest` was put for an artifact whose write then failed, so nothing may reference it. A
    /// store whose blobs artifact retention collects tells it; others need do nothing.
    fn unwritten(&self, _digest: &BlobDigest) {}
}

#[derive(Default)]
pub struct MemoryBlobStore {
    blobs: Mutex<HashMap<BlobDigest, Vec<u8>>>,
}

#[async_trait]
impl BlobStore for MemoryBlobStore {
    async fn put(&self, bytes: &[u8]) -> Result<BlobDigest, String> {
        let digest = BlobDigest::of(bytes);
        self.blobs.lock().await.insert(digest.clone(), bytes.to_vec());
        Ok(digest)
    }
    async fn get(&self, digest: &BlobDigest) -> Result<Option<Vec<u8>>, String> {
        let bytes = self.blobs.lock().await.get(digest).cloned();
        if let Some(bytes) = &bytes {
            digest.verify(bytes)?;
        }
        Ok(bytes)
    }
    async fn has(&self, digest: &BlobDigest) -> Result<bool, String> {
        Ok(self.blobs.lock().await.contains_key(digest))
    }
    async fn delete(&self, digest: &BlobDigest) -> Result<(), String> {
        self.blobs.lock().await.remove(digest);
        Ok(())
    }
}

pub struct LocalBlobStore {
    root: PathBuf,
}

impl LocalBlobStore {
    pub fn new(state_dir: &Path) -> Self {
        Self { root: state_dir.join("blobs/sha256") }
    }
    fn path(&self, digest: &BlobDigest) -> PathBuf {
        self.root.join(&digest.0[..2]).join(&digest.0[2..])
    }
    async fn write_digest(&self, digest: &BlobDigest, bytes: &[u8]) -> Result<(), String> {
        let path = self.path(digest);
        let parent = path.parent().expect("blob path has parent");
        tokio::fs::create_dir_all(parent).await.map_err(|error| format!("create blob directory: {error}"))?;
        // Re-read an existing blob so a repeated put can repair corruption.
        // The read costs O(blob size), but a plain stat would preserve a bad copy.
        // A copy that cannot be marked written now is written again instead.
        if self.get(digest).await.ok().flatten().is_some() && touch(&path).await.is_ok() {
            return Ok(());
        }
        write_atomic_async(&path, bytes, None, Durability::File).await.map_err(|error| error.to_string())
    }

    async fn verified_file_size(&self, digest: &BlobDigest) -> Result<Option<u64>, String> {
        use tokio::io::AsyncReadExt;
        let mut file = match tokio::fs::File::open(self.path(digest)).await {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.to_string()),
        };
        let mut hash = Sha256::new();
        let mut size = 0_u64;
        // This buffer lives across reads; keep it off the async poll stack.
        let mut chunk = vec![0_u8; 65536];
        loop {
            let read = file.read(&mut chunk).await.map_err(|error| error.to_string())?;
            if read == 0 {
                break;
            }
            hash.update(&chunk[..read]);
            size += read as u64;
        }
        if format!("{:x}", hash.finalize()) == digest.as_str() {
            Ok(Some(size))
        } else {
            Err(format!("blob digest mismatch for {}", digest.as_str()))
        }
    }

    /// Copies `source` rather than reading it whole for `write_atomic`: a blob file may be large.
    /// The copy keeps the source's mode.
    async fn write_file(&self, digest: &BlobDigest, source: &Path) -> Result<(), String> {
        let path = self.path(digest);
        let parent = path.parent().expect("blob path has parent");
        tokio::fs::create_dir_all(parent).await.map_err(|error| error.to_string())?;
        if self.verified_file_size(digest).await.ok().flatten().is_some() && touch(&path).await.is_ok() {
            return Ok(());
        }
        let temp = parent.join(format!(".{}-{}.tmp", digest.as_str(), uuid::Uuid::new_v4()));
        let result = async {
            tokio::fs::copy(source, &temp).await.map_err(|error| error.to_string())?;
            tokio::fs::File::open(&temp).await.map_err(|error| error.to_string())?.sync_all().await.map_err(|error| error.to_string())?;
            tokio::fs::rename(&temp, &path).await.map_err(|error| error.to_string())
        }
        .await;
        if result.is_err() {
            let _ = tokio::fs::remove_file(&temp).await;
        }
        result
    }
    pub async fn digests(&self) -> Result<Vec<BlobDigest>, String> {
        let mut result = Vec::new();
        let mut prefixes = match tokio::fs::read_dir(&self.root).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(result),
            Err(error) => return Err(format!("read blob directory: {error}")),
        };
        while let Some(prefix) = prefixes.next_entry().await.map_err(|error| error.to_string())? {
            if !prefix.file_type().await.map_err(|error| error.to_string())?.is_dir() {
                continue;
            }
            let Some(head) = prefix.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let mut entries = tokio::fs::read_dir(prefix.path()).await.map_err(|error| error.to_string())?;
            while let Some(entry) = entries.next_entry().await.map_err(|error| error.to_string())? {
                if !entry.file_type().await.map_err(|error| error.to_string())?.is_file() {
                    continue;
                }
                let Some(tail) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                if let Ok(digest) = BlobDigest::parse(&format!("{head}{tail}")) {
                    result.push(digest);
                }
            }
        }
        result.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(result)
    }
}

#[async_trait]
impl BlobStore for LocalBlobStore {
    async fn put(&self, bytes: &[u8]) -> Result<BlobDigest, String> {
        let digest = BlobDigest::of(bytes);
        self.write_digest(&digest, bytes).await?;
        Ok(digest)
    }
    async fn get(&self, digest: &BlobDigest) -> Result<Option<Vec<u8>>, String> {
        match tokio::fs::read(self.path(digest)).await {
            Ok(bytes) => {
                digest.verify(&bytes)?;
                Ok(Some(bytes))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!("read local blob {}: {error}", digest.0)),
        }
    }
    async fn has(&self, digest: &BlobDigest) -> Result<bool, String> {
        Ok(tokio::fs::try_exists(self.path(digest)).await.map_err(|error| error.to_string())?)
    }
    async fn delete(&self, digest: &BlobDigest) -> Result<(), String> {
        match tokio::fs::remove_file(self.path(digest)).await {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.to_string()),
        }
    }
}

/// A local write returns as soon as the atomic local put succeeds. Markers are
/// per fleet target, so a restart can continue uploading only missing copies.
pub struct TieredBlobStore {
    local: Arc<LocalBlobStore>,
    fleet: Vec<FleetTarget>,
    markers: PathBuf,
    media_types: PathBuf,
    wake: Notify,
    inventory: Mutex<SyncInventory>,
    sync_lock: Mutex<()>,
    /// A put's write of a blob and a collection's judgement and deletion of it, one at a time:
    /// a collection judging a copy past its grace never deletes it after a put has written it
    /// again. Striped by the digest's first hex digit.
    writing: [Mutex<()>; 16],
    /// The blobs put for artifacts whose write then failed, told to artifact retention.
    unwritten: broadcast::Sender<BlobDigest>,
    /// The blobs each fleet target now holds, told to the artifacts that name them.
    uploaded: broadcast::Sender<BlobDigest>,
    _told_held: Claim,
    /// The other hosts a blob this host's tiers miss is read from: a record replicated here may
    /// name a blob put at its home.
    peers: std::sync::OnceLock<Arc<dyn BlobPeers>>,
}

/// How many unwritten blobs retention may fall behind by before it sweeps the stores instead: each is
/// one artifact whose write failed.
const UNWRITTEN: usize = 32;

/// How many uploads their recorder may fall behind by before it looks at every artifact awaiting one:
/// a sync after an outage uploads many in a row, and a look that fails leaves the rest unrecorded.
const UPLOADED: usize = 256;

struct SyncInventory {
    initialized: bool,
    known: Table<BlobDigest, ()>,
    pending: Table<BlobDigest, HashSet<String>>,
    last_error: Option<String>,
    figure: Arc<Figure>,
}

impl Default for SyncInventory {
    fn default() -> Self {
        let figure = Figure::new("blob sync");
        Self { initialized: false, known: Table::default(), pending: Table::default(), last_error: None, figure }
    }
}

impl SyncInventory {
    /// Says what is held now.
    fn reckon(&self) {
        self.figure.set(self.known.heap_bytes() + self.pending.heap_bytes(), self.known.len());
    }

    /// Holds `digest`, wanted by the targets in `missing`.
    fn hold(&mut self, digest: &BlobDigest, missing: HashSet<String>) {
        self.known.insert(digest.clone(), ());
        if missing.is_empty() {
            self.pending.remove(digest);
        } else {
            self.pending.insert(digest.clone(), missing);
        }
        self.reckon();
    }

    fn forget(&mut self, digest: &BlobDigest) {
        self.known.remove(digest);
        self.pending.remove(digest);
        self.reckon();
    }

    fn status(&self) -> BlobSyncStatus {
        BlobSyncStatus { pending_count: self.pending.values().map(HashSet::len).sum(), last_error: self.last_error.clone() }
    }

    /// Records how the last pass ended. The error text is unbounded, so it is logged when it
    /// changes rather than carried by a metric.
    fn set_last_error(&mut self, error: Option<String>) {
        if error != self.last_error {
            match &error {
                Some(error) => tracing::warn!(%error, "blob fleet sync failing"),
                None => tracing::info!("blob fleet sync recovered"),
            }
        }
        self.last_error = error;
    }
}

#[async_trait]
impl flotilla_core::in_process::local_host::BlobSyncReading for TieredBlobStore {
    async fn blob_sync(&self) -> BlobSyncStatus {
        self.status().await
    }
}

struct FleetTarget {
    id: String,
    store: Arc<dyn BlobStore>,
}

impl TieredBlobStore {
    pub fn new(state_dir: &Path, fleet: Vec<(String, Arc<dyn BlobStore>)>) -> Self {
        let fleet = fleet.into_iter().map(|(id, store)| FleetTarget { id, store }).collect();
        Self::with_targets(state_dir, fleet)
    }
    fn with_targets(state_dir: &Path, fleet: Vec<FleetTarget>) -> Self {
        let ((unwritten, uploaded), _told_held) =
            held::made("blobs being told", || (broadcast::channel(UNWRITTEN).0, broadcast::channel(UPLOADED).0));
        Self {
            local: Arc::new(LocalBlobStore::new(state_dir)),
            fleet,
            markers: state_dir.join("blob-sync"),
            media_types: state_dir.join("blob-media-types"),
            wake: Notify::new(),
            inventory: Mutex::new(SyncInventory::default()),
            sync_lock: Mutex::new(()),
            writing: std::array::from_fn(|_| Mutex::new(())),
            unwritten,
            uploaded,
            _told_held,
            peers: std::sync::OnceLock::new(),
        }
    }
    async fn writing(&self, digest: &BlobDigest) -> tokio::sync::MutexGuard<'_, ()> {
        let stripe = u8::from_str_radix(&digest.as_str()[..1], 16).expect("a digest is hex");
        self.writing[usize::from(stripe)].lock().await
    }
    /// Marks each fleet copy already synced written now, as the put's local copy is.
    async fn touch_markers(&self, digest: &BlobDigest) -> Result<(), String> {
        for target in &self.fleet {
            let marker = self.marker(&target.id, digest);
            if tokio::fs::try_exists(&marker).await.map_err(|error| error.to_string())? {
                touch(&marker).await?;
            }
        }
        Ok(())
    }
    /// The blobs put for artifacts whose write failed from now on.
    pub fn follow_unwritten(&self) -> broadcast::Receiver<BlobDigest> {
        self.unwritten.subscribe()
    }
    /// The blobs whose upload to every fleet target lands from now on.
    pub fn follow_uploaded(&self) -> broadcast::Receiver<BlobDigest> {
        self.uploaded.subscribe()
    }
    /// `digest`'s bytes from another host, kept in the local tier; none while no host reached holds
    /// them.
    async fn read_peers(&self, digest: &BlobDigest) -> Result<Option<Vec<u8>>, String> {
        let Some(peers) = self.peers.get() else { return Ok(None) };
        let Some(bytes) = peers.read(digest).await? else { return Ok(None) };
        digest.verify(&bytes)?;
        self.local.write_digest(digest, &bytes).await?;
        Ok(Some(bytes))
    }

    /// `digest`'s bytes from this host's tiers, the local one first: what it answers another
    /// host's read with, never asking a peer in turn.
    pub async fn held(&self, digest: &BlobDigest) -> Result<Option<Vec<u8>>, String> {
        let mut error = match self.local.get(digest).await {
            Ok(Some(bytes)) => return Ok(Some(bytes)),
            Ok(None) => None,
            Err(error) => Some(error),
        };
        for target in &self.fleet {
            match target.store.get(digest).await {
                Ok(Some(bytes)) => {
                    if let Err(failure) = digest.verify(&bytes) {
                        error = Some(failure);
                        continue;
                    }
                    self.local.write_digest(digest, &bytes).await?;
                    let marker = self.marker(&target.id, digest);
                    tokio::fs::create_dir_all(marker.parent().expect("marker has parent")).await.map_err(|error| error.to_string())?;
                    tokio::fs::write(marker, b"").await.map_err(|error| error.to_string())?;
                    self.queue_new(digest, Some(&target.id)).await;
                    return Ok(Some(bytes));
                }
                Ok(None) => {}
                Err(failure) => error = Some(failure),
            }
        }
        match error {
            Some(error) => Err(error),
            None => Ok(None),
        }
    }

    /// The hosts a blob none of this host's tiers holds is read from; the first install stands,
    /// as each of a daemon's routers installs the same store.
    pub fn install_peers(&self, peers: Arc<dyn BlobPeers>) {
        let _ = self.peers.set(peers);
    }

    /// Whether `digest`, put here, is held by every fleet target: none is left to upload it to.
    pub async fn uploaded(&self, digest: &BlobDigest) -> bool {
        let inventory = self.inventory.lock().await;
        inventory.known.contains_key(digest) && !inventory.pending.contains_key(digest)
    }
    /// Local blobs, replicated to the fleet's `stores`.
    pub fn over(state_dir: &Path, stores: &[Arc<FleetStore>]) -> Self {
        let target = |store: &Arc<FleetStore>| FleetTarget { id: store.id().to_owned(), store: Arc::clone(store) as Arc<dyn BlobStore> };
        Self::with_targets(state_dir, stores.iter().map(target).collect())
    }
    fn marker(&self, id: &str, digest: &BlobDigest) -> PathBuf {
        self.markers.join(id).join(digest.as_str())
    }
    async fn record_media_type(&self, digest: &BlobDigest, media_type: &str) -> Result<(), String> {
        tokio::fs::create_dir_all(&self.media_types).await.map_err(|error| error.to_string())?;
        let path = self.media_types.join(digest.as_str());
        if tokio::fs::try_exists(&path).await.map_err(|error| error.to_string())? {
            return Ok(());
        }
        let temp = self.media_types.join(format!(".{}-{}.tmp", digest.as_str(), uuid::Uuid::new_v4()));
        let result = async {
            use tokio::io::AsyncWriteExt;
            let mut file =
                tokio::fs::OpenOptions::new().write(true).create_new(true).open(&temp).await.map_err(|error| error.to_string())?;
            file.write_all(media_type.as_bytes()).await.map_err(|error| error.to_string())?;
            file.sync_all().await.map_err(|error| error.to_string())?;
            match tokio::fs::hard_link(&temp, &path).await {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
                Err(error) => Err(error.to_string()),
            }
        }
        .await;
        let _ = tokio::fs::remove_file(temp).await;
        result
    }
    pub async fn status(&self) -> BlobSyncStatus {
        self.inventory.lock().await.status()
    }
    async fn recover_inventory(&self) -> Result<(), String> {
        let mut inventory = self.inventory.lock().await;
        if inventory.initialized {
            return Ok(());
        }
        for digest in self.local.digests().await? {
            let mut missing = HashSet::new();
            for target in &self.fleet {
                if !tokio::fs::try_exists(self.marker(&target.id, &digest)).await.map_err(|error| error.to_string())? {
                    missing.insert(target.id.clone());
                }
            }
            inventory.hold(&digest, missing);
        }
        inventory.initialized = true;
        Ok(())
    }
    async fn queue_new(&self, digest: &BlobDigest, completed_target: Option<&str>) {
        let mut inventory = self.inventory.lock().await;
        // A prior typed put may have failed after its local write and before
        // queueing. Its retry must still schedule fleet sync.
        if !inventory.known.contains_key(digest) {
            let missing: HashSet<_> =
                self.fleet.iter().filter(|target| Some(target.id.as_str()) != completed_target).map(|target| target.id.clone()).collect();
            let wanted = !missing.is_empty();
            inventory.hold(digest, missing);
            if wanted {
                self.wake.notify_one();
            }
        }
    }

    /// Reap each tier independently, using local files and sync markers as
    /// that tier's inventory, deleting copies no artifact references once
    /// `grace` has passed since they were written. Failed fleet deletions
    /// retain their marker and are retried on the next sweep. Returns how long
    /// until the next unreferenced copy passes its grace.
    pub async fn gc_unreferenced(&self, referenced: &HashSet<BlobDigest>, grace: Duration) -> Result<Option<Duration>, String> {
        let mut failures = Vec::new();
        let mut next = None;
        for digest in self.local.digests().await? {
            if referenced.contains(&digest) {
                continue;
            }
            let _writing = self.writing(&digest).await;
            if let Some(left) = grace_left(&self.local.path(&digest), grace).await? {
                next = next.min(Some(left)).or(Some(left));
                continue;
            }
            if let Err(error) = self.local.delete(&digest).await {
                failures.push(format!("local {}: {error}", digest.as_str()));
            } else {
                let _ = tokio::fs::remove_file(self.media_types.join(digest.as_str())).await;
                let mut inventory = self.inventory.lock().await;
                inventory.forget(&digest);
            }
        }
        for target in &self.fleet {
            let directory = self.markers.join(&target.id);
            let mut entries = match tokio::fs::read_dir(&directory).await {
                Ok(entries) => entries,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(format!("read blob sync inventory: {error}")),
            };
            while let Some(entry) = entries.next_entry().await.map_err(|error| error.to_string())? {
                let Some(name) = entry.file_name().to_str().map(str::to_owned) else { continue };
                let Ok(digest) = BlobDigest::parse(&name) else { continue };
                if referenced.contains(&digest) {
                    continue;
                }
                let _writing = self.writing(&digest).await;
                if let Some(left) = grace_left(&entry.path(), grace).await? {
                    next = next.min(Some(left)).or(Some(left));
                    continue;
                }
                match target.store.delete(&digest).await {
                    Ok(()) => {
                        if let Err(error) = tokio::fs::remove_file(entry.path()).await {
                            failures.push(format!("{} marker {}: {error}", target.id, digest.as_str()));
                        }
                    }
                    Err(error) => failures.push(format!("{} {}: {error}", target.id, digest.as_str())),
                }
            }
        }
        if failures.is_empty() {
            Ok(next)
        } else {
            Err(failures.join("; "))
        }
    }

    /// Deletes `digest`'s copy from each tier that holds one once `grace` has passed since it was
    /// written there: the blob no artifact references any more. Returns how long until a copy
    /// still inside its grace passes it. A failed fleet deletion keeps its marker, for the next.
    pub async fn collect(&self, digest: &BlobDigest, grace: Duration) -> Result<Option<Duration>, String> {
        let mut failures = Vec::new();
        let mut next = None;
        let _writing = self.writing(digest).await;
        let local = self.local.path(digest);
        if tokio::fs::try_exists(&local).await.map_err(|error| error.to_string())? {
            match grace_left(&local, grace).await? {
                Some(left) => next = Some(left),
                None => match self.local.delete(digest).await {
                    Ok(()) => {
                        let _ = tokio::fs::remove_file(self.media_types.join(digest.as_str())).await;
                        let mut inventory = self.inventory.lock().await;
                        inventory.forget(digest);
                    }
                    Err(error) => failures.push(format!("local {}: {error}", digest.as_str())),
                },
            }
        }
        for target in &self.fleet {
            let marker = self.marker(&target.id, digest);
            if !tokio::fs::try_exists(&marker).await.map_err(|error| error.to_string())? {
                continue;
            }
            if let Some(left) = grace_left(&marker, grace).await? {
                next = next.min(Some(left)).or(Some(left));
                continue;
            }
            match target.store.delete(digest).await {
                Ok(()) => {
                    if let Err(error) = tokio::fs::remove_file(&marker).await {
                        failures.push(format!("{} marker {}: {error}", target.id, digest.as_str()));
                    }
                }
                Err(error) => failures.push(format!("{} {}: {error}", target.id, digest.as_str())),
            }
        }
        if failures.is_empty() {
            Ok(next)
        } else {
            Err(failures.join("; "))
        }
    }

    pub async fn sync_once(&self) -> Result<BlobSyncStatus, String> {
        let _sync = self.sync_lock.lock().await;
        self.recover_inventory().await?;
        let mut digests: Vec<_> = self.inventory.lock().await.pending.keys().cloned().collect();
        digests.sort_by(|a, b| a.0.cmp(&b.0));
        let mut last_error = None;
        let mut unavailable = HashSet::new();
        for digest in digests {
            for target in &self.fleet {
                if !self.inventory.lock().await.pending.get(&digest).is_some_and(|ids| ids.contains(&target.id)) {
                    continue;
                }
                if unavailable.contains(&target.id) {
                    continue;
                }
                let marker = self.marker(&target.id, &digest);
                if tokio::fs::try_exists(&marker).await.map_err(|error| error.to_string())? {
                    self.mark_synced(&digest, &target.id).await;
                    continue;
                }
                let result = async {
                    let bytes = self.local.get(&digest).await?.ok_or_else(|| format!("local blob {} disappeared", digest.0))?;
                    if !target.store.has(&digest).await? {
                        let media_type = match tokio::fs::read_to_string(self.media_types.join(digest.as_str())).await {
                            Ok(media_type) => Some(media_type),
                            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                            Err(error) => return Err(format!("read blob media type: {error}")),
                        };
                        let remote_digest = match media_type.as_deref() {
                            Some(media_type) if !media_type.is_empty() => target.store.put_with_media_type(&bytes, media_type).await?,
                            _ => target.store.put(&bytes).await?,
                        };
                        if remote_digest != digest {
                            return Err("fleet store returned wrong digest".into());
                        }
                    }
                    tokio::fs::create_dir_all(marker.parent().expect("marker has parent")).await.map_err(|error| error.to_string())?;
                    tokio::fs::write(&marker, b"").await.map_err(|error| error.to_string())
                }
                .await;
                if let Err(error) = result {
                    last_error = Some(error);
                    unavailable.insert(&target.id);
                } else {
                    self.mark_synced(&digest, &target.id).await;
                }
            }
        }
        let mut inventory = self.inventory.lock().await;
        inventory.set_last_error(last_error);
        Ok(inventory.status())
    }
    async fn mark_synced(&self, digest: &BlobDigest, target: &str) {
        let mut inventory = self.inventory.lock().await;
        let left = inventory.pending.change(digest, |missing| {
            missing.remove(target);
            missing.len()
        });
        if left == Some(0) {
            inventory.pending.remove(digest);
            // No receiver is no one to tell.
            drop(self.uploaded.send(digest.clone()));
        }
        inventory.reckon();
    }
    /// Copies queued blobs to the fleet at once and whenever a blob is queued. Nothing here waits
    /// on time: a failed pass is retried with a backoff of 2 s to 5 min, ten times in a row, and
    /// after that only a newly queued blob tries again.
    pub async fn run_sync(self: Arc<Self>) {
        let mut failures = 0_u32;
        loop {
            let failed = match self.sync_once().await {
                Ok(status) if status.last_error.is_none() => false,
                Ok(_) => true,
                Err(error) => {
                    self.inventory.lock().await.set_last_error(Some(error));
                    true
                }
            };
            failures = if failed { failures + 1 } else { 0 };
            if failed && failures <= flotilla_resources::LOCAL_RETRY_LIMIT {
                let delay = flotilla_resources::LOCAL_RETRY_BACKOFF.delay(failures);
                tokio::select! { () = self.wake.notified() => {}, () = tokio::time::sleep(delay) => {} }
            } else {
                if failed {
                    tracing::warn!(failures, "blob fleet sync keeps failing; retrying when a blob is queued");
                }
                self.wake.notified().await;
            }
        }
    }
}

/// Marks `path` written now: a blob put again has its grace from that put. File times are the
/// filesystem's, so the real clock's.
async fn touch(path: &Path) -> Result<(), String> {
    let file = tokio::fs::File::open(path).await.map_err(|error| error.to_string())?.into_std().await;
    tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || file.set_modified(std::time::SystemTime::now())))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| format!("touch {}: {error}", path.display()))
}

/// How much of `grace` is left since `path` was written; `None` once it has passed.
async fn grace_left(path: &Path, grace: Duration) -> Result<Option<Duration>, String> {
    let modified = tokio::fs::metadata(path).await.map_err(|error| error.to_string())?.modified().map_err(|error| error.to_string())?;
    let age = std::time::SystemTime::now().duration_since(modified).unwrap_or_default();
    Ok(grace.checked_sub(age).filter(|left| !left.is_zero()))
}

async fn digest_file(path: &Path) -> Result<(BlobDigest, u64), String> {
    use tokio::io::AsyncReadExt;
    let mut file = tokio::fs::File::open(path).await.map_err(|error| error.to_string())?;
    let mut hash = Sha256::new();
    let mut size = 0_u64;
    // This buffer lives across reads; keep it off the async poll stack.
    let mut chunk = vec![0_u8; 65536];
    loop {
        let read = file.read(&mut chunk).await.map_err(|error| error.to_string())?;
        if read == 0 {
            break;
        }
        hash.update(&chunk[..read]);
        size += read as u64;
    }
    Ok((BlobDigest(format!("{:x}", hash.finalize())), size))
}

#[async_trait]
impl BlobStore for TieredBlobStore {
    async fn put(&self, bytes: &[u8]) -> Result<BlobDigest, String> {
        let digest = BlobDigest::of(bytes);
        let _writing = self.writing(&digest).await;
        self.local.write_digest(&digest, bytes).await?;
        self.touch_markers(&digest).await?;
        self.queue_new(&digest, None).await;
        Ok(digest)
    }

    async fn put_with_media_type(&self, bytes: &[u8], media_type: &str) -> Result<BlobDigest, String> {
        let digest = BlobDigest::of(bytes);
        let _writing = self.writing(&digest).await;
        self.local.write_digest(&digest, bytes).await?;
        self.touch_markers(&digest).await?;
        // The first successful metadata write fixes the type for subsequent
        // deduplicated artifacts, whose declared media types may differ.
        self.record_media_type(&digest, media_type).await?;
        self.queue_new(&digest, None).await;
        Ok(digest)
    }

    async fn put_file(&self, path: &Path) -> Result<(BlobDigest, u64), String> {
        let (digest, size) = digest_file(path).await?;
        let _writing = self.writing(&digest).await;
        self.local.write_file(&digest, path).await?;
        self.touch_markers(&digest).await?;
        self.queue_new(&digest, None).await;
        Ok((digest, size))
    }

    async fn put_file_with_media_type(&self, path: &Path, media_type: &str) -> Result<(BlobDigest, u64), String> {
        let (digest, size) = digest_file(path).await?;
        let _writing = self.writing(&digest).await;
        self.local.write_file(&digest, path).await?;
        self.touch_markers(&digest).await?;
        self.record_media_type(&digest, media_type).await?;
        self.queue_new(&digest, None).await;
        Ok((digest, size))
    }

    async fn get_file(&self, digest: &BlobDigest, path: &Path) -> Result<Option<u64>, String> {
        if let Ok(Some(size)) = self.local.verified_file_size(digest).await {
            tokio::fs::copy(self.local.path(digest), path).await.map_err(|error| error.to_string())?;
            return Ok(Some(size));
        }
        let mut error = self.local.verified_file_size(digest).await.err();
        for target in &self.fleet {
            match target.store.get_file(digest, path).await {
                Ok(Some(size)) => {
                    let (actual, _) = digest_file(path).await?;
                    if actual != *digest {
                        error = Some(format!("blob digest mismatch for {}", digest.as_str()));
                        continue;
                    }
                    self.local.write_file(digest, path).await?;
                    let marker = self.marker(&target.id, digest);
                    tokio::fs::create_dir_all(marker.parent().expect("marker has parent")).await.map_err(|error| error.to_string())?;
                    tokio::fs::write(marker, b"").await.map_err(|error| error.to_string())?;
                    self.queue_new(digest, Some(&target.id)).await;
                    return Ok(Some(size));
                }
                Ok(None) => {}
                Err(failure) => error = Some(failure),
            }
        }
        // As a get: a record replicated here may name a blob only its home holds (#5151).
        let held = error.map_or(Ok(None), Err);
        match self.read_peers(digest).await {
            Ok(None) => held,
            Ok(Some(bytes)) => {
                tokio::fs::write(path, &bytes).await.map_err(|error| error.to_string())?;
                Ok(Some(bytes.len() as u64))
            }
            Err(error) => held.and(Err(error)),
        }
    }
    async fn get(&self, digest: &BlobDigest) -> Result<Option<Vec<u8>>, String> {
        let held = self.held(digest).await;
        if let Ok(Some(bytes)) = held {
            return Ok(Some(bytes));
        }
        match self.read_peers(digest).await {
            Ok(None) => held,
            Ok(found) => Ok(found),
            Err(error) => held.and(Err(error)),
        }
    }
    async fn has(&self, digest: &BlobDigest) -> Result<bool, String> {
        if self.local.has(digest).await? {
            return Ok(true);
        }
        for target in &self.fleet {
            if target.store.has(digest).await? {
                return Ok(true);
            }
        }
        Ok(false)
    }
    async fn delete(&self, digest: &BlobDigest) -> Result<(), String> {
        let _writing = self.writing(digest).await;
        self.local.delete(digest).await?;
        let _ = tokio::fs::remove_file(self.media_types.join(digest.as_str())).await;
        {
            let mut inventory = self.inventory.lock().await;
            inventory.forget(digest);
        }
        for target in &self.fleet {
            target.store.delete(digest).await?;
            let _ = tokio::fs::remove_file(self.marker(&target.id, digest)).await;
        }
        Ok(())
    }

    fn unwritten(&self, digest: &BlobDigest) {
        // No retention follows the store: its start sweeps the stores.
        drop(self.unwritten.send(digest.clone()));
    }
}

#[async_trait]
impl flotilla_core::in_process::HeldBlobs for TieredBlobStore {
    async fn held(&self, digest: &str) -> Result<Option<Vec<u8>>, String> {
        TieredBlobStore::held(self, &BlobDigest::parse(digest)?).await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use flotilla_relay_store_testkit::Relay;
    use object_store::{memory::InMemory, ObjectStore as _};

    use super::{s3_stand_in::S3StandIn, *};

    #[tokio::test]
    async fn concurrent_duplicate_puts_count_one_pending_copy() {
        let state = tempfile::tempdir().expect("state dir");
        let tiered = Arc::new(TieredBlobStore::new(state.path(), vec![("fleet".into(), Arc::new(MemoryBlobStore::default()))]));
        let puts: Vec<_> = (0..32)
            .map(|_| {
                let tiered = Arc::clone(&tiered);
                tokio::spawn(async move { tiered.put(b"concurrent duplicate").await.expect("put") })
            })
            .collect();
        for put in puts {
            put.await.expect("join put");
        }
        assert_eq!(tiered.status().await.pending_count, 1);
        assert_eq!(tiered.sync_once().await.expect("sync").pending_count, 0);
        tiered.put(b"concurrent duplicate").await.expect("repeat put");
        assert_eq!(tiered.status().await.pending_count, 0);
    }

    struct TypedFleet {
        inner: MemoryBlobStore,
        media_types: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl BlobStore for TypedFleet {
        async fn put(&self, bytes: &[u8]) -> Result<BlobDigest, String> {
            self.inner.put(bytes).await
        }
        async fn put_with_media_type(&self, bytes: &[u8], media_type: &str) -> Result<BlobDigest, String> {
            self.media_types.lock().await.push(media_type.to_string());
            self.inner.put(bytes).await
        }
        async fn get(&self, digest: &BlobDigest) -> Result<Option<Vec<u8>>, String> {
            self.inner.get(digest).await
        }
        async fn has(&self, digest: &BlobDigest) -> Result<bool, String> {
            self.inner.has(digest).await
        }
        async fn delete(&self, digest: &BlobDigest) -> Result<(), String> {
            self.inner.delete(digest).await
        }
    }

    #[tokio::test]
    async fn tiered_store_preserves_first_media_type_across_restart() {
        let state = tempfile::tempdir().expect("state dir");
        let fleet = Arc::new(TypedFleet { inner: MemoryBlobStore::default(), media_types: Mutex::new(Vec::new()) });
        let first = TieredBlobStore::new(state.path(), vec![("fleet".into(), fleet.clone())]);
        let digest = first.put_with_media_type(b"# Explainer", "text/markdown").await.expect("put");
        first.put_with_media_type(b"# Explainer", "text/plain").await.expect("deduplicated put");
        drop(first);
        let restarted = TieredBlobStore::new(state.path(), vec![("fleet".into(), fleet.clone())]);
        restarted.sync_once().await.expect("sync");
        assert!(fleet.has(&digest).await.expect("fleet copy"));
        assert_eq!(*fleet.media_types.lock().await, vec!["text/markdown"]);
    }

    #[tokio::test]
    async fn restart_recovers_unsynced_blobs_and_later_passes_use_pending_inventory() {
        let state = tempfile::tempdir().expect("state dir");
        let fleet = Arc::new(MemoryBlobStore::default());
        let first = TieredBlobStore::new(state.path(), vec![("fleet".into(), fleet.clone())]);
        let digest = first.put(b"restart recovery").await.expect("put");
        drop(first);
        let restarted = TieredBlobStore::new(state.path(), vec![("fleet".into(), fleet.clone())]);
        assert_eq!(restarted.sync_once().await.expect("recover and sync").pending_count, 0);
        assert!(fleet.has(&digest).await.expect("fleet copy"));
        tokio::fs::rename(&restarted.local.root, state.path().join("hidden-blobs")).await.expect("hide local directory");
        assert_eq!(restarted.sync_once().await.expect("empty pending pass needs no directory scan").pending_count, 0);
    }

    #[tokio::test]
    async fn fleet_cache_fill_queues_other_targets() {
        let state = tempfile::tempdir().expect("state dir");
        let source = Arc::new(MemoryBlobStore::default());
        let mirror = Arc::new(MemoryBlobStore::default());
        let digest = source.put(b"cached from source").await.expect("source put");
        let tiered = TieredBlobStore::new(state.path(), vec![("source".into(), source), ("mirror".into(), mirror.clone())]);
        assert_eq!(tiered.get(&digest).await.expect("fleet read"), Some(b"cached from source".to_vec()));
        assert_eq!(tiered.status().await.pending_count, 1);
        assert_eq!(tiered.sync_once().await.expect("sync mirror").pending_count, 0);
        assert!(mirror.has(&digest).await.expect("mirror copy"));
    }

    async fn contract(store: &dyn BlobStore) {
        let missing = BlobDigest::of(b"missing blob");
        assert!(!store.has(&missing).await.expect("has missing"));
        assert_eq!(store.get(&missing).await.expect("get missing"), None);
        store.delete(&missing).await.expect("delete missing is idempotent");
        for bytes in [b"".as_slice(), b"blob contract payload".as_slice()] {
            let digest = BlobDigest::of(bytes);
            assert_eq!(store.put(bytes).await.expect("put"), digest);
            assert_eq!(store.put(bytes).await.expect("duplicate put"), digest);
            assert!(store.has(&digest).await.expect("has present"));
            assert_eq!(store.get(&digest).await.expect("get present"), Some(bytes.to_vec()));
            store.delete(&digest).await.expect("delete present");
            assert!(!store.has(&digest).await.expect("has deleted"));
            assert_eq!(store.get(&digest).await.expect("get deleted"), None);
        }
    }

    // The fleet store keeps the blob contract over a bare object store, and through the S3
    // client against the stand-in, which checks each request is signed as S3 requires.
    #[tokio::test]
    async fn fleet_contract() {
        contract(&FleetStore::new(Arc::new(InMemory::new()), &S3StandIn::config())).await;
        contract(&S3StandIn::new().store(s3_stand_in::SECRET_KEY)).await;
        let relay = FleetStore::on_relay(flotilla_relay_store_testkit::store(), &Relay::stand_in().config());
        contract(&relay).await;
        let large = vec![7; flotilla_relay_store::PART_BYTES * 2 + 1];
        let digest = relay.put(&large).await.expect("put in parts");
        assert!(relay.get(&digest).await.expect("get") == Some(large), "a blob in parts reads back whole");
    }

    // A blob over a part's size reaches an install's bucket whole, its media type with it, in
    // requests no larger than a part. One that fails part way leaves no upload behind, and the next
    // pass sends it again.
    #[tokio::test]
    async fn a_large_blob_reaches_the_relay_in_parts() {
        const PART: usize = flotilla_relay_store::PART_BYTES;
        let relay = Relay::stand_in();
        let state = tempfile::tempdir().expect("state dir");
        let stores = [Arc::new(FleetStore::on_relay(relay.store(), &relay.config()))];
        let tiered = TieredBlobStore::over(state.path(), &stores);
        let bytes: Vec<u8> = (0..PART * 2 + 5).map(|index| (index / 7) as u8).collect();
        let digest = tiered.put_with_media_type(&bytes, "video/mp4").await.expect("put");
        relay.fail_part(Some(2));
        assert_eq!(tiered.sync_once().await.expect("sync").pending_count, 1);
        assert_eq!((relay.writes(), relay.uploads_under_way()), (vec![PART], 0));
        assert!(!stores[0].has(&digest).await.expect("has"));
        relay.fail_part(None);
        assert_eq!(tiered.sync_once().await.expect("sync"), BlobSyncStatus::default());
        assert_eq!(relay.writes()[1..], [PART, PART, 5]);
        assert_eq!(relay.media_type(digest.as_str()).as_deref(), Some("video/mp4"));
        assert_eq!(relay.uploads_under_way(), 0);
        assert!(stores[0].get(&digest).await.expect("get") == Some(bytes), "the parts join as they were cut");
    }

    // While the relay is down or refuses this install, blobs wait here with the reason, and the
    // next pass delivers them. A rotated token is used without a restart.
    #[tokio::test]
    async fn a_relay_outage_or_refusal_is_the_syncs_own_retry() {
        let relay = Relay::stand_in();
        let state = tempfile::tempdir().expect("state dir");
        let tiered = TieredBlobStore::over(state.path(), &[Arc::new(FleetStore::on_relay(relay.store(), &relay.config()))]);
        let digest = tiered.put(b"waits").await.expect("local-first put");
        relay.set_down(true);
        let waiting = |status: BlobSyncStatus, reason: &str| {
            let error = status.last_error.expect("a sync error");
            assert!(status.pending_count == 1 && error.contains(reason) && error.contains("/i/rehearsal/objects"), "{error}");
        };
        waiting(tiered.sync_once().await.expect("sync"), "the relay is down");
        relay.set_down(false);
        relay.accept("second-token");
        waiting(tiered.sync_once().await.expect("sync"), "unauthorized");
        relay.write_token("");
        waiting(tiered.sync_once().await.expect("sync"), "is empty");
        relay.write_token("second-token");
        assert_eq!(tiered.sync_once().await.expect("sync"), BlobSyncStatus::default());
        assert!(tiered.fleet[0].store.has(&digest).await.expect("the bucket has it"));
        let unbound = "install rehearsal has no storage: this relay has no R2 bucket bound as STORE_rehearsal";
        relay.refuse(http::StatusCode::FORBIDDEN, unbound);
        tiered.put(b"second").await.expect("local-first put");
        waiting(tiered.sync_once().await.expect("sync"), unbound);
    }

    // The relay's settings are `[relay]`'s: a store there is refused on a host without them, and
    // over a transport that would show the token.
    #[test]
    fn a_relay_store_needs_a_relay_section() {
        let config = |relay: &str| toml::from_str(&format!("{relay}\n[[blob_stores]]\nkind = \"flotilla-work\"")).expect("daemon.toml");
        let relay = |endpoint: &str| format!("[relay]\nendpoint = \"{endpoint}\"\ninstall_id = \"rehearsal\"\nconsumer_token_file = \"t\"");
        let refused = |text: &str| FleetStore::connect_all(&config(text)).err().expect("refused");
        assert!(refused("").contains("[relay]"));
        assert!(refused(&relay("http://relay.example.test")).contains("HTTPS"));
        let stores = FleetStore::connect_all(&config(&relay("https://relay.example.test/"))).expect("connects");
        assert_eq!(stores[0].location(), "https://relay.example.test/i/rehearsal/objects");
        // Its links are this install's path, and no other's.
        let linked = |base: &str| {
            let text =
                format!("{}\n[[blob_stores]]\nkind = \"flotilla-work\"\nview_base_url = \"{base}\"", relay("https://relay.example.test"));
            FleetStore::connect_all(&toml::from_str(&text).expect("daemon.toml")).err()
        };
        assert_eq!(linked("https://files.example.test/rehearsal/"), None);
        for base in ["https://files.example.test/other", "https://files.example.test", "https://files.example.test/rehearsal?x", "files"] {
            assert!(linked(base).expect("refused").contains("view_base_url"), "{base}");
        }
    }

    // An artifact's media type reaches its fleet copy, so the store serves it as that type.
    #[tokio::test]
    async fn fleet_put_keeps_the_media_type() {
        let s3 = S3StandIn::new();
        let digest = s3.store(s3_stand_in::SECRET_KEY).put_with_media_type(b"# Explainer", "text/markdown").await.expect("put");
        assert_eq!(s3.media_type(digest.as_str()).as_deref(), Some("text/markdown"));
    }

    // A fleet blob read to a file is checked against its digest, and a corrupt copy leaves no
    // file behind.
    #[tokio::test]
    async fn fleet_file_read_verifies_the_body() {
        let state = tempfile::tempdir().expect("state dir");
        let objects: Arc<dyn object_store::ObjectStore> = Arc::new(InMemory::new());
        let fleet = FleetStore::new(Arc::clone(&objects), &S3StandIn::config());
        let body = vec![0, 1, 127, 128, 255];
        let digest = fleet.put(&body).await.expect("put");
        let destination = state.path().join("body");
        assert_eq!(fleet.get_file(&digest, &destination).await.expect("get file"), Some(body.len() as u64));
        assert_eq!(tokio::fs::read(&destination).await.expect("read file"), body);

        let wrong = BlobDigest::of(b"different");
        let path = object_store::path::Path::from(format!("{}/{}", s3_stand_in::PREFIX, wrong.as_str()));
        objects.put(&path, body.into()).await.expect("a corrupt copy");
        assert!(fleet.get_file(&wrong, &destination).await.expect_err("reject corrupt body").contains("digest mismatch"));
        assert!(!destination.exists(), "corrupt file must be removed");
        assert_eq!(fleet.get_file(&BlobDigest::of(b"absent"), &destination).await.expect("absent"), None);
    }

    #[tokio::test]
    async fn memory_contract() {
        contract(&MemoryBlobStore::default()).await;
    }

    #[tokio::test]
    async fn local_contract() {
        let state = tempfile::tempdir().expect("state dir");
        contract(&LocalBlobStore::new(state.path())).await;
    }

    #[tokio::test]
    async fn local_read_verifies_digest_and_ignores_partial_writes() {
        let state = tempfile::tempdir().expect("state dir");
        let local = LocalBlobStore::new(state.path());
        let digest = local.put(b"complete").await.expect("put");
        let path = local.path(&digest);
        tokio::fs::write(path.parent().expect("parent").join(format!(".{}-partial.tmp", digest.as_str())), b"partial")
            .await
            .expect("write partial");
        assert_eq!(local.digests().await.expect("inventory"), vec![digest.clone()]);
        tokio::fs::write(path, b"corrupted").await.expect("corrupt local blob");
        assert!(local.get(&digest).await.expect_err("verify digest").contains("digest mismatch"));
        local.put(b"complete").await.expect("repair corrupt local blob");
        assert_eq!(local.get(&digest).await.expect("read repair"), Some(b"complete".to_vec()));
    }

    struct SwitchableFleet {
        available: AtomicBool,
        inner: MemoryBlobStore,
    }
    impl SwitchableFleet {
        fn new() -> Self {
            Self { available: AtomicBool::new(false), inner: MemoryBlobStore::default() }
        }
    }
    #[async_trait]
    impl BlobStore for SwitchableFleet {
        async fn put(&self, bytes: &[u8]) -> Result<BlobDigest, String> {
            if !self.available.load(Ordering::SeqCst) {
                return Err("fleet unavailable".into());
            }
            self.inner.put(bytes).await
        }
        async fn get(&self, digest: &BlobDigest) -> Result<Option<Vec<u8>>, String> {
            if !self.available.load(Ordering::SeqCst) {
                return Err("fleet unavailable".into());
            }
            self.inner.get(digest).await
        }
        async fn has(&self, digest: &BlobDigest) -> Result<bool, String> {
            if !self.available.load(Ordering::SeqCst) {
                return Err("fleet unavailable".into());
            }
            self.inner.has(digest).await
        }
        async fn delete(&self, digest: &BlobDigest) -> Result<(), String> {
            if !self.available.load(Ordering::SeqCst) {
                return Err("fleet unavailable".into());
            }
            self.inner.delete(digest).await
        }
    }

    #[tokio::test]
    async fn local_first_sync_recovers_and_remote_read_caches() {
        let state = tempfile::tempdir().expect("state dir");
        let fleet = Arc::new(SwitchableFleet::new());
        let tiered = TieredBlobStore::new(state.path(), vec![("test-fleet".into(), fleet.clone())]);
        let digest = tiered.put(b"offline write").await.expect("local-first put");
        assert_eq!(tiered.get(&digest).await.expect("local read"), Some(b"offline write".to_vec()));
        let failed = tiered.sync_once().await.expect("sync inventory");
        assert_eq!(failed.pending_count, 1);
        assert!(failed.last_error.expect("sync error").contains("unavailable"));
        fleet.available.store(true, Ordering::SeqCst);
        let recovered = tiered.sync_once().await.expect("retry sync");
        assert_eq!(recovered, BlobSyncStatus::default());
        assert!(fleet.has(&digest).await.expect("remote has blob"));
        tokio::fs::write(tiered.local.path(&digest), b"corrupt local copy").await.expect("corrupt local copy");
        assert_eq!(tiered.get(&digest).await.expect("repair local from fleet"), Some(b"offline write".to_vec()));
        tiered.local.delete(&digest).await.expect("drop local copy");
        assert_eq!(tiered.get(&digest).await.expect("fleet fallback"), Some(b"offline write".to_vec()));
        fleet.available.store(false, Ordering::SeqCst);
        assert_eq!(tiered.get(&digest).await.expect("cached read"), Some(b"offline write".to_vec()));
    }

    struct FileOnlyFleet {
        bytes: Vec<u8>,
    }

    #[async_trait]
    impl BlobStore for FileOnlyFleet {
        async fn put(&self, _bytes: &[u8]) -> Result<BlobDigest, String> {
            Err("unused put".into())
        }
        async fn get(&self, _digest: &BlobDigest) -> Result<Option<Vec<u8>>, String> {
            Err("buffered get must not run".into())
        }
        async fn get_file(&self, digest: &BlobDigest, path: &Path) -> Result<Option<u64>, String> {
            if *digest != BlobDigest::of(&self.bytes) {
                return Ok(None);
            }
            tokio::fs::write(path, &self.bytes).await.map_err(|error| error.to_string())?;
            Ok(Some(self.bytes.len() as u64))
        }
        async fn has(&self, _digest: &BlobDigest) -> Result<bool, String> {
            Ok(false)
        }
        async fn delete(&self, _digest: &BlobDigest) -> Result<(), String> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn tiered_file_read_uses_fleet_file_stream_and_caches_locally() {
        let state = tempfile::tempdir().expect("state dir");
        let bytes = vec![0, 1, 127, 128, 255];
        let digest = BlobDigest::of(&bytes);
        let fleet = Arc::new(FileOnlyFleet { bytes: bytes.clone() });
        let mirror = Arc::new(MemoryBlobStore::default());
        let tiered = TieredBlobStore::new(state.path(), vec![("streaming".into(), fleet), ("mirror".into(), mirror.clone())]);
        let destination = state.path().join("materialized");

        assert_eq!(tiered.get_file(&digest, &destination).await.expect("stream fleet file"), Some(bytes.len() as u64));
        assert_eq!(tokio::fs::read(&destination).await.expect("materialized body"), bytes);
        assert_eq!(tiered.local.get(&digest).await.expect("cached body"), Some(bytes));
        assert_eq!(tiered.status().await.pending_count, 1);
        assert_eq!(tiered.sync_once().await.expect("sync mirror").pending_count, 0);
        assert!(mirror.has(&digest).await.expect("mirror copy"));
    }

    #[tokio::test]
    async fn tiered_file_put_queues_fleet_sync() {
        let state = tempfile::tempdir().expect("state dir");
        let source = state.path().join("source");
        let bytes = [0, 1, 127, 128, 255];
        tokio::fs::write(&source, bytes).await.expect("source file");
        let fleet = Arc::new(MemoryBlobStore::default());
        let tiered = TieredBlobStore::new(state.path(), vec![("fleet".into(), fleet.clone())]);

        let (digest, size) = tiered.put_file(&source).await.expect("put file");
        assert_eq!(size, bytes.len() as u64);
        assert_eq!(tiered.status().await.pending_count, 1);
        assert_eq!(tiered.sync_once().await.expect("sync file").pending_count, 0);
        assert_eq!(fleet.get(&digest).await.expect("fleet read"), Some(bytes.to_vec()));
    }

    #[tokio::test]
    async fn sync_markers_follow_store_identity_across_reorder() {
        let state = tempfile::tempdir().expect("state dir");
        let first = Arc::new(MemoryBlobStore::default());
        let second = Arc::new(MemoryBlobStore::default());
        let tiered = TieredBlobStore::new(state.path(), vec![("first".into(), first.clone()), ("second".into(), second.clone())]);
        let digest = tiered.put(b"persisted inventory").await.expect("put");
        assert_eq!(tiered.sync_once().await.expect("sync").pending_count, 0);
        let reordered = TieredBlobStore::new(state.path(), vec![("second".into(), second.clone()), ("first".into(), first.clone())]);
        assert_eq!(reordered.sync_once().await.expect("sync after reorder").pending_count, 0);
        assert!(first.has(&digest).await.expect("first copy"));
        assert!(second.has(&digest).await.expect("second copy"));
    }

    #[tokio::test]
    async fn corrupt_fleet_blob_is_rejected() {
        let state = tempfile::tempdir().expect("state dir");
        let fleet = Arc::new(MemoryBlobStore::default());
        let digest = fleet.put(b"valid bytes").await.expect("put fleet blob");
        fleet.blobs.lock().await.insert(digest.clone(), b"wrong bytes".to_vec());
        let tiered = TieredBlobStore::new(state.path(), vec![("fleet".into(), fleet)]);
        assert!(tiered.get(&digest).await.expect_err("reject corrupt fleet blob").contains("digest mismatch"));
        assert!(!tiered.local.has(&digest).await.expect("no corrupt cache"));
    }

    #[tokio::test]
    async fn corrupt_fleet_mirror_falls_back_to_healthy_mirror() {
        let state = tempfile::tempdir().expect("state dir");
        let corrupt = Arc::new(MemoryBlobStore::default());
        let healthy = Arc::new(MemoryBlobStore::default());
        let digest = corrupt.put(b"valid bytes").await.expect("put corrupt mirror blob");
        healthy.put(b"valid bytes").await.expect("put healthy mirror blob");
        corrupt.blobs.lock().await.insert(digest.clone(), b"wrong bytes".to_vec());
        let tiered = TieredBlobStore::new(state.path(), vec![("corrupt".into(), corrupt), ("healthy".into(), healthy)]);

        assert_eq!(tiered.get(&digest).await.expect("read healthy mirror"), Some(b"valid bytes".to_vec()));
        assert_eq!(tiered.local.get(&digest).await.expect("cache valid blob"), Some(b"valid bytes".to_vec()));
    }

    #[tokio::test]
    async fn gc_reaps_unreferenced_copies_per_backend_and_retries_unavailable_fleet() {
        let state = tempfile::tempdir().expect("state dir");
        let unavailable = Arc::new(SwitchableFleet::new());
        unavailable.available.store(true, Ordering::SeqCst);
        let healthy = Arc::new(MemoryBlobStore::default());
        let tiered =
            TieredBlobStore::new(state.path(), vec![("unavailable".into(), unavailable.clone()), ("healthy".into(), healthy.clone())]);
        let stale = tiered.put(b"stale").await.expect("put stale");
        let keep = tiered.put(b"keep").await.expect("put referenced");
        tiered.sync_once().await.expect("sync both tiers");
        unavailable.available.store(false, Ordering::SeqCst);
        let referenced = HashSet::from([keep.clone()]);
        assert!(tiered.gc_unreferenced(&referenced, Duration::ZERO).await.is_err());
        assert!(!tiered.local.has(&stale).await.expect("local stale removed"));
        assert!(!healthy.has(&stale).await.expect("healthy stale removed"));
        assert!(healthy.has(&keep).await.expect("referenced copy kept"));
        unavailable.available.store(true, Ordering::SeqCst);
        tiered.gc_unreferenced(&referenced, Duration::ZERO).await.expect("retry unavailable backend");
        assert!(!unavailable.has(&stale).await.expect("stale copy removed on retry"));
    }

    #[tokio::test]
    async fn gc_reaped_digest_can_be_put_and_synced_again() {
        let state = tempfile::tempdir().expect("state dir");
        let source = state.path().join("source");
        tokio::fs::write(&source, b"repeatable output").await.expect("source file");
        let fleet = Arc::new(MemoryBlobStore::default());
        let tiered = TieredBlobStore::new(state.path(), vec![("fleet".into(), fleet.clone())]);

        let (digest, _) = tiered.put_file(&source).await.expect("initial put");
        assert_eq!(tiered.sync_once().await.expect("initial sync").pending_count, 0);
        tiered.gc_unreferenced(&HashSet::new(), Duration::ZERO).await.expect("reap");
        assert!(!fleet.has(&digest).await.expect("fleet copy reaped"));

        assert_eq!(tiered.put_file(&source).await.expect("repeat put").0, digest);
        assert_eq!(tiered.status().await.pending_count, 1);
        assert_eq!(tiered.sync_once().await.expect("repeat sync").pending_count, 0);
        assert!(fleet.has(&digest).await.expect("fleet copy restored"));
    }

    // Behaviour (#3108): collecting one blob deletes each tier's copy once its grace has passed,
    // and before then says how long is left; another blob is left alone.
    #[tokio::test]
    async fn collect_deletes_one_blobs_copies_after_its_grace() {
        let state = tempfile::tempdir().expect("state dir");
        let fleet = Arc::new(MemoryBlobStore::default());
        let tiered = TieredBlobStore::new(state.path(), vec![("fleet".into(), fleet.clone())]);
        let gone = tiered.put(b"unreferenced").await.expect("put");
        let kept = tiered.put(b"another").await.expect("put");
        assert_eq!(tiered.sync_once().await.expect("sync").pending_count, 0);

        let left = tiered.collect(&gone, Duration::from_secs(3600)).await.expect("collect within grace");
        assert!(left.is_some_and(|left| left > Duration::ZERO), "{left:?}");
        assert!(tiered.local.has(&gone).await.expect("local copy kept within its grace"));
        assert!(fleet.has(&gone).await.expect("fleet copy kept within its grace"));

        assert_eq!(tiered.collect(&gone, Duration::ZERO).await.expect("collect"), None);
        assert!(!tiered.local.has(&gone).await.expect("local copy collected"));
        assert!(!fleet.has(&gone).await.expect("fleet copy collected"));
        assert!(tiered.has(&kept).await.expect("another blob kept") && fleet.has(&kept).await.expect("its fleet copy kept"));
    }

    const GRACE: Duration = Duration::from_secs(24 * 3600);

    /// Backdates a copy's write past the grace, as a blob unreferenced for days. A copy's age is
    /// its file's modification time, which the filesystem stamps from the real clock.
    fn age(path: &Path) {
        let written = std::time::SystemTime::now() - 2 * GRACE;
        std::fs::File::open(path).expect("open copy").set_modified(written).expect("backdate copy");
    }

    // Behaviour (#3108): a blob put again is written afresh by that put, here and in the fleet. An
    // artifact referencing it is written after the put, so a sweep or a collection judged from
    // references read before then must leave it its grace.
    #[tokio::test]
    async fn a_blob_put_again_has_its_grace_from_that_put() {
        let state = tempfile::tempdir().expect("state dir");
        let fleet = Arc::new(MemoryBlobStore::default());
        let tiered = TieredBlobStore::new(state.path(), vec![("fleet".into(), fleet.clone())]);
        let digest = tiered.put(b"repeated output").await.expect("put");
        assert_eq!(tiered.sync_once().await.expect("sync").pending_count, 0);
        age(&tiered.local.path(&digest));
        age(&tiered.marker("fleet", &digest));

        assert_eq!(tiered.put(b"repeated output").await.expect("put again"), digest);
        let left = tiered.collect(&digest, GRACE).await.expect("collect");
        assert!(left.is_some_and(|left| left > GRACE - Duration::from_secs(60)), "{left:?}");
        assert!(tiered.local.has(&digest).await.expect("local copy"), "collected the local copy of a blob just put");
        assert!(fleet.has(&digest).await.expect("fleet copy"), "collected the fleet copy of a blob just put");
        tiered.gc_unreferenced(&HashSet::new(), GRACE).await.expect("sweep");
        assert!(tiered.local.has(&digest).await.expect("local copy"), "swept the local copy of a blob just put");
        assert!(fleet.has(&digest).await.expect("fleet copy"), "swept the fleet copy of a blob just put");
    }

    // Behaviour (#3108): a sweep racing puts of blobs past their grace never deletes a copy whose
    // put has returned; one deleted before its put is written again and synced again. The race is
    // between real threads on real files, with no deadline to virtualise.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_sweep_racing_puts_leaves_every_blob_put() {
        const BLOBS: usize = 256;
        for round in 0..20 {
            let state = tempfile::tempdir().expect("state dir");
            let fleet = Arc::new(MemoryBlobStore::default());
            let tiered = Arc::new(TieredBlobStore::new(state.path(), vec![("fleet".into(), fleet.clone())]));
            let mut blobs: Vec<_> = (0..BLOBS).map(|index| format!("output {index}").into_bytes()).collect();
            // In the sweep's order, so the puts keep pace with it.
            blobs.sort_by_key(|blob| BlobDigest::of(blob).0);
            let mut digests = Vec::new();
            for blob in &blobs {
                digests.push(tiered.put(blob).await.expect("put"));
            }
            assert_eq!(tiered.sync_once().await.expect("sync").pending_count, 0);
            for digest in &digests {
                age(&tiered.local.path(digest));
                age(&tiered.marker("fleet", digest));
            }

            let sweep = {
                let tiered = Arc::clone(&tiered);
                tokio::spawn(async move { tiered.gc_unreferenced(&HashSet::new(), GRACE).await })
            };
            let puts = {
                let tiered = Arc::clone(&tiered);
                tokio::spawn(async move {
                    for blob in &blobs {
                        tiered.put(blob).await.expect("put again");
                    }
                })
            };
            puts.await.expect("join puts");
            sweep.await.expect("join sweep").expect("sweep");
            assert_eq!(tiered.sync_once().await.expect("sync again").last_error, None, "round {round}");
            for (index, digest) in digests.iter().enumerate() {
                assert!(tiered.local.has(digest).await.expect("local copy"), "round {round}: blob {index} put, then swept");
                assert!(fleet.has(digest).await.expect("fleet copy"), "round {round}: blob {index}'s fleet copy swept");
            }
        }
    }
}
